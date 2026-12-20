//! Bounded file associations for natural-language searches. Never extend an
//! exact location request or let an inferred neighbour replace the winner.
use super::{CodeIndex, Scores, Verified, verify};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use std::path::Path;

fn sibling_paths(path: &str) -> Option<(&str, Vec<String>)> {
    for (declaration, extensions) in [
        (".d.ts", &[".js", ".jsx", ".ts", ".tsx"][..]),
        (".d.mts", &[".mjs", ".mts"][..]),
        (".d.cts", &[".cjs", ".cts"][..]),
    ] {
        let base = path
            .strip_suffix(declaration)
            .or_else(|| extensions.iter().find_map(|ext| path.strip_suffix(ext)));
        if let Some(base) = base {
            let mut paths = vec![format!("{base}{declaration}")];
            paths.extend(extensions.iter().map(|ext| format!("{base}{ext}")));
            return Some((base.rsplit('/').next()?, paths));
        }
    }
    None
}

// Move one representative into the result window. The caller still has
// to materialize and verify the symbol, its snippet and its references.
pub(super) fn include(
    ranked: &mut Vec<(f32, i64)>,
    scores: &mut Scores,
    at: usize,
    file: i64,
    id: i64,
) {
    if let Some(i) = ranked.iter().position(|&(_, symbol)| symbol == id) {
        if i <= at {
            return;
        }
        ranked.remove(i);
    }
    let c = scores.entry(id).or_default();
    c.file = Some(file);
    ranked.insert(at.min(ranked.len()), (c.score, id));
}

impl CodeIndex<'_> {
    pub(super) fn pair_declaration(
        &self,
        ranked: &mut Vec<(f32, i64)>,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<()> {
        let Some(&(_, seed)) = ranked.first() else {
            return Ok(());
        };
        let Some(file) = scores[&seed].file else {
            return Ok(());
        };
        let path: String = self.db.query_row(
            "SELECT path FROM code_file WHERE project=? AND id=?",
            params![self.project, file],
            |r| r.get(0),
        )?;
        // The first hit has already gone through diversify_shortlist.
        if !matches!(verified.checked.get(&path), Some(Some(_))) {
            return Ok(());
        }
        let Some((stem, paths)) = sibling_paths(&path) else {
            return Ok(());
        };
        // Accept exactly one implementation and one declaration. In particular,
        // a .js plus a .tsx without a declaration is not a pair.
        if !verified.allowed.contains(&paths[0])? {
            return Ok(());
        }
        let mut implementation = None;
        for candidate in &paths[1..] {
            if verified.allowed.contains(candidate)? {
                if implementation.is_some() {
                    return Ok(());
                }
                implementation = Some(candidate);
            }
        }
        let Some(implementation) = implementation else {
            return Ok(());
        };
        let other = if paths[0] == path {
            implementation
        } else {
            &paths[0]
        };
        let mut stmt = self.db.prepare_cached(
            "SELECT f.id,f.digest,s.id FROM code_file f JOIN code_symbol s ON s.file=f.id
             WHERE f.project=?1 AND f.path=?2
             ORDER BY (s.name=?3) DESC,(s.name=?3||'Props') DESC,
                      (s.kind IN ('interface','type','function')) DESC,s.first_line,s.id LIMIT 1",
        )?;
        let mut rows = stmt.query(params![self.project, other, stem])?;
        if let Some(row) = rows.next()?
            && verify(verified, Path::new(self.project), other, row.get(1)?)?
        {
            include(ranked, scores, 1, row.get(0)?, row.get(2)?);
        }
        Ok(())
    }
}

// A strong class or wrapper can hide the implementation in another module.
// Follow one resolved edge from the winning file, never a recursive walk.
impl CodeIndex<'_> {
    pub(super) fn related_implementation(
        &self,
        task: &str,
        ranked: &mut Vec<(f32, i64)>,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<()> {
        let Some(&(_, seed)) = ranked.first() else {
            return Ok(());
        };
        let Some(file) = scores[&seed].file else {
            return Ok(());
        };
        let words = super::terms(task);
        let preference = super::source::SourcePreference::new(task);
        let relevant = |name: &str| {
            if name.len() < 5
                || matches!(
                    name,
                    "default" | "index" | "value" | "utils" | "input" | "output"
                )
            {
                return false;
            }
            let parts = super::terms(name);
            let mut tokens = parts.split_whitespace().peekable();
            tokens.peek().is_some() && tokens.all(|w| words.split_whitespace().any(|q| q == w))
        };
        // As in resolve::lookup, a default import binds the named export in
        // the target module. Resolve only outbound edges and reject missing,
        // ambiguous or forwarded bindings. Reverse edges still need "default".
        let mut edges = self.db.prepare_cached(
            "SELECT a.path,b.path,i.local,
                    CASE WHEN i.file=?1 AND i.original='default' THEN (
                        SELECT min(d.original) FROM code_import d
                        WHERE d.file=i.target AND d.local='default'
                        HAVING min(d.original)=max(d.original) AND max(d.module)=''
                    ) ELSE i.original END,
                    i.file,i.target,a.digest,b.digest
             FROM code_import i
             JOIN code_file a ON a.id=i.file JOIN code_file b ON b.id=i.target
             WHERE (i.file=?1 OR i.target=?1) AND i.file!=i.target AND a.project=?2 AND b.project=?2
               AND i.local!='*' AND i.original!='*'
               AND NOT EXISTS (SELECT 1 FROM code_import j WHERE j.file=i.file AND j.local=i.local
                 AND (j.target IS NOT i.target OR j.original!=i.original))
             ORDER BY (i.file=?1) DESC, i.line, a.path, b.path LIMIT 64",
        )?;
        let mut called = self.db.prepare_cached(
            "SELECT t.id FROM code_symbol t JOIN code_call c ON c.target=t.id
             JOIN code_symbol s ON s.id=c.caller
             WHERE t.file=?1 AND t.name=?2 AND s.file=?3 AND c.confidence>=0.8
               AND c.forwarded IS NULL AND c.declared IS NULL
             ORDER BY c.confidence DESC,c.line,t.id LIMIT 1",
        )?;
        let mut uses = self.db.prepare_cached(
            "SELECT s.id,c.body FROM code_symbol s JOIN code_chunk c ON c.symbol=s.id
             WHERE s.file=?1 AND instr(c.body,?2)>0
             ORDER BY s.last_line-s.first_line,s.first_line,s.id,c.id LIMIT 16",
        )?;
        let mut rows = edges.query(params![file, self.project])?;
        while let Some(r) = rows.next()? {
            let local = r.get_ref(2)?.as_str()?;
            let Some(original) = r.get_ref(3)?.as_str_or_null()? else {
                continue;
            };
            if !relevant(local) && !relevant(original) {
                continue;
            }
            let source = r.get_ref(0)?.as_str()?;
            let target = r.get_ref(1)?.as_str()?;
            let from = r.get::<_, i64>(4)?;
            let to = r.get::<_, i64>(5)?;
            let (path, related, hit) = if from == file {
                // A matching import alone does not prove that a wrapper calls it.
                (
                    target,
                    to,
                    called
                        .query_row(params![to, original, file], |r| r.get::<_, i64>(0))
                        .optional()?,
                )
            } else {
                // A default-exported helper often belongs to its sibling
                // component. Do not fan out to distant API consumers.
                if original != "default"
                    || Path::new(source).parent() != Path::new(target).parent()
                    || Path::new(target).file_stem().is_none_or(|s| s != local)
                {
                    continue;
                }
                let mut chunks = uses.query(params![from, local])?;
                let mut hit = None;
                while let Some(chunk) = chunks.next()? {
                    if super::importers::mentions(chunk.get_ref(1)?.as_str()?, local) {
                        hit = Some(chunk.get(0)?);
                        break;
                    }
                }
                (source, from, hit)
            };
            let Some(id) = hit else { continue };
            if preference.weight(path) < 1.
                || !verify(verified, Path::new(self.project), source, r.get(6)?)?
                || !verify(verified, Path::new(self.project), target, r.get(7)?)?
            {
                continue;
            }
            if !ranked
                .iter()
                .take(4)
                .any(|&(_, id)| scores[&id].file == Some(related))
            {
                include(ranked, scores, 3, related, id);
            }
            break;
        }
        Ok(())
    }
}

// Two independently retrieved files may use the same implementation type.
// Only spend the fifth slot when the title or the next five files corroborates it.
impl CodeIndex<'_> {
    pub(super) fn shared_type(
        &self,
        task: &str,
        ranked: &mut Vec<(f32, i64)>,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<bool> {
        let Some((title, _)) = task.trim().split_once('\n') else {
            return Ok(false);
        };
        // Incidental wording in reproduction steps should not change the heading's intent.
        if title.len() > 240
            || !matches!(
                super::Intent::detect(title),
                super::Intent::General | super::Intent::Implementation
            )
        {
            return Ok(false);
        }
        let top = ranked
            .iter()
            .take(5)
            .filter_map(|&(_, id)| scores[&id].file)
            .collect::<Vec<_>>();
        if top.len() < 2 {
            return Ok(false);
        }
        let preference = super::source::SourcePreference::new(title);
        let mut edges = self.db.prepare_cached(
            "SELECT a.path,a.digest,i.target,i.local FROM code_import i
             JOIN code_file a ON a.id=i.file
             WHERE i.file=?1 AND a.project=?2 AND i.target IS NOT NULL AND i.target<>i.file
             AND length(i.local)>=4 AND i.local GLOB '[A-Z]*'
             AND (i.original=i.local OR (i.original='default' AND
                  (SELECT min(d.original) FROM code_import d WHERE d.file=i.target AND d.local='default'
                   HAVING min(d.original)=max(d.original) AND max(d.module)='')=i.local))
             AND NOT EXISTS (SELECT 1 FROM code_import j WHERE j.file=i.file AND j.local=i.local
                  AND (j.target IS NOT i.target OR j.original!=i.original))
             ORDER BY i.local,i.module,i.original,i.line LIMIT 64")?;
        let mut votes = std::collections::BTreeMap::new();
        for &file in &top {
            let mut rows = edges.query(params![file, self.project])?;
            while let Some(row) = rows.next()? {
                let target = row.get::<_, i64>(2)?;
                if top.contains(&target) {
                    continue;
                }
                let name = row.get_ref(3)?.as_str()?;
                let named = title
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|s| {
                        s.eq_ignore_ascii_case(name)
                            || s.strip_suffix('s')
                                .is_some_and(|w| w.eq_ignore_ascii_case(name))
                    });
                let nearby = ranked
                    .iter()
                    .take(10)
                    .any(|&(_, id)| scores[&id].file == Some(target));
                if !named && !nearby {
                    continue;
                }
                let path = row.get_ref(0)?.as_str()?;
                if preference.weight(path) < 1.
                    || !verify(verified, Path::new(self.project), path, row.get(1)?)?
                {
                    break;
                }
                votes
                    .entry((target, name.to_owned()))
                    .or_insert_with(super::BTreeSet::new)
                    .insert(file);
            }
        }
        let mut shared = votes.into_iter().filter(|(_, sources)| sources.len() >= 2);
        let Some(((target, name), _)) = shared.next() else {
            return Ok(false);
        };
        if shared.next().is_some() {
            return Ok(false);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT s.id,f.path,f.digest FROM code_file f JOIN code_symbol s ON s.file=f.id
             WHERE f.id=?1 AND f.project=?2 AND s.name=?3 AND s.kind='type' LIMIT 2",
        )?;
        let mut rows = stmt.query(params![target, self.project, name])?;
        if let Some(row) = rows.next()? {
            let path = row.get_ref(1)?.as_str()?;
            if preference.weight(path) == 1.
                && verify(verified, Path::new(self.project), path, row.get(2)?)?
            {
                let id = row.get(0)?;
                if rows.next()?.is_none() {
                    include(ranked, scores, 4, target, id);
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_type_needs_two_fresh_importers_and_query_support() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let paths = ["a.ts", "b.ts", "Panel.ts"];
        for path in paths {
            std::fs::write(root.join(path), path)?;
            db.execute(
                "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                params![index.project, path, crate::digest(path)],
            )?;
        }
        db.execute_batch("INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
            VALUES(3,3,'Panel','Panel','type',1,1,'','[]');
            INSERT INTO code_import VALUES(1,'Panel','./Panel','default',1,3),
            (2,'Panel','./Panel','default',1,3),(3,'default','','Panel',1,NULL);")?;
        let found = |title: &str| {
            let mut verified = Verified::new(paths.map(str::to_owned).to_vec());
            let mut scores = Scores::new();
            for id in [1, 2] {
                scores.entry(id).or_default().file = Some(id);
            }
            index.shared_type(
                &format!("{title}\nSteps to reproduce"),
                &mut vec![(2., 1), (1., 2)],
                &mut scores,
                &mut verified,
            )
        };
        assert!(found("Panels are blank")?);
        assert!(!found("Windows are blank")?);
        for path in paths {
            std::fs::write(root.join(path), "changed")?;
            assert!(!found("Panels are blank")?);
            std::fs::write(root.join(path), path)?;
        }
        db.execute(
            "INSERT INTO code_import VALUES(2,'Panel','./Other','default',2,NULL)",
            [],
        )?;
        assert!(!found("Panels are blank")?);
        Ok(())
    }

    #[test]
    fn default_import_follows_the_unique_export_under_its_real_name() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        std::fs::write(
            root.join("Drawer.ts"),
            "import resize from './scale'; export function draw(){ resize(); }",
        )?;
        std::fs::write(root.join("scale.ts"), "export default function stretch(){}")?;
        for args in [["init", "-q"], ["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        assert_eq!(index.refresh()?.linked_calls, 1);
        let (seed, file, target, module): (i64, i64, i64, i64) = db.query_row(
            "SELECT s.id,s.file,t.id,t.file FROM code_call c
             JOIN code_symbol s ON s.id=c.caller JOIN code_symbol t ON t.id=c.target
             WHERE s.name='draw' AND t.name='stretch'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let finds = |task: &str| -> Result<bool> {
            let mut scores = Scores::new();
            scores.entry(seed).or_default().file = Some(file);
            let mut ranked = vec![(1., seed)];
            let mut verified = Verified::new(["Drawer.ts".into(), "scale.ts".into()].into());
            index.related_implementation(task, &mut ranked, &mut scores, &mut verified)?;
            Ok(ranked.iter().any(|x| x.1 == target))
        };
        assert!(finds("how does the drawer resize?")?);
        assert!(finds("how does the drawer stretch?")?);
        assert!(!finds("how does the drawer close?")?);
        db.execute(
            "INSERT INTO code_import VALUES(?,'default','','other',2,NULL)",
            [module],
        )?;
        assert!(!finds("how does the drawer resize?")?);
        db.execute("DELETE FROM code_import WHERE local='default'", [])?;
        assert!(!finds("how does the drawer resize?")?);
        Ok(())
    }

    #[test]
    fn one_hop_requires_query_evidence_and_two_fresh_endpoints() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let files = [
            ("Drawer.ts", "function view(){ resize(); }"),
            ("scale.ts", "function resize(){}"),
        ];
        for (path, text) in files {
            std::fs::write(root.join(path), text)?;
            db.execute(
                "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                params![index.project, path, crate::digest(text)],
            )?;
        }
        db.execute_batch("
            INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test)
            VALUES(1,'view','view','function',1,1,'','[]',0),(2,'resize','resize','function',1,1,'','[]',0);
            INSERT INTO code_import VALUES(1,'resize','./scale','resize',1,2);
            INSERT INTO code_call(caller,name,receiver,line,target,confidence)
            VALUES(1,'resize','',1,2,0.99);")?;
        let related = |text: &str| -> Result<bool> {
            let mut scores = Scores::new();
            scores.entry(1).or_default().file = Some(1);
            let mut ranked = vec![(1., 1)];
            let mut verified = Verified::new(files.iter().map(|f| f.0.to_string()).collect());
            index.related_implementation(text, &mut ranked, &mut scores, &mut verified)?;
            Ok(ranked.iter().any(|x| x.1 == 2))
        };
        assert!(related("how does the drawer resize?")?);
        assert!(!related("where does the drawer close?")?);
        db.execute("UPDATE code_call SET confidence=0.1", [])?;
        assert!(!related("how does the drawer resize?")?);
        db.execute("UPDATE code_call SET confidence=1", [])?;
        for (path, text) in files {
            std::fs::write(root.join(path), "changed")?;
            assert!(!related("how does the drawer resize?")?);
            std::fs::write(root.join(path), text)?;
        }
        db.execute_batch("
            DELETE FROM code_import;
            INSERT INTO code_import VALUES(2,'Drawer','./Drawer','default',1,1);
            INSERT INTO code_chunk(symbol,first_line,last_line,body,prefix) VALUES(2,1,1,'OtherDrawer()','');")?;
        assert!(!related("drawer does not open")?);
        db.execute("UPDATE code_chunk SET body='Drawer()'", [])?;
        assert!(related("drawer does not open")?);
        Ok(())
    }
}
