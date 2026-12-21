//! Read-only audit of the parser-owned rows in the existing index. This is
//! deliberately independent of resolved targets: those are verified by running
//! the shared linker against the audited input in a rolled-back savepoint.
use super::RevisionGraph;
use anyhow::Result;
use rusqlite::{Connection, params, types::ValueRef};
use std::collections::{BTreeMap, HashSet};

type Evidence<'a> = (Option<&'a str>, Option<&'a str>, bool);

pub(super) fn matches(db: &Connection, project: &str, graph: &RevisionGraph) -> Result<bool> {
    let mut file = db.prepare_cached("SELECT id FROM code_file WHERE project=? AND path=?")?;
    let mut imports = db.prepare_cached(
        "SELECT local,module,original,line FROM code_import WHERE file=? ORDER BY rowid",
    )?;
    let mut impls = db.prepare_cached(
        "SELECT trait_name,type_name,line FROM code_impl WHERE file=? ORDER BY rowid",
    )?;
    let mut packages = db.prepare_cached("SELECT package FROM code_package WHERE file=?")?;
    let mut symbols =
        db.prepare_cached("SELECT id,similarity_sketch FROM code_symbol WHERE file=? ORDER BY id")?;
    let mut calls = db.prepare_cached("SELECT name,receiver,line,col,inference,inferred_type,returned FROM code_call WHERE caller=? ORDER BY name,receiver,line,col")?;
    let mut relations = db.prepare_cached(
        "SELECT kind,name,receiver,line,inference,inferred_type,returned,rowid FROM code_rel WHERE src=?
         AND kind NOT IN ('SIMILAR_TO','OVERRIDES') AND NOT (kind='TESTS' AND receiver='call')
         AND NOT (kind='IMPLEMENTS' AND receiver='implicit') AND NOT (kind='DATA_FLOWS' AND resolution IS 'return_flow')
         ORDER BY kind,name,receiver,line",
    )?;
    for (path, unit) in &graph.parsed {
        let file_id: i64 = file.query_row(params![project, path], |row| row.get(0))?;
        let mut rows = imports.query([file_id])?;
        let mut seen = HashSet::new();
        for i in &unit.imports {
            if !seen.insert((&i.local, &i.module, &i.original, i.line)) {
                continue;
            }
            let Some(row) = rows.next()? else {
                return Ok(false);
            };
            if row.get_ref(0)?.as_str()? != i.local
                || row.get_ref(1)?.as_str()? != i.module
                || row.get_ref(2)?.as_str()? != i.original
                || row.get::<_, i64>(3)? != i.line as i64
            {
                return Ok(false);
            }
        }
        if rows.next()?.is_some() {
            return Ok(false);
        }
        let mut rows = impls.query([file_id])?;
        let mut seen = HashSet::new();
        for i in &unit.impls {
            if !seen.insert((&i.trait_name, &i.type_name, i.line)) {
                continue;
            }
            let Some(row) = rows.next()? else {
                return Ok(false);
            };
            if row.get_ref(0)?.as_str()? != i.trait_name
                || row.get_ref(1)?.as_str()? != i.type_name
                || row.get::<_, i64>(2)? != i.line as i64
            {
                return Ok(false);
            }
        }
        if rows.next()?.is_some() {
            return Ok(false);
        }
        let mut rows = packages.query([file_id])?;
        let expected = unit
            .package
            .as_deref()
            .filter(|name| !memora_storage::sensitive(name));
        match (expected, rows.next()?) {
            (None, None) => {}
            (Some(name), Some(row)) if row.get_ref(0)?.as_str()? == name => {}
            _ => return Ok(false),
        }
        if rows.next()?.is_some() {
            return Ok(false);
        }
        let mut rows = symbols.query([file_id])?;
        for symbol in &unit.symbols {
            let Some(row) = rows.next()? else {
                return Ok(false);
            };
            let id: i64 = row.get(0)?;
            if row.get_ref(1)?.as_blob_or_null()?
                != symbol
                    .similarity_sketch
                    .as_ref()
                    .map(crate::similarity::Sketch::encode)
                    .as_deref()
            {
                return Ok(false);
            }
            let mut expected = BTreeMap::new();
            for site in &symbol.calls {
                expected
                    .entry((
                        site.name.as_str(),
                        site.receiver.as_str(),
                        site.line,
                        site.col,
                    ))
                    .or_insert((
                        site.inference.as_deref(),
                        site.inferred_type.as_deref(),
                        site.returned,
                    ));
            }
            let mut actual = calls.query([id])?;
            for ((name, receiver, line, col), evidence) in expected {
                let Some(row) = actual.next()? else {
                    return Ok(false);
                };
                if row.get_ref(0)?.as_str()? != name
                    || row.get_ref(1)?.as_str()? != receiver
                    || row.get::<_, i64>(2)? != line as i64
                    || row.get::<_, i64>(3)? != col as i64
                    || evidence
                        != (
                            row.get_ref(4)?.as_str_or_null()?,
                            row.get_ref(5)?.as_str_or_null()?,
                            row.get::<_, bool>(6)?,
                        )
                {
                    return Ok(false);
                }
            }
            if actual.next()?.is_some() {
                return Ok(false);
            }
            let mut expected: BTreeMap<_, Evidence<'_>> = BTreeMap::new();
            let mut parent_order = Vec::new();
            for (kind, sites) in crate::parse::relation_sites(symbol) {
                for site in sites {
                    // Generated relation keys must be disjoint from raw sites.
                    if (kind == "TESTS" && site.receiver == "call")
                        || (kind == "IMPLEMENTS" && site.receiver == "implicit")
                        || (kind == "DATA_FLOWS"
                            && (site.receiver.starts_with("return:")
                                || site.receiver.starts_with("await:")))
                    {
                        return Ok(false);
                    }
                    let key = (kind, site.name.as_str(), site.receiver.as_str(), site.line);
                    let next = (
                        site.inference.as_deref(),
                        site.inferred_type.as_deref(),
                        kind == "ASYNC_CALLS" && site.returned,
                    );
                    match expected.entry(key) {
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(next);
                            if matches!(kind, "IMPLEMENTS" | "EXTENDS" | "INHERITS") {
                                parent_order.push(key);
                            }
                        }
                        std::collections::btree_map::Entry::Occupied(mut entry) => {
                            let old = entry.get();
                            if (next.2 && !old.2)
                                || (matches!(kind, "READS_FIELD" | "WRITES_FIELD" | "ACCESSES")
                                    && old.1 != next.1)
                            {
                                entry.insert((next.0, if next.2 { next.1 } else { None }, next.2));
                            }
                        }
                    }
                }
            }
            let mut actual = relations.query([id])?;
            let mut actual_parents = Vec::new();
            for (key, evidence) in expected {
                let Some(row) = actual.next()? else {
                    return Ok(false);
                };
                if row.get_ref(0)?.as_str()? != key.0
                    || row.get_ref(1)?.as_str()? != key.1
                    || row.get_ref(2)?.as_str()? != key.2
                    || row.get::<_, i64>(3)? != key.3 as i64
                    || evidence
                        != (
                            row.get_ref(4)?.as_str_or_null()?,
                            row.get_ref(5)?.as_str_or_null()?,
                            row.get::<_, bool>(6)?,
                        )
                {
                    return Ok(false);
                }
                if matches!(key.0, "IMPLEMENTS" | "EXTENDS" | "INHERITS") {
                    actual_parents.push((row.get::<_, i64>(7)?, key));
                }
            }
            if actual.next()?.is_some() {
                return Ok(false);
            }
            actual_parents.sort_unstable_by_key(|(id, _)| *id);
            if actual_parents.iter().map(|(_, key)| *key).ne(parent_order) {
                return Ok(false);
            }
        }
        if rows.next()?.is_some() {
            return Ok(false);
        }
    }
    // Verify package/module facts that affect resolver scope, including extras.
    let package_count: i64 = db.query_row(
        "SELECT count(*) FROM code_package p JOIN code_file f ON f.id=p.file WHERE f.project=?",
        [project],
        |r| r.get(0),
    )?;
    if package_count
        != graph
            .parsed
            .values()
            .filter(|unit| {
                unit.package
                    .as_deref()
                    .is_some_and(|name| !memora_storage::sensitive(name))
            })
            .count() as i64
    {
        return Ok(false);
    }
    let mut expected = Vec::new();
    for (path, src) in &graph.manifests {
        if path.ends_with("go.mod")
            && let Some(module) =
                crate::resolve::parse_go_module(src).filter(|m| !memora_storage::sensitive(m))
        {
            expected.push((path, module));
        }
    }
    let mut stmt=db.prepare("SELECT f.path,m.module FROM code_go_module m JOIN code_file f ON f.id=m.file WHERE f.project=? ORDER BY f.id")?;
    let mut rows = stmt.query([project])?;
    for (path, module) in expected {
        let Some(row) = rows.next()? else {
            return Ok(false);
        };
        if Some(row.get_ref(0)?.as_str()?) != path.to_str() || row.get_ref(1)?.as_str()? != module {
            return Ok(false);
        }
    }
    if rows.next()?.is_some() {
        return Ok(false);
    }
    // Documentation/manifests cannot carry parser-owned symbols/imports/impls.
    for table in ["code_import", "code_impl"] {
        if db.prepare(&format!("SELECT 1 FROM {table} t JOIN code_file f ON f.id=t.file LEFT JOIN code_blob_ref b ON b.file=f.id WHERE f.project=? AND b.file IS NULL LIMIT 1"))?.exists([project])? {return Ok(false)}
    }
    Ok(true)
}

/// Compare all evidence, including collapsed same-line call sites, before and
/// after the verification link. Numeric identifiers remain stable in-place.
/// Rowids of generated relations are intentionally excluded.
pub(super) fn resolved_digest(db: &Connection, project: &str) -> Result<[u8; 32]> {
    let mut hash = blake3::Hasher::new();
    let mut buffer = Vec::new();
    for sql in [
        "SELECT c.caller,c.name,c.receiver,c.line,c.col,c.target,c.resolution,c.confidence,c.forwarded,c.declared FROM code_call c JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file WHERE f.project=? ORDER BY c.caller,c.name,c.receiver,c.line,c.col",
        "SELECT r.src,r.kind,r.name,r.receiver,r.line,r.target,r.resolution,r.confidence,r.inference,r.inferred_type,r.returned FROM code_rel r JOIN code_symbol s ON s.id=r.src JOIN code_file f ON f.id=s.file WHERE f.project=? ORDER BY r.src,r.kind,r.name,r.receiver,r.line",
        "SELECT i.file,i.local,i.module,i.original,i.line,i.target FROM code_import i JOIN code_file f ON f.id=i.file WHERE f.project=? ORDER BY i.file,i.rowid",
    ] {
        hash.update(sql.as_bytes());
        let mut stmt = db.prepare(sql)?;
        let cols = stmt.column_count();
        let mut rows = stmt.query([project])?;
        while let Some(row) = rows.next()? {
            for col in 0..cols {
                match row.get_ref(col)? {
                    ValueRef::Null => buffer.push(0),
                    ValueRef::Integer(v) => {
                        buffer.push(1);
                        buffer.extend(v.to_le_bytes());
                    }
                    ValueRef::Real(v) => {
                        buffer.push(2);
                        buffer.extend(v.to_bits().to_le_bytes());
                    }
                    ValueRef::Text(v) | ValueRef::Blob(v) => {
                        buffer.push(3);
                        buffer.extend((v.len() as u64).to_le_bytes());
                        buffer.extend(v);
                    }
                }
            }
            if buffer.len() >= 65536 {
                hash.update(&buffer);
                buffer.clear();
            }
        }
        hash.update(&buffer);
        buffer.clear();
    }
    Ok(*hash.finalize().as_bytes())
}
