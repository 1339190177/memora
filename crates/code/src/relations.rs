//! Persist and resolve USES_TYPE, IMPLEMENTS, READS_FIELD and TESTS edges.
//! CALLS and IMPORTS stay on their existing tables and linker.
use crate::lang::Family;
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

pub const KINDS: [&str; 4] = ["USES_TYPE", "IMPLEMENTS", "READS_FIELD", "TESTS"];

pub fn known(relation: &str) -> bool {
    matches!(
        relation,
        "CALLS"
            | "calls"
            | "IMPORTS"
            | "imports"
            | "ALL"
            | "all"
            | "USES_TYPE"
            | "IMPLEMENTS"
            | "READS_FIELD"
            | "TESTS"
    ) || KINDS.iter().any(|k| k.eq_ignore_ascii_case(relation))
}

pub fn normalize(relation: &str) -> String {
    relation.to_ascii_uppercase()
}

struct Def {
    id: i64,
    file: i64,
    kind: String,
    owner: String,
}

pub fn link(db: &Connection, project: &str) -> Result<()> {
    let mut definitions: HashMap<(u8, String), Vec<Def>> = HashMap::new();
    let mut methods: HashMap<(i64, String), HashSet<String>> = HashMap::new();
    let mut interfaces: Vec<(i64, i64, String, HashSet<String>)> = Vec::new();
    let mut stmt = db.prepare(
        "SELECT s.id,s.file,s.name,s.qualified,s.kind,f.path FROM code_symbol s
         JOIN code_file f ON f.id=s.file WHERE f.project=?",
    )?;
    let mut rows = stmt.query([project])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(5)?;
        let family = Family::of(std::path::Path::new(&path))
            .map(Family::id)
            .unwrap_or(0);
        let name: String = row.get(2)?;
        let qualified: String = row.get(3)?;
        let kind: String = row.get(4)?;
        let file: i64 = row.get(1)?;
        let id: i64 = row.get(0)?;
        if kind == "function"
            && let Some((owner, method)) = qualified.rsplit_once("::")
        {
            methods
                .entry((file, owner.to_owned()))
                .or_default()
                .insert(method.to_owned());
        }
        definitions.entry((family, name)).or_default().push(Def {
            id,
            file,
            kind: kind.clone(),
            owner: qualified
                .rsplit_once("::")
                .map(|(o, _)| o.to_owned())
                .unwrap_or_default(),
        });
        if kind == "interface" {
            interfaces.push((id, file, qualified, HashSet::new()));
        }
    }
    drop(rows);
    for (id, file, qualified, methods_out) in &mut interfaces {
        let mut stmt = db.prepare(
            "SELECT name FROM code_symbol WHERE file=? AND kind='function' AND qualified LIKE ?",
        )?;
        let prefix = format!("{qualified}::%");
        let mut rows = stmt.query(params![*file, prefix])?;
        while let Some(row) = rows.next()? {
            methods_out.insert(row.get(0)?);
        }
        let _ = id;
    }

    let mut edges = db.prepare(
        "SELECT r.rowid,s.file,s.qualified,f.path,r.kind,r.name,r.receiver
         FROM code_rel r
         JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file
         WHERE f.project=?",
    )?;
    let mut updates = Vec::new();
    let mut rows = edges.query([project])?;
    while let Some(row) = rows.next()? {
        let file: i64 = row.get(1)?;
        let caller: String = row.get(2)?;
        let path: String = row.get(3)?;
        let kind: String = row.get(4)?;
        let name: String = row.get(5)?;
        let receiver: String = row.get(6)?;
        let family = Family::of(std::path::Path::new(&path))
            .map(Family::id)
            .unwrap_or(0);
        let target_name = if kind == "READS_FIELD" && !receiver.is_empty() && receiver != "*" {
            if matches!(receiver.as_str(), "self" | "this" | "Self") {
                caller
                    .rsplit_once("::")
                    .map(|(o, _)| o.rsplit("::").next().unwrap_or(o).to_owned())
                    .unwrap_or(name.clone())
            } else {
                receiver.clone()
            }
        } else {
            name.clone()
        };
        let candidates = definitions.get(&(family, target_name.clone()));
        let mut best = None;
        let mut ties = 0;
        for def in candidates.into_iter().flatten() {
            let prefer_type = matches!(kind.as_str(), "USES_TYPE" | "IMPLEMENTS" | "READS_FIELD");
            if prefer_type && !matches!(def.kind.as_str(), "type" | "interface" | "enum" | "alias")
            {
                continue;
            }
            if kind == "TESTS" && def.kind == "function" && def.owner.is_empty() {
                // keep
            }
            let score = if def.file == file { 2 } else { 1 };
            match best {
                Some((_, best_score)) if score < best_score => {}
                Some((_, best_score)) if score == best_score => {
                    ties += 1;
                    best = None;
                }
                _ => {
                    best = Some((def.id, score));
                    ties = 0;
                }
            }
        }
        let target = if ties == 0 { best.map(|b| b.0) } else { None };
        let (resolution, confidence) = if target.is_some() {
            ("resolved", 0.9)
        } else {
            ("unresolved", 0.0)
        };
        updates.push((row.get::<_, i64>(0)?, target, resolution, confidence));
    }
    drop(rows);
    let mut write =
        db.prepare("UPDATE code_rel SET target=?,resolution=?,confidence=? WHERE rowid=?")?;
    for (id, target, resolution, confidence) in updates {
        write.execute(params![target, resolution, confidence, id])?;
    }

    // Call-based TESTS: a test function exercises every resolved callee.
    db.execute(
        "DELETE FROM code_rel WHERE kind='TESTS' AND receiver='call'",
        [],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO code_rel(src,kind,name,receiver,line,target,resolution,confidence)
         SELECT c.caller,'TESTS',t.name,'call',c.line,c.target,'call',COALESCE(c.confidence,0.8)
         FROM code_call c
         JOIN code_symbol s ON s.id=c.caller
         JOIN code_file f ON f.id=s.file
         JOIN code_symbol t ON t.id=c.target
         WHERE f.project=? AND s.is_test=1 AND c.target IS NOT NULL",
        [project],
    )?;

    // Go implicit interfaces: a named type implements an interface when it
    // declares every interface method.
    for (iface_id, iface_file, iface_name, iface_methods) in &interfaces {
        if iface_methods.is_empty() {
            continue;
        }
        let mut types = db.prepare(
            "SELECT s.id,s.file,s.name FROM code_symbol s
             JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND s.kind='type'",
        )?;
        let mut rows = types.query([project])?;
        while let Some(row) = rows.next()? {
            let type_id: i64 = row.get(0)?;
            let type_file: i64 = row.get(1)?;
            let type_name: String = row.get(2)?;
            let owned = methods
                .get(&(type_file, type_name.clone()))
                .cloned()
                .unwrap_or_default();
            if iface_methods.iter().all(|m| owned.contains(m)) {
                db.execute(
                    "INSERT OR IGNORE INTO code_rel(src,kind,name,receiver,line,target,resolution,confidence)
                     VALUES(?,'IMPLEMENTS',?,'implicit',1,?,'implicit_interface',0.75)",
                    params![type_id, iface_name, iface_id],
                )?;
            }
        }
        let _ = iface_file;
    }
    Ok(())
}
