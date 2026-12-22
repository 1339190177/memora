//! Derive keys from the currently visible, parsed project. No path, text,
//! symbol ID or search result is borrowed from another worktree.
use super::Kind;
use crate::{CodeIndex, TrackedTree, vectors::chunk_input};
use anyhow::{Result, ensure};
use memora_model as embedding;
use memora_storage::sensitive;
use rusqlite::{OptionalExtension, Row, params};
use std::path::Path;

fn brief(path: &str, qualified: &str, name: &str, actions: &str, topics: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    let mut seen = name.split_whitespace().collect::<Vec<_>>();
    let words = actions
        .split_whitespace()
        .take(3)
        .chain(topics.split_whitespace())
        .filter(|w| {
            if seen.contains(w) {
                return false;
            }
            seen.push(w);
            true
        })
        .take(10)
        .collect::<Vec<_>>()
        .join(" ");
    format!("{stem} {qualified}\n{words}")
}

impl Kind {
    fn column(self) -> &'static str {
        match self {
            Self::Brief => "symbol",
            Self::Module => "module",
            Self::Body => "chunk",
        }
    }

    // The exact same projection builds the cache key and the inference request.
    fn source(self) -> &'static str {
        match self {
            Self::Brief => {
                "SELECT t.id,f.path,t.qualified,p.name,p.actions,p.topics
                FROM code_symbol t JOIN code_file f ON f.id=t.file
                JOIN code_purpose p ON p.rowid=t.id WHERE f.project=?1"
            }
            Self::Body => {
                "SELECT t.id,f.path,s.qualified,t.prefix,t.body
                FROM code_chunk t JOIN code_symbol s ON s.id=t.symbol
                JOIN code_file f ON f.id=s.file WHERE f.project=?1"
            }
            Self::Module => "SELECT t.id,t.path,t.summary FROM code_module t WHERE t.project=?1",
        }
    }

    fn text(self, row: &Row) -> rusqlite::Result<Option<String>> {
        let path = row.get_ref(1)?.as_str()?;
        let field = |n| row.get_ref(n)?.as_str().map_err(rusqlite::Error::from);
        let text = match self {
            Self::Brief => brief(path, field(2)?, field(3)?, field(4)?, field(5)?),
            Self::Module => format!("{path}\nResponsibilities: {}", field(2)?),
            Self::Body => chunk_input(path, field(2)?, field(3)?, field(4)?),
        };
        Ok((!sensitive(path) && !sensitive(&text)).then_some(text))
    }

    pub(super) fn input(
        self,
        db: &rusqlite::Connection,
        project: &str,
        row: i64,
    ) -> Result<String> {
        let sql = format!("{} AND t.id=?2", self.source());
        db.prepare_cached(&sql)?
            .query_row(params![project, row], |r| self.text(r))?
            .ok_or_else(|| anyhow::anyhow!("changed or sensitive code input"))
    }

    pub(super) fn key(self, namespace: &[u8; 32], text: &str) -> [u8; 32] {
        let mut h = blake3::Hasher::new_keyed(namespace);
        h.update(self.column().as_bytes());
        h.update(&[0]);
        h.update(text.as_bytes());
        *h.finalize().as_bytes()
    }
}

/// Historical managed llama.cpp namespace. Existing indexes keep this hash.
pub fn llama_namespace(repository: &[u8; 32], weights: &[u8; 32]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_keyed(repository);
    hash.update(b"memora-code-v1:last:normalized:f32:");
    hash.update(embedding::MODEL.as_bytes());
    hash.update(&(embedding::DIM as u64).to_le_bytes());
    hash.update(weights);
    *hash.finalize().as_bytes()
}

/// Namespace for a backend. Managed llama.cpp with a GGUF fingerprint keeps
/// [`llama_namespace`]. Any other backend mixes its identity into a v2 hash so
/// the same alias, dimension and weights cannot reuse llama.cpp vectors.
pub fn embedding_namespace(
    repository: &[u8; 32],
    weights: &[u8; 32],
    backend: &str,
    legacy_llama: bool,
) -> [u8; 32] {
    let legacy = llama_namespace(repository, weights);
    if legacy_llama {
        return legacy;
    }
    let mut hash = blake3::Hasher::new_keyed(repository);
    hash.update(b"memora-code-v2:backend:");
    hash.update(backend.as_bytes());
    hash.update(&[0]);
    hash.update(&legacy);
    *hash.finalize().as_bytes()
}

impl CodeIndex<'_> {
    /// Called only with the content fingerprint of a managed local GGUF.
    /// Format changes must bump this version, including pooling and precision.
    pub fn bind_worktree(
        &self,
        tree: &TrackedTree,
        weights: &[u8; 32],
        check: impl FnMut() -> Result<()>,
    ) -> Result<usize> {
        self.bind_worktree_backend(tree, weights, embedding::LEGACY_LLAMA_BACKEND, true, check)
    }

    /// Bind the worktree to a specific embedding backend and weight identity.
    /// Format changes must bump this version, including pooling and precision.
    pub fn bind_worktree_backend(
        &self,
        tree: &TrackedTree,
        weights: &[u8; 32],
        backend: &str,
        legacy_llama: bool,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<usize> {
        ensure!(
            tree.root == Path::new(self.project),
            "project directory changed"
        );
        self.ensure_embedding_schema()?;
        let namespace = embedding_namespace(&tree.repository, weights, backend, legacy_llama);
        let stored_backend = if legacy_llama {
            embedding::LEGACY_LLAMA_BACKEND
        } else {
            backend
        };
        let tx = rusqlite::Transaction::new_unchecked(
            self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        if let Some(previous) = self.namespace()? {
            tx.execute(
                "UPDATE code_vector SET namespace=?1 WHERE namespace IS NULL AND id IN
                 (SELECT input FROM code_ref WHERE input IS NOT NULL AND scope=
                  (SELECT id FROM code_scope WHERE project=?2))",
                params![previous, self.project],
            )?;
        }
        if self.namespace()? != Some(namespace) {
            tx.execute("DELETE FROM code_scope WHERE project=?", [self.project])?;
            tx.execute(
                "INSERT INTO code_scope(project,repository,namespace,backend) VALUES(?,?,?,?)",
                params![self.project, tree.repository, namespace, stored_backend],
            )?;
        } else {
            tx.execute(
                "UPDATE code_scope SET backend=? WHERE project=?",
                params![stored_backend, self.project],
            )?;
        }
        // A CLI without the local-model feature may have refreshed files
        // since the workbench exited. Repair missing bindings on reopen too.
        let hits = self.register(namespace, &mut check)?;
        self.collect_unused()?;
        check()?;
        tx.commit()?;
        Ok(hits)
    }

    pub(super) fn namespace(&self) -> Result<Option<[u8; 32]>> {
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_scope')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        Ok(self
            .db
            .query_row(
                "SELECT namespace FROM code_scope WHERE project=?",
                [self.project],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(crate) fn stored_backend(&self) -> Result<String> {
        if !memora_storage::column_exists(self.db, "code_scope", "backend")? {
            return Ok(embedding::LEGACY_LLAMA_BACKEND.into());
        }
        Ok(self
            .db
            .query_row(
                "SELECT backend FROM code_scope WHERE project=?",
                [self.project],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .filter(|token| !token.is_empty())
            .unwrap_or_else(|| embedding::LEGACY_LLAMA_BACKEND.into()))
    }

    /// Skip automatic dense comparison when the live endpoint is a different
    /// runtime from the bound index. A probe failure is an error so callers can
    /// report the encoder as offline. Injected test encoders still run when the
    /// port cannot be probed.
    pub(crate) fn live_backend_matches_scope(&self) -> Result<bool> {
        if self.namespace()?.is_none() {
            return Ok(true);
        }
        let stored = self.stored_backend()?;
        let stored_namespace = self.namespace()?;
        let repository: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT repository FROM code_scope WHERE project=?",
                [self.project],
                |r| r.get(0),
            )
            .optional()?;
        let port = embedding::Settings::read(self.db)?.embedding;
        match embedding::resolve_embedding_space(&embedding::client(2), port) {
            Ok(space) => {
                if !embedding::same_backend(&stored, space.backend.kind()) {
                    return Ok(false);
                }
                let Some(repository) =
                    repository.and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
                else {
                    return Ok(true);
                };
                let live = embedding_namespace(
                    &repository,
                    &space.weights,
                    space.namespace_backend(),
                    space.legacy_llama,
                );
                Ok(stored_namespace == Some(live))
            }
            Err(_) if self.encoder.is_some() => Ok(true),
            Err(error) => Err(error),
        }
    }

    fn ensure_embedding_schema(&self) -> Result<()> {
        memora_storage::add_column_if_missing(
            self.db,
            "code_scope",
            "backend",
            "TEXT NOT NULL DEFAULT 'llama.cpp'",
        )?;
        memora_storage::add_column_if_missing(self.db, "code_vector", "namespace", "BLOB")?;
        Ok(())
    }

    // Rebind before collecting orphan vectors. A line-number-only edit should
    // keep the same input even when it temporarily has no other owners.
    pub(crate) fn refresh_bindings(
        &self,
        tree: &TrackedTree,
        changed: bool,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<usize> {
        let removed = self.db.execute(
            "DELETE FROM code_scope WHERE project=? AND repository<>?",
            params![self.project, tree.repository],
        )?;
        if !changed && removed == 0 {
            return Ok(0);
        }
        self.ensure_embedding_schema()?;
        let hits = if let Some(ns) = self.namespace()? {
            self.register(ns, &mut check)?
        } else {
            0
        };
        self.collect_unused()?;
        Ok(hits)
    }

    fn collect_unused(&self) -> Result<()> {
        // Keep filled vectors from other backends so switching back can reuse
        // them. Empty slots and the current namespace still collect normally.
        let current = self.namespace()?;
        if memora_storage::column_exists(self.db, "code_vector", "namespace")? {
            self.db.execute(
                "DELETE FROM code_vector WHERE id IN (SELECT input FROM code_released) AND NOT EXISTS
                (SELECT 1 FROM code_ref WHERE input=code_vector.id)
                AND (vector IS NULL OR namespace=?1)",
                params![current],
            )?;
        } else {
            self.db.execute(
                "DELETE FROM code_vector WHERE id IN (SELECT input FROM code_released) AND NOT EXISTS
                (SELECT 1 FROM code_ref WHERE input=code_vector.id)",
                [],
            )?;
        }
        // Keep release markers for retained inactive-backend vectors so a later
        // switch-back can still collect inputs that disappeared meanwhile.
        if memora_storage::column_exists(self.db, "code_vector", "namespace")? {
            self.db.execute(
                "DELETE FROM code_released WHERE input NOT IN (SELECT id FROM code_vector)
                 OR input IN (SELECT input FROM code_ref WHERE input IS NOT NULL)
                 OR input IN (SELECT id FROM code_vector WHERE vector IS NULL OR namespace=?1 OR namespace IS NULL)",
                params![current],
            )?;
        } else {
            self.db.execute("DELETE FROM code_released", [])?;
        }
        Ok(())
    }

    fn register(&self, ns: [u8; 32], check: &mut impl FnMut() -> Result<()>) -> Result<usize> {
        let scope: i64 = self.db.query_row(
            "SELECT id FROM code_scope WHERE project=?",
            [self.project],
            |r| r.get(0),
        )?;
        let mut put = self
            .db
            .prepare("INSERT OR IGNORE INTO code_vector(key,namespace) VALUES(?,?)")?;
        let mut lookup = self
            .db
            .prepare("SELECT id, length(vector)=?2 FROM code_vector WHERE key=?1")?;
        let mut hits = 0;
        for kind in [Kind::Brief, Kind::Module, Kind::Body] {
            let col = kind.column();
            let mut missing = self.db.prepare(&format!(
                "{} AND NOT EXISTS(SELECT 1 FROM code_ref r WHERE r.{col}=t.id)",
                kind.source()
            ))?;
            let mut bind = self.db.prepare(&format!(
                "INSERT INTO code_ref(scope,{col},input) VALUES(?,?,?)"
            ))?;
            let mut rows = missing.query([self.project])?;
            let mut n = 0;
            while let Some(row) = rows.next()? {
                if n % 256 == 0 {
                    check()?;
                }
                n += 1;
                // A NULL input marks a filtered source. It is never sent.
                let input = if let Some(text) = kind.text(row)? {
                    let key = kind.key(&ns, &text);
                    let id = if put.execute(params![key, ns.as_slice()])? == 1 {
                        self.db.last_insert_rowid()
                    } else {
                        let (id, ready) = lookup
                            .query_row(params![key, (embedding::DIM * 4) as i64], |r| {
                                Ok((r.get(0)?, r.get::<_, Option<bool>>(1)?))
                            })?;
                        hits += usize::from(ready == Some(true));
                        id
                    };
                    Some(id)
                } else {
                    None
                };
                bind.execute(params![scope, row.get::<_, i64>(0)?, input])?;
            }
        }
        self.db.execute(
            "INSERT OR IGNORE INTO code_revision(scope) VALUES(?)",
            [scope],
        )?;
        Ok(hits)
    }
}

#[test]
fn short_representation_uses_the_same_terms_as_the_recall_benchmark() {
    assert_eq!(
        brief(
            "src/a.rs",
            "Api::open",
            "api open",
            "read open file fourth",
            "file local read code"
        ),
        "a Api::open\nread file local code"
    );
}

#[test]
fn same_alias_and_weights_still_split_backends() {
    let repository = [3; 32];
    let weights = [9; 32];
    let llama = llama_namespace(&repository, &weights);
    let onnx = embedding_namespace(&repository, &weights, "onnxruntime", false);
    let unknown = embedding_namespace(&repository, &weights, "external:abcd", false);
    assert_eq!(
        llama,
        embedding_namespace(&repository, &weights, embedding::LEGACY_LLAMA_BACKEND, true)
    );
    assert_ne!(llama, onnx);
    assert_ne!(llama, unknown);
    assert_ne!(onnx, unknown);
}

#[test]
fn existing_managed_llama_namespace_stays_on_the_historical_hash() {
    let repository = [1; 32];
    let weights = [2; 32];
    let mut hash = blake3::Hasher::new_keyed(&repository);
    hash.update(b"memora-code-v1:last:normalized:f32:");
    hash.update(embedding::MODEL.as_bytes());
    hash.update(&(embedding::DIM as u64).to_le_bytes());
    hash.update(&weights);
    assert_eq!(
        llama_namespace(&repository, &weights),
        *hash.finalize().as_bytes()
    );
}
