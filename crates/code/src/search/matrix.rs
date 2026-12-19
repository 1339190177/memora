//! One lazily loaded project per long-lived reader. Source text, queries and
//! search results are never cached. The database remains authoritative.
use super::{CodeIndex, Scores, merge_score};
use crate::IndexTimer;
use anyhow::{Result, ensure};
use memora_model::{DIM, Unit};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::sync::Mutex;

const MAX_ROWS: usize = (256 << 20) / (DIM * size_of::<f32>());

#[derive(Default)]
pub struct VectorCache(Mutex<Option<Snapshot>>);

#[derive(PartialEq)]
struct Key {
    database: String,
    project: String,
    scope: i64,
    namespace: [u8; 32],
    revision: [u8; 16],
}

struct Snapshot {
    key: Key,
    through: i64,
    rows: Vec<(i64, Option<i64>)>,
    vectors: Vec<[f32; DIM]>,
    oversized: bool,
    briefs: usize,
}

impl VectorCache {
    pub fn clear(&self) {
        if let Ok(mut guard) = self.0.lock() {
            *guard = None;
        }
    }

    pub(super) fn scan(
        &self,
        index: &CodeIndex<'_>,
        q: &Unit,
        scores: &mut Scores,
    ) -> Option<usize> {
        if std::env::var_os("MEMORA_INDEX_MATRIX").as_deref() == Some(std::ffi::OsStr::new("0")) {
            return None;
        }
        let Ok(mut guard) = self.0.lock() else {
            return None;
        };
        let mut timer = IndexTimer::start();
        let loaded = match Snapshot::sync(index, &mut guard) {
            Ok(Some(n)) => n,
            Ok(None) => return None,
            Err(_) => {
                // An interrupted or incompatible load must never publish
                // partial results. Fall back to SQLite for this request.
                *guard = None;
                return None;
            }
        };
        timer.lap("matrix.sync", loaded);
        let matrix = guard.as_ref()?;
        let dots = multiply(&matrix.vectors, q.values());
        timer.lap("matrix.dot", dots.len());
        let mut matches =
            matrix
                .rows
                .iter()
                .zip(dots)
                .filter_map(|(&(id, chunk), sim)| {
                    (sim.is_finite() && sim >= 0.3 && (!index.refine || chunk.is_none()))
                        .then_some((id, chunk, sim.min(1.)))
                })
                .collect::<Vec<_>>();
        timer.lap("matrix.matches", matches.len());
        if !index.modules && !index.refine {
            shortlist(&mut matches, scores, 1536);
        }
        timer.lap("matrix.shortlist", matches.len());
        for (symbol, chunk, sim) in matches {
            merge_score(scores, symbol, chunk, sim);
        }
        timer.lap("matrix.merge", scores.len());
        Some(matrix.briefs)
    }
}

// Keep the best passage per definition before selecting semantic candidates.
// A long file must not exhaust the budget with copies of a single symbol.
// Preserve all lexical, exact and hinted matches even in the cosine tail.
fn shortlist(rows: &mut Vec<(i64, Option<i64>, f32)>, scores: &Scores, budget: usize) {
    if rows.len() <= budget {
        return;
    }
    rows.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| a.1.unwrap_or(i64::MAX).cmp(&b.1.unwrap_or(i64::MAX)))
    });
    rows.dedup_by_key(|r| r.0);
    if rows.len() > budget {
        rows.select_nth_unstable_by(budget, |a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
        let mut count = 0;
        rows.retain(|r| {
            count += 1;
            count <= budget || scores.contains_key(&r.0)
        });
    }
}

impl Snapshot {
    fn sync(index: &CodeIndex<'_>, slot: &mut Option<Self>) -> Result<Option<usize>> {
        let db = index.db;
        let Some(path) = db.path().filter(|p| !p.is_empty()) else {
            return Ok(None);
        };
        if !db.is_autocommit() {
            return Ok(None);
        }
        // Read the high-water mark and all needed rows from one WAL snapshot.
        // Do not keep a transaction over model I/O or pending body requests.
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Deferred)?;
        let Some((key, through)) = tx
            .query_row(
                "SELECT p.id,p.namespace,e.token,(SELECT coalesce(max(seq),0) FROM code_filled)
             FROM code_scope p JOIN code_revision e ON e.scope=p.id WHERE p.project=?",
                [index.project],
                |r| {
                    Ok((
                        Key {
                            database: path.into(),
                            project: index.project.into(),
                            scope: r.get(0)?,
                            namespace: r.get(1)?,
                            revision: r.get(2)?,
                        },
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?
        else {
            *slot = None;
            return Ok(None);
        };
        let reload = slot.as_ref().is_none_or(|m| m.key != key);
        if reload {
            *slot = Some(Self {
                key,
                through: 0,
                rows: Vec::new(),
                vectors: Vec::new(),
                oversized: false,
                briefs: 0,
            });
        }
        let matrix = slot.as_mut().unwrap();
        if matrix.oversized {
            return Ok(None);
        }
        if !reload && through <= matrix.through {
            return Ok(Some(0));
        }
        let before = matrix.rows.len();
        let sql = if reload {
            "SELECT coalesce(r.symbol,c.symbol),r.chunk,v.vector
             FROM code_ref r CROSS JOIN code_vector v ON v.id=r.input
             LEFT JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=?1 AND (r.symbol IS NOT NULL OR r.chunk IS NOT NULL)
               AND v.vector IS NOT NULL"
        } else {
            "SELECT coalesce(r.symbol,c.symbol),r.chunk,v.vector
             FROM code_filled d CROSS JOIN code_ref r ON r.input=d.input
             CROSS JOIN code_vector v ON v.id=d.input
             LEFT JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=?1 AND d.seq>?2 AND (r.symbol IS NOT NULL OR r.chunk IS NOT NULL)
               AND v.vector IS NOT NULL"
        };
        let mut stmt = tx.prepare(sql)?;
        let mut rows = if reload {
            stmt.query([matrix.key.scope])?
        } else {
            stmt.query(params![matrix.key.scope, matrix.through])?
        };
        while let Some(row) = rows.next()? {
            let data = row.get_ref(2)?.as_blob()?;
            if data.len() != DIM * 4 {
                continue;
            }
            if matrix.rows.len() == MAX_ROWS {
                // A huge repository uses streaming until its next revision.
                matrix.oversized = true;
                matrix.rows = Vec::new();
                matrix.vectors = Vec::new();
                return Ok(None);
            }
            if matrix.vectors.len() == matrix.vectors.capacity() {
                matrix
                    .vectors
                    .try_reserve_exact(4096.min(MAX_ROWS - matrix.rows.len()))?;
            }
            let values = data.as_chunks::<4>().0;
            matrix
                .vectors
                .push(std::array::from_fn(|i| f32::from_le_bytes(values[i])));
            let chunk = row.get::<_, Option<i64>>(1)?;
            matrix.briefs += usize::from(chunk.is_none());
            matrix.rows.push((row.get(0)?, chunk));
        }
        drop(rows);
        drop(stmt);
        tx.commit()?;
        ensure!(
            matrix.vectors.len() == matrix.rows.len(),
            "incomplete matrix"
        );
        matrix.through = through;
        Ok(Some(matrix.rows.len() - before))
    }
}

fn multiply(rows: &[[f32; DIM]], query: &[f32]) -> Vec<f32> {
    assert_eq!(query.len(), DIM);
    if rows.is_empty() {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    {
        #[link(name = "Accelerate", kind = "framework")]
        unsafe extern "C" {
            fn cblas_sgemv(
                order: i32,
                trans: i32,
                m: i32,
                n: i32,
                alpha: f32,
                a: *const f32,
                lda: i32,
                x: *const f32,
                inc_x: i32,
                beta: f32,
                y: *mut f32,
                inc_y: i32,
            );
        }
        const ROW_MAJOR: i32 = 101;
        const NO_TRANSPOSE: i32 = 111;
        let mut out = vec![0f32; rows.len()];
        let m = i32::try_from(rows.len()).unwrap();
        // SAFETY: each contiguous row has exactly DIM floats, row stride DIM.
        // The unit-stride inputs and the distinct output have lengths DIM
        // and m respectively. Accelerate completes synchronously.
        unsafe {
            cblas_sgemv(
                ROW_MAJOR,
                NO_TRANSPOSE,
                m,
                DIM as i32,
                1.0,
                rows.as_ptr().cast(),
                DIM as i32,
                query.as_ptr(),
                1,
                0.0,
                out.as_mut_ptr(),
                1,
            )
        };
        out
    }
    #[cfg(not(target_os = "macos"))]
    rows.iter()
        .map(|row| row.iter().zip(query).map(|(a, b)| a * b).sum())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pruning_keeps_distinct_definitions_lexical_tail_and_best_chunk() {
        let mut scores = Scores::new();
        scores.entry(7).or_default().lexical = Some(1);
        let mut rows = vec![
            (1, None, 0.9),
            (1, Some(5), 0.9),
            (1, Some(2), 0.9),
            (3, None, 0.8),
            (2, None, 0.8),
            (7, None, 0.35),
            (4, None, 0.51),
        ];
        shortlist(&mut rows, &scores, 2);
        rows.sort_by_key(|r| r.0);
        assert_eq!(rows, [(1, Some(2), 0.9), (2, None, 0.8), (7, None, 0.35)]);
    }

    #[test]
    fn row_major_scores_do_not_mix_neighbours() {
        let mut q = [0.; DIM];
        q[0] = 0.25;
        q[DIM - 1] = -0.75;
        let mut rows = [[0.; DIM]; 3];
        rows[0][0] = 1.;
        rows[1][DIM - 1] = 1.;
        rows[2][1] = 1.;
        assert!(multiply(&[], &q).is_empty());
        assert_eq!(multiply(&rows, &q), [0.25, -0.75, 0.]);
    }
}
