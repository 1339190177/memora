//! Exact and approximate code clones share one staging table. For a certified
//! declaration-stable refresh, restrict exact groups and near candidate pairs
//! while preserving the full linker's candidate limits and conflict policy.
use crate::{
    IndexTimer,
    graph::Dependencies,
    similarity::{self, Sketch},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{BTreeSet, HashMap};

struct Candidate {
    id: i64,
    name: String,
    stable_id: String,
    body_hash: String,
}

/// Return true when the caller should reconcile only the staged clone keys.
pub(super) fn derive(db: &Connection, project: &str, local: Option<&Dependencies>) -> Result<bool> {
    let mut clock = IndexTimer::start();
    if let Some(delta) = local {
        let sketches = read_near_sketches(db, project)?;
        let current = sketches
            .iter()
            .map(|(id, sketch)| (*id, sketch))
            .collect::<HashMap<_, _>>();
        clock.record("relations.clone_sketches", "reused", current.len(), 0);
        let previous = delta
            .clone_before
            .iter()
            .map(|(&id, input)| (id, input.sketch.as_ref()))
            .collect();
        let near = similarity::near_delta(&current, &previous);
        clock.record(
            "relations.clone_candidate_delta",
            "incremental",
            near.as_ref().map_or(0, |near| near.pairs.len()),
            0,
        );
        if let Some(near) = near
            && let Some(hashes) = affected_hashes(db, project, delta)?
        {
            db.execute_batch("CREATE TEMP TABLE IF NOT EXISTS code_clone_scope(src INTEGER NOT NULL, receiver TEXT NOT NULL, PRIMARY KEY(src,receiver)) WITHOUT ROWID; DELETE FROM temp.code_clone_scope;")?;
            let exact = derive_exact_clones(db, project, Some(&hashes))?;
            clock.record("relations.clone_exact_scope", "incremental", exact, 0);
            let mut scope = db.prepare_cached(
                "INSERT OR IGNORE INTO temp.code_clone_scope(src,receiver) VALUES(?,?)",
            )?;
            for id in &delta.replaced {
                // This includes symbols whose new body no longer qualifies.
                scope.execute(params![id, "body_hash"])?;
            }
            // Only the affected pairs need names, stable identities and body
            // hashes. The project-wide scan above reads immutable sketches only.
            let ids = near
                .pairs
                .iter()
                .flat_map(|(left, right, _)| [*left, *right])
                .collect::<BTreeSet<_>>();
            let by_id = read_affected_candidates(db, project, &ids)?;
            let mut insert = near_insert(db)?;
            for &(left, right, score) in &near.pairs {
                let (Some(a), Some(b)) = (by_id.get(&left), by_id.get(&right)) else {
                    anyhow::bail!("incremental clone candidate lost its stable identity");
                };
                // A removed target is nulled by the FK. Its stable receiver
                // remains in the outgoing row, so scope by the original key.
                scope.execute(params![left, b.stable_id])?;
                scope.execute(params![right, a.stable_id])?;
                if let Some(score) = score {
                    insert_near_pair(&mut insert, a, b, score)?;
                }
            }
            clock.record(
                "relations.clone_near_scope",
                "incremental",
                near.pairs.len(),
                0,
            );
            if let Some((old, new)) = near.cap_bounds {
                clock.record("relations.clone_cap_before", "upper_bound", old, 0);
                clock.record("relations.clone_cap_after", "upper_bound", new, 0);
            }
            return Ok(true);
        }
        clock.record("relations.clone_scope", "full_fallback", sketches.len(), 0);
    }
    let (candidates, sketches) = read_near_candidates(db, project)?;
    derive_exact_clones(db, project, None)?;
    let mut insert = near_insert(db)?;
    for (left, right, score) in similarity::pairs(&sketches) {
        insert_near_pair(&mut insert, &candidates[left], &candidates[right], score)?;
    }
    Ok(false)
}

fn affected_hashes(
    db: &Connection,
    project: &str,
    delta: &Dependencies,
) -> Result<Option<BTreeSet<String>>> {
    let mut hashes = delta
        .clone_before
        .values()
        .map(|old| old.body_hash.clone())
        .collect::<BTreeSet<_>>();
    let mut stmt = db.prepare_cached("SELECT s.id,s.stable_id,s.body_hash FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?1 AND s.id IN (SELECT value FROM json_each(?2))")?;
    let mut rows = stmt.query(params![project, serde_json::to_string(&delta.replaced)?])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let stable_id = row.get_ref(1)?.as_str()?;
        if delta
            .clone_before
            .get(&id)
            .is_none_or(|before| stable_id != before.stable_id)
        {
            return Ok(None);
        }
        hashes.insert(row.get::<_, String>(2)?);
        count += 1;
    }
    if count != delta.clone_before.len() {
        return Ok(None);
    }
    Ok(Some(hashes))
}

fn derive_exact_clones(
    db: &Connection,
    project: &str,
    hashes: Option<&BTreeSet<String>>,
) -> Result<usize> {
    let mut query = String::from(
        "SELECT s.id,s.name,s.kind,s.body_hash
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND length(s.body_hash) >= 16
           AND s.kind IN ('function','type','class','interface','enum','macro')",
    );
    let mut args = vec![project.to_owned()];
    if let Some(hashes) = hashes {
        query.push_str(" AND s.body_hash IN (SELECT value FROM json_each(?2))");
        args.push(serde_json::to_string(hashes)?);
    }
    query.push_str(" ORDER BY s.body_hash,s.stable_id");
    let mut stmt = db.prepare(&query)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(args), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if hashes.is_some() {
        let mut scope = db.prepare_cached(
            "INSERT OR IGNORE INTO temp.code_clone_scope(src,receiver) VALUES(?,'body_hash')",
        )?;
        // Scope every member, including those now outside the stable 32 cap.
        for row in &rows {
            scope.execute([row.0])?;
        }
    }
    let mut insert = db.prepare("INSERT OR IGNORE INTO temp.code_next_rel(src,kind,name,receiver,line,target,resolution,confidence) VALUES(?,'SIMILAR_TO',?,'body_hash',0,?,'body_hash',0.95)")?;
    let mut start = 0;
    while start < rows.len() {
        let hash = &rows[start].3;
        let mut end = start + 1;
        while end < rows.len() && rows[end].3 == *hash {
            end += 1;
        }
        // The global algorithm sorts the whole hash group and limits it
        // before filtering kinds. Local groups must use that same rule.
        let group = &rows[start..end.min(start + 32)];
        for (index, source) in group.iter().enumerate() {
            for target in group.iter().skip(index + 1) {
                if source.0 == target.0 || source.2 != target.2 {
                    continue;
                }
                insert.execute(params![source.0, target.1, target.0])?;
                insert.execute(params![target.0, source.1, source.0])?;
            }
        }
        start = end;
    }
    Ok(rows.len())
}

fn read_near_sketches(db: &Connection, project: &str) -> Result<Vec<(i64, Sketch)>> {
    let mut stmt = db.prepare_cached(
        "SELECT s.id,s.similarity_sketch FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND s.similarity_sketch IS NOT NULL",
    )?;
    let mut rows = stmt.query([project])?;
    let mut sketches = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(sketch) = Sketch::decode(row.get_ref(1)?.as_blob()?) {
            sketches.push((row.get(0)?, sketch));
        }
    }
    Ok(sketches)
}

fn read_affected_candidates(
    db: &Connection,
    project: &str,
    ids: &BTreeSet<i64>,
) -> Result<HashMap<i64, Candidate>> {
    let mut stmt = db.prepare_cached(
        "SELECT s.id,s.name,s.stable_id,s.body_hash FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND s.id IN (SELECT value FROM json_each(?2))",
    )?;
    let mut rows = stmt.query(params![project, serde_json::to_string(ids)?])?;
    let mut by_id = HashMap::with_capacity(ids.len());
    while let Some(row) = rows.next()? {
        let candidate = read_candidate(row)?;
        by_id.insert(candidate.id, candidate);
    }
    Ok(by_id)
}

fn read_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<Candidate> {
    Ok(Candidate {
        id: row.get(0)?,
        name: row.get(1)?,
        stable_id: row.get(2)?,
        body_hash: row.get(3)?,
    })
}

fn read_near_candidates(db: &Connection, project: &str) -> Result<(Vec<Candidate>, Vec<Sketch>)> {
    let mut stmt = db.prepare(
        "SELECT s.id,s.name,s.stable_id,s.body_hash,s.similarity_sketch
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND s.similarity_sketch IS NOT NULL ORDER BY s.stable_id",
    )?;
    let mut rows = stmt.query([project])?;
    let mut candidates = Vec::new();
    let mut sketches = Vec::new();
    while let Some(row) = rows.next()? {
        let Some(sketch) = Sketch::decode(row.get_ref(4)?.as_blob()?) else {
            continue;
        };
        candidates.push(read_candidate(row)?);
        sketches.push(sketch);
    }
    Ok((candidates, sketches))
}

fn near_insert(db: &Connection) -> Result<rusqlite::CachedStatement<'_>> {
    Ok(db.prepare_cached("INSERT OR IGNORE INTO temp.code_next_rel(src,kind,name,receiver,line,target,resolution,confidence) VALUES(?,'SIMILAR_TO',?,?,0,?,'body_similarity',?)")?)
}

fn insert_near_pair(
    insert: &mut rusqlite::Statement<'_>,
    a: &Candidate,
    b: &Candidate,
    score: f64,
) -> Result<()> {
    if a.body_hash == b.body_hash {
        return Ok(());
    }
    for (source, target) in [(a, b), (b, a)] {
        insert.execute(params![
            source.id,
            target.name,
            target.stable_id,
            target.id,
            score
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graph::CloneBefore,
        resolve::{PathDeps, Resolver},
    };

    fn graph_db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        memora_storage::apply_sql(&db, include_str!("../schema.sql"))?;
        db.execute("INSERT INTO code_file(id,project,path,digest) VALUES(1,'test','src.rs','x'),(2,'other','other.rs','y')",[])?;
        Ok(db)
    }

    fn add(db: &Connection, id: i64, file: i64, hash: &str, sketch: Option<u64>) -> Result<()> {
        let sketch = sketch.map(|value| value.to_le_bytes().repeat(64));
        db.execute("INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id,body_hash,similarity_sketch) VALUES(?1,?2,'clone',?3,'function',1,1,'','[]',?3,?4,?5)",params![id,file,format!("id:{id:04}"),hash,sketch])?;
        Ok(())
    }

    // Simulate the actual stable-ID replacement and its FK-nulled incoming
    // rows. Both the source ID and all unaffected source content stay stable.
    fn replace(db: &Connection, id: i64, hash: &str, sketch: Option<u64>) -> Result<Dependencies> {
        let before = db.query_row(
            "SELECT stable_id,body_hash,similarity_sketch FROM code_symbol WHERE id=?",
            [id],
            |row| {
                Ok(CloneBefore {
                    stable_id: row.get(0)?,
                    body_hash: row.get(1)?,
                    sketch: row.get_ref(2)?.as_blob_or_null()?.and_then(Sketch::decode),
                })
            },
        )?;
        let mut stmt = db.prepare("SELECT rowid FROM code_rel WHERE target=?")?;
        let incoming = stmt
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        db.execute("DELETE FROM code_symbol WHERE id=?", [id])?;
        add(db, id, 1, hash, sketch)?;
        Ok(Dependencies {
            replaced: vec![id],
            relations: incoming,
            clones_changed: true,
            clone_before: HashMap::from([(id, before)]),
            ..Default::default()
        })
    }

    fn partial(db: &Connection, delta: &Dependencies) -> Result<()> {
        let paths = PathDeps::default();
        let resolver = Resolver::load(db, "test", &paths)?;
        let jvm = crate::lang::jvm::index::Index::load(db, "test")?;
        crate::relations::link(db, "test", &resolver, &jvm, Some(delta), true)
    }

    type Edge = (i64, String, String, Option<i64>, u64);

    fn edges(db: &Connection) -> Result<Vec<Edge>> {
        let mut stmt=db.prepare("SELECT r.src,r.name,r.receiver,r.target,r.confidence FROM code_rel r JOIN code_symbol s ON s.id=r.src JOIN code_file f ON f.id=s.file WHERE f.project='test' AND r.kind='SIMILAR_TO' ORDER BY r.src,r.name,r.receiver,r.line")?;
        Ok(stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, f64>(4)?.to_bits(),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn check_full(db: &Connection) -> Result<()> {
        let incremental = edges(db)?;
        assert!(incremental.iter().all(|edge| edge.3.is_some()));
        crate::graph::link(db, "test", &PathDeps::default())?;
        assert_eq!(incremental, edges(db)?);
        Ok(())
    }

    #[test]
    fn exact_group_displacement_preserves_same_name_winners() -> Result<()> {
        let db = graph_db()?;
        for id in 1..=33 {
            add(&db, id, 1, "1111111111111111", None)?;
        }
        crate::graph::link(&db, "test", &PathDeps::default())?;
        assert!(!edges(&db)?.iter().any(|edge| edge.0 == 33));
        let delta = replace(&db, 1, "2222222222222222", None)?;
        partial(&db, &delta)?;
        assert!(edges(&db)?.iter().any(|edge| edge.0 == 33));
        assert!(
            !edges(&db)?
                .iter()
                .any(|edge| edge.0 == 1 || edge.3 == Some(1))
        );
        check_full(&db)?;
        let delta = replace(&db, 1, "1111111111111111", None)?;
        partial(&db, &delta)?;
        assert!(
            !edges(&db)?
                .iter()
                .any(|edge| edge.0 == 33 || edge.3 == Some(33))
        );
        check_full(&db)
    }

    #[test]
    fn near_bucket_saturation_repairs_unchanged_and_nulled_edges() -> Result<()> {
        let db = graph_db()?;
        for id in 1..=65 {
            add(
                &db,
                id,
                1,
                &format!("{id:016}"),
                Some(if id == 65 { 2 } else { 1 }),
            )?;
        }
        add(&db, 100, 2, "other11111111111", Some(1))?;
        add(&db, 101, 2, "other22222222222", Some(1))?;
        crate::graph::link(&db, "other", &PathDeps::default())?;
        crate::graph::link(&db, "test", &PathDeps::default())?;
        assert_eq!(edges(&db)?.len(), 64 * 63);
        let delta = replace(&db, 65, "0000000000000065", Some(1))?;
        partial(&db, &delta)?;
        assert!(edges(&db)?.is_empty());
        check_full(&db)?;
        let delta = replace(&db, 65, "0000000000000065", Some(2))?;
        partial(&db, &delta)?;
        assert_eq!(edges(&db)?.len(), 64 * 63);
        check_full(&db)?;
        // A changed hash with the same sketch may make a near clone an exact
        // clone. Its old incoming edge has been nulled, but its receiver key
        // lets the delta remove it without sweeping other sources.
        let delta = replace(&db, 1, "0000000000000002", Some(1))?;
        partial(&db, &delta)?;
        let result = edges(&db)?;
        assert!(
            !result
                .iter()
                .any(|r| r.0 == 1 && r.3 == Some(2) && r.2 != "body_hash")
        );
        assert!(
            result
                .iter()
                .any(|r| r.0 == 1 && r.3 == Some(2) && r.2 == "body_hash")
        );
        check_full(&db)?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM code_rel WHERE src IN (100,101) AND kind='SIMILAR_TO'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        Ok(())
    }
}
