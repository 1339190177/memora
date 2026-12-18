//! Rank direct, resolved import and call edges within one live project.
//! Each distinct file edge votes once. Ignore recursion and unresolved names.
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashMap;

pub(super) fn rank(db: &Connection, project: &str) -> Result<HashMap<i64, usize>> {
    let mut files = Vec::new();
    let mut ids = HashMap::new();
    let mut stmt = db.prepare("SELECT id FROM code_file WHERE project=? ORDER BY path")?;
    for file in stmt.query_map([project], |r| r.get::<_, i64>(0))? {
        let file = file?;
        ids.insert(file, files.len());
        files.push(file);
    }
    let mut out = vec![Vec::new(); files.len()];
    let mut stmt = db.prepare(
        "SELECT i.file,i.target FROM code_file f JOIN code_import i ON i.file=f.id
         WHERE f.project=?1 AND i.target IS NOT NULL AND i.file!=i.target
         UNION
         SELECT s.file,t.file FROM code_file f JOIN code_symbol s ON s.file=f.id
         JOIN code_call c ON c.caller=s.id JOIN code_symbol t ON t.id=c.target
         WHERE f.project=?1 AND s.file!=t.file",
    )?;
    let mut rows = stmt.query([project])?;
    while let Some(r) = rows.next()? {
        if let (Some(&i), Some(&j)) = (ids.get(&r.get::<_, i64>(0)?), ids.get(&r.get::<_, i64>(1)?))
        {
            out[i].push(j);
        }
    }
    for links in &mut out {
        links.sort_unstable()
    }
    Ok(order(&out)
        .into_iter()
        .enumerate()
        .map(|(n, i)| (files[i], n))
        .collect())
}

fn order(out: &[Vec<usize>]) -> Vec<usize> {
    if out.is_empty() {
        return Vec::new();
    }
    let n = out.len() as f64;
    let mut rank = vec![1. / n; out.len()];
    for _ in 0..20 {
        let dangling = rank
            .iter()
            .zip(out)
            .filter_map(|(v, row)| row.is_empty().then_some(v))
            .sum::<f64>();
        let mut next = vec![(0.15 + 0.85 * dangling) / n; out.len()];
        for (row, score) in out.iter().zip(rank) {
            for &to in row {
                next[to] += 0.85 * score / (row.len() as f64)
            }
        }
        rank = next;
    }
    let mut indices = (0..out.len()).collect::<Vec<_>>();
    indices.sort_by(|&i, &j| rank[j].total_cmp(&rank[i]));
    indices
}

#[test]
fn shared_target_precedes_sources_and_ties_keep_path_order() {
    assert_eq!(order(&[vec![2], vec![2], vec![]]), [2, 0, 1]);
    assert_eq!(order(&[vec![], vec![]]), [0, 1]);
    assert!(order(&[]).is_empty());
}
