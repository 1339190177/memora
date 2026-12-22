//! Rank only unclaimed brief inputs. Graph turns bound a query boost by
//! file ordinal. Hybrid gradually hands the remaining turns to file order.
use super::{Priority, Work};
use anyhow::Result;
use rusqlite::Connection;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Policy {
    #[cfg(feature = "partial-bench")]
    Round,
    Changed,
    Public,
    Graph,
    Hybrid,
}

impl Policy {
    pub fn configured() -> Option<Self> {
        match std::env::var("MEMORA_INDEX_TAIL").as_deref() {
            Ok("hybrid") => Some(Self::Hybrid),
            Ok("graph") => Some(Self::Graph),
            #[cfg(feature = "partial-bench")]
            Ok("round") => Some(Self::Round),
            #[cfg(feature = "partial-bench")]
            Ok("changed") => Some(Self::Changed),
            #[cfg(feature = "partial-bench")]
            Ok("public") => Some(Self::Public),
            _ => None,
        }
    }
}

// Syntactic evidence only. Avoid treating exported fields and test helpers
// as public entry points. Missing visibility evidence is neutral.
fn public_api(path: &str, name: &str, kind: &str, signature: &str) -> bool {
    if !matches!(kind, "function" | "type" | "interface" | "enum" | "alias") {
        return false;
    }
    if path.ends_with(".go") {
        return name
            .rsplit("::")
            .next()
            .and_then(|s| s.chars().next())
            .is_some_and(char::is_uppercase);
    }
    matches!(
        signature.split_whitespace().next(),
        Some("pub" | "public" | "export")
    )
}

#[derive(Default, Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
struct Evidence {
    changed: bool,
    public: bool,
    callers: usize,
}

#[derive(Default)]
pub(super) struct Graph {
    symbols: HashMap<i64, (usize, Evidence)>,
    hybrid_total: Option<usize>,
}

impl Graph {
    pub fn load(
        db: &Connection,
        project: &str,
        bulk: &VecDeque<Work>,
        policy: Policy,
    ) -> Result<Self> {
        let changed = if policy >= Policy::Changed {
            crate::tree::last_change(project)
        } else {
            HashSet::new()
        };
        let mut symbols = HashMap::new();
        let mut stmt = db.prepare(
            "SELECT s.id, f.path, s.name, s.kind, s.signature, s.is_test
             FROM code_file f JOIN code_symbol s ON s.file=f.id WHERE f.project=?",
        )?;
        let mut rows = stmt.query([project])?;
        while let Some(row) = rows.next()? {
            let field = |i| row.get_ref(i)?.as_str().map_err(rusqlite::Error::from);
            let path = field(1)?;
            let public = policy >= Policy::Public
                && !row.get::<_, bool>(5)?
                && public_api(path, field(2)?, field(3)?, field(4)?);
            symbols.insert(
                row.get::<_, i64>(0)?,
                (
                    0,
                    Evidence {
                        changed: changed.contains(path),
                        public,
                        callers: 0,
                    },
                ),
            );
        }
        if policy >= Policy::Graph {
            // Count callers, not call sites. Exclude recursion, unresolved
            // names and cross-project rows on both sides of the edge.
            let mut calls = db.prepare(
                "SELECT c.target,count(DISTINCT c.caller) FROM code_file f
                 JOIN code_symbol s ON s.file=f.id JOIN code_call c ON c.caller=s.id
                 WHERE f.project=? AND c.target IS NOT NULL AND c.target!=c.caller
                 GROUP BY c.target",
            )?;
            let mut rows = calls.query([project])?;
            while let Some(row) = rows.next()? {
                if let Some((_, evidence)) = symbols.get_mut(&row.get::<_, i64>(0)?) {
                    evidence.callers = row.get::<_, i64>(1)? as usize;
                }
            }
        }
        let mut order: Vec<_> = bulk
            .iter()
            .filter(|w| w.priority == Priority::Brief)
            .collect();
        // An edit can invalidate a queued binding before commit_if checks
        // its key. A missing symbol carries no evidence in the meantime.
        order.sort_unstable_by_key(|w| {
            (
                w.file,
                Reverse(symbols.get(&w.row).copied().unwrap_or_default().1),
                w.row,
            )
        });
        let mut rounds = HashMap::<i64, usize>::new();
        let hybrid_total = (policy == Policy::Hybrid).then_some(order.len());
        for item in order {
            let round = rounds.entry(item.file).or_default();
            symbols.entry(item.row).or_default().0 = *round;
            *round += 1;
        }
        Ok(Self {
            symbols,
            hybrid_total,
        })
    }

    pub fn sort(&self, items: &mut [Work], hits: &HashSet<i64>, ranks: &HashMap<i64, usize>) {
        items.sort_by_cached_key(|w| {
            let key = (w.priority == Priority::Brief).then(|| {
                let (round, evidence) = self.symbols.get(&w.row).copied().unwrap_or_default();
                let hit = hits.contains(&w.file);
                let boost = if hit {
                    4
                } else if evidence.changed {
                    2
                } else {
                    0
                };
                (
                    w.low_value && !hit,
                    round.saturating_sub(boost),
                    !hit,
                    Reverse(evidence),
                    ranks.get(&w.file).copied().unwrap_or(usize::MAX),
                    w.row,
                )
            });
            (w.priority, key)
        });
        if let Some(total) = self.hybrid_total {
            let first = items.partition_point(|w| w.priority < Priority::Brief);
            let end = items.partition_point(|w| w.priority <= Priority::Brief);
            let tail = &mut items[first..end];
            let mut file: Vec<_> = (0..tail.len()).collect();
            file.sort_unstable_by_key(|&i| {
                let w = &tail[i];
                w.file_key(hits.contains(&w.file), ranks)
            });
            // Apply the permutation in place without cloning queued bindings.
            let mut dest = hybrid_order(total, &file);
            for i in 0..dest.len() {
                while dest[i] != i {
                    let j = dest[i];
                    tail.swap(i, j);
                    dest.swap(i, j);
                }
            }
        }
    }
}

// Each source is a permutation of the same unclaimed briefs. Keep the initial
// denominator when hints change so re-ranking cannot restart the Graph phase.
fn hybrid_order(total: usize, file: &[usize]) -> Vec<usize> {
    let mut dest = vec![usize::MAX; file.len()];
    let half = total.div_ceil(2);
    let claimed = total.saturating_sub(file.len());
    let mut graph = 0..file.len();
    let mut by_file = file.iter().copied();
    // First half Graph, next quarter F/F/F/G, final quarter file only.
    for i in 0..file.len() {
        let pos = claimed + i;
        let from_graph = pos < half || (pos < total - total / 4 && (pos - half) % 4 == 3);
        let unused = |&j: &usize| dest[j] == usize::MAX;
        let src = if from_graph {
            graph.find(unused)
        } else {
            by_file.find(unused)
        }
        .expect("each ordering contains every remaining brief");
        dest[src] = i;
    }
    dest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opposite_orders_switch_turns_and_keep_progress_across_hints() {
        let reversed = |n| (0..n).rev().collect::<Vec<usize>>();
        assert_eq!(
            hybrid_order(16, &reversed(16)),
            [0, 1, 2, 3, 4, 5, 6, 7, 11, 15, 14, 13, 12, 10, 9, 8]
        );
        // After ten claims a file turn and a Graph turn remain before the last quarter.
        assert_eq!(hybrid_order(16, &reversed(6)), [1, 5, 4, 3, 2, 0]);
        assert_eq!(hybrid_order(16, &reversed(4)), reversed(4));
        for n in 0..64 {
            let mut dest = hybrid_order(n, &reversed(n));
            let identity: Vec<_> = (0..n).collect();
            let half = n.div_ceil(2);
            assert_eq!(dest[..half], identity[..half]);
            dest.sort_unstable();
            assert_eq!(dest, identity);
        }
    }

    #[test]
    fn public_markers_are_syntactic_and_exclude_fields() {
        assert!(public_api(
            "a.go",
            "Receiver::Open",
            "function",
            "func (s S) Open()"
        ));
        assert!(!public_api("a.go", "open", "function", "func open()"));
        assert!(public_api("a.ts", "A", "interface", "export interface A"));
        assert!(!public_api("a.rs", "value", "field", "pub value: usize"));
        assert!(!public_api("a.rs", "f", "function", "pub(crate) fn f()"));
    }

    #[test]
    fn distinct_resolved_callers_stay_in_scope() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let project = tempfile::tempdir()?;
        let path = project.path().to_str().unwrap();
        db.execute_batch(
            "CREATE TABLE code_file(id,path,project);
             CREATE TABLE code_symbol(id,file,name,kind,signature,is_test);
             CREATE TABLE code_call(caller,target);
             INSERT INTO code_file VALUES (2,'other.rs','other');
             INSERT INTO code_symbol VALUES (1,1,'f','function','fn f()',0),
               (2,1,'g','function','fn g()',0),(3,1,'t','function','pub fn t()',1),
               (4,2,'x','function','pub fn x()',0);
             INSERT INTO code_call VALUES(1,2),(1,2),(3,2),(2,2),(4,2),(2,4),(1,NULL);",
        )?;
        db.execute("INSERT INTO code_file VALUES(1,'lib.rs',?)", [path])?;
        let graph = Graph::load(&db, path, &VecDeque::new(), Policy::Graph)?;
        assert_eq!(graph.symbols[&2].1.callers, 2);
        assert!(!graph.symbols[&3].1.public);
        assert!(!graph.symbols.contains_key(&4));
        Ok(())
    }
}
