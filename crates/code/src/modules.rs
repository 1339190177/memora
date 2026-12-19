//! Project-local, extractive summaries. No chat model or additional source reads.
use super::{CodeIndex, search::terms};
use anyhow::Result;
use rusqlite::params;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

pub(crate) fn meaningful(word: &str) -> bool {
    (3..=48).contains(&word.len())
        && word.chars().any(char::is_alphabetic)
        && !matches!(
            word,
            "the"
                | "for"
                | "and"
                | "from"
                | "this"
                | "let"
                | "self"
                | "mut"
                | "pub"
                | "crate"
                | "impl"
                | "struct"
                | "enum"
                | "type"
                | "return"
                | "function"
                | "const"
                | "var"
                | "class"
                | "def"
                | "async"
                | "await"
                | "true"
                | "false"
                | "str"
                | "string"
                | "bool"
                | "none"
                | "some"
                | "null"
                | "new"
                | "else"
                | "into"
                | "clone"
                | "usize"
                | "u32"
                | "f32"
                | "ref"
                | "void"
                | "static"
                | "export"
                | "import"
                | "with"
                | "src"
                | "mod"
        )
}

#[derive(Default)]
struct Vocabulary(HashMap<String, usize>);
impl Vocabulary {
    fn add(&mut self, text: &str, weight: usize) {
        for w in text.split_whitespace().filter(|w| meaningful(w)) {
            *self.0.entry(w.to_owned()).or_default() += weight;
        }
    }
    fn top(self, n: usize) -> String {
        let mut items = self.0.into_iter().collect::<Vec<_>>();
        items.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        items
            .into_iter()
            .take(n)
            .map(|x| x.0)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl CodeIndex<'_> {
    pub(crate) fn has_modules(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_module')",
            [],
            |r| r.get(0),
        )?)
    }

    // Backfill on the first refresh of an existing v3 index. Subsequent
    // refreshes only summarize new definitions. Deletions cascade via trigger.
    pub(crate) fn refresh_modules(&self, changed: bool) -> Result<usize> {
        let mut missing = self.db.prepare(
            "SELECT s.id,t.symbol,s.calls,t.body,f.id FROM code_file f JOIN code_symbol s ON s.file=f.id
             JOIN code_terms t ON t.rowid=coalesce(s.fts,s.id) WHERE f.project=?
             AND NOT EXISTS (SELECT 1 FROM code_purpose p WHERE p.rowid=s.id)",
        )?;
        let mut put = self
            .db
            .prepare("INSERT INTO code_purpose(rowid,name,actions,topics) VALUES(?,?,?,?)")?;
        let mut rows = missing.query([self.project])?;
        let mut dirty = HashSet::new();
        while let Some(row) = rows.next()? {
            let mut calls = Vocabulary::default();
            calls.add(&terms(row.get_ref(2)?.as_str()?), 1);
            let mut topics = Vocabulary::default();
            topics.add(row.get_ref(3)?.as_str()?, 1);
            put.execute(params![
                row.get::<_, i64>(0)?,
                row.get_ref(1)?.as_str()?,
                calls.top(12),
                topics.top(28)
            ])?;
            dirty.insert(row.get::<_, i64>(4)?);
        }
        if changed || !dirty.is_empty() {
            self.fold_modules(&dirty)?;
        }
        Ok(self.db.query_row(
            "SELECT count(*) FROM code_module WHERE project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    fn fold_modules(&self, dirty: &HashSet<i64>) -> Result<()> {
        // A file summary depends only on its own definitions. Read it back
        // unchanged rather than tokenizing every symbol after a one-line edit.
        let mut files = self.db.prepare(
            "SELECT f.id,f.path,m.summary FROM code_file f LEFT JOIN code_module m
             ON m.project=f.project AND m.path=f.path WHERE f.project=?
             AND EXISTS(SELECT 1 FROM code_symbol s WHERE s.file=f.id)",
        )?;
        let mut terms_by_file = self.db.prepare(
            "SELECT p.name,p.actions,p.topics FROM code_symbol s JOIN code_purpose p
             ON p.rowid=s.id WHERE s.file=?",
        )?;
        // One contribution per file per ancestor so generated or very long
        // sources cannot dominate by repeating a token many times.
        let mut dirs = BTreeMap::<String, Vocabulary>::new();
        let mut entries = BTreeMap::new();
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            let id = row.get::<_, i64>(0)?;
            let file = row.get::<_, String>(1)?;
            let summary = match row.get::<_, Option<String>>(2)? {
                Some(summary) if !dirty.contains(&id) => summary,
                _ => {
                    let mut vocab = Vocabulary::default();
                    let mut words = terms_by_file.query([id])?;
                    while let Some(r) = words.next()? {
                        for (col, weight) in [(0, 5), (1, 2), (2, 1)] {
                            vocab.add(r.get_ref(col)?.as_str()?, weight);
                        }
                    }
                    vocab.top(42)
                }
            };
            let path = Path::new(&file);
            for parent in path
                .ancestors()
                .skip(1)
                .filter(|p| !p.as_os_str().is_empty())
            {
                let dir = dirs
                    .entry(parent.to_string_lossy().into_owned())
                    .or_default();
                dir.add(&summary, 1);
                if let Some(name) = path.file_stem().and_then(|s| s.to_str()) {
                    dir.add(&terms(name), 3);
                }
            }
            entries.insert(file, summary);
        }
        for (dir, vocab) in dirs {
            entries.insert(dir, vocab.top(42));
        }
        let mut write = self.db.prepare(
            "INSERT INTO code_module(project,path,summary) VALUES(?,?,?)
             ON CONFLICT(project,path) DO UPDATE SET summary=excluded.summary,vector=NULL,model=NULL
             WHERE summary!=excluded.summary",
        )?;
        for (path, summary) in &entries {
            write.execute(params![self.project, path, summary])?;
        }
        self.db.execute("DELETE FROM code_module WHERE project=? AND path NOT IN (SELECT value FROM json_each(?))",
            params![self.project,serde_json::to_string(&entries.keys().collect::<Vec<_>>())?])?;
        Ok(())
    }
}
