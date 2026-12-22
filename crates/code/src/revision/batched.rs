//! Large cold builds keep resolver evidence in the scratch index. Only the
//! ordered projection (including duplicate sites) must survive until linking.
use super::{
    ExtractMode, GitRepo, LinkStrings, Projection, Provenance, ResolvedLinks, RevRelation,
    RevisionGraph, git, keep_relation, parse_batch, revcache,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap};

const BATCH_FILES: usize = 128;
const BATCH_BYTES: usize = 4 * 1024 * 1024;

pub(super) fn eligible(
    blobs: &BTreeMap<String, String>,
    db: Option<&Connection>,
    repo: &GitRepo,
) -> bool {
    if blobs.len() < 512 && blobs.values().map(String::len).sum::<usize>() < 8 * 1024 * 1024 {
        return false;
    }
    // Keep the existing proof/audit path when a matching worktree is possible.
    let Some((db, project)) = db.zip(repo.root().to_str()) else {
        return true;
    };
    db.query_row(
        "SELECT count(*) FROM code_file WHERE project=?",
        [project],
        |row| row.get::<_, i64>(0),
    )
    .map_or(true, |count| count < blobs.len() as i64)
}

// The private scratch schema assigns consecutive file and symbol rowids
// starting at one. Manifest-only rows follow the source files.
struct Batch {
    symbols: (i64, i64),
    files: (i64, i64),
    sites: Vec<Site>,
}

// Preserve parser order and multiplicity even when the SQL linker collapses
// several sites to a single resolution key.
struct Site {
    fields: [u32; 6],
    line: usize,
    confidence: f64,
    provenance: Provenance,
}

impl Site {
    fn pack(edge: RevRelation, strings: &mut LinkStrings) -> Self {
        // Check pool size after each write pass, before reading these indices.
        let fields = [
            edge.from_id,
            edge.to_id,
            edge.kind,
            edge.resolution,
            edge.call_name,
            edge.call_receiver,
        ]
        .map(|text| strings.intern(&text) as u32);
        Self {
            fields,
            line: edge.line,
            confidence: edge.confidence,
            provenance: edge.provenance,
        }
    }

    fn unpack(&self, strings: &LinkStrings) -> RevRelation {
        let [from_id, to_id, kind, resolution, call_name, call_receiver] =
            self.fields.map(|id| strings.text(id as usize).to_owned());
        RevRelation {
            from_id,
            to_id,
            kind,
            resolution,
            call_name,
            call_receiver,
            line: self.line,
            confidence: self.confidence,
            provenance: self.provenance,
        }
    }
}

// Preserve canonical order without requiring consumers to hold all owned rows.
pub(crate) struct ResolvedSites {
    pub(crate) count: usize,
    pub(crate) rows: Box<dyn Iterator<Item = RevRelation>>,
}

impl ResolvedSites {
    pub(crate) fn materialize(self, graph: &mut RevisionGraph) {
        let mut timer = crate::IndexTimer::start();
        graph.relations.reserve_exact(self.count);
        graph.relations.extend(self.rows);
        timer.lap("revision.links.project_resolved", graph.relations.len());
    }
}

impl RevisionGraph {
    pub(super) fn build_batched(
        &mut self,
        blobs: BTreeMap<String, String>,
        db: Option<&Connection>,
        repo: &GitRepo,
        projection: Projection,
    ) -> Result<ResolvedSites> {
        let mut timer = crate::IndexTimer::start();
        let mut scratch = Self::open_scratch(true)?;
        let tx = scratch.transaction()?;
        let repository = db.and_then(|_| git::repository_key(repo.root()).ok());
        let mut links = ResolvedLinks::default();
        let mut batches = Vec::new();
        let mut file_ids = BTreeMap::new();
        let mut sources = blobs.into_iter().peekable();
        while sources.peek().is_some() {
            let mut bytes = 0;
            let mut batch = BTreeMap::new();
            for (path, src) in sources.by_ref().take(BATCH_FILES) {
                bytes += src.len();
                batch.insert(path, src);
                if bytes >= BATCH_BYTES {
                    break;
                }
            }
            let units = parse_batch(&batch, db, repository.as_ref(), ExtractMode::Graph, false)?;
            let first_file = file_ids.len() as i64 + 1;
            let first_symbol = self.symbols.len() as i64 + 1;
            let mut sites = Vec::new();
            for (path, unit) in units {
                let digest = revcache::digest(&batch[&path]);
                self.record_symbols(&path, &digest, &unit);
                tx.execute(
                    "INSERT INTO code_file(project,path,digest) VALUES('revision',?,?)",
                    params![path, digest],
                )?;
                let file = tx.last_insert_rowid();
                Self::index_unit(&tx, file, &path, &unit, projection)?;
                let mut emit = |edge| sites.push(Site::pack(edge, &mut links.strings));
                if projection == Projection::DiffCalls {
                    let start = self.symbols.len() - unit.symbols.len();
                    for (symbol, record) in unit.symbols.iter().zip(&self.symbols[start..]) {
                        Self::raw_calls(&record.id, symbol, &mut emit);
                    }
                } else {
                    Self::raw_relations(
                        &path,
                        &unit.symbols,
                        &unit.imports,
                        &mut self.externals,
                        emit,
                    );
                }
                file_ids.insert(path, file);
            }
            batches.push(Batch {
                symbols: (first_symbol, self.symbols.len() as i64),
                files: (first_file, file_ids.len() as i64),
                sites,
            });
        }
        links.check_pool()?;
        self.index_manifests(&tx, &mut file_ids)?;
        drop(file_ids);
        timer.lap("revision.batch.index", self.symbols.len());
        self.link_scratch(&tx, projection)?;
        timer.lap("revision.links.transient_link", self.symbols.len());
        let canonical_ids = self
            .symbols
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i + 1))
            .collect();
        let indexed_symbols = links.read_symbols(&tx, "revision", &canonical_ids)?;
        let mut return_targets = HashMap::new();
        for batch in &mut batches {
            let first_return = links.returns.len();
            if projection == Projection::DiffCalls {
                links.read_calls(&tx, "revision", &indexed_symbols, batch.symbols)?;
            } else {
                links.read_range(
                    &tx,
                    "revision",
                    &indexed_symbols,
                    batch.symbols,
                    batch.files,
                )?;
            }
            batch.sites.retain_mut(|site| {
                let mut edge = site.unpack(&links.strings);
                links.apply_relation(&mut edge);
                if keep_relation(&edge) {
                    *site = Site::pack(edge, &mut links.strings);
                    return true;
                }
                if projection == Projection::Complete && edge.kind == "CALLS" {
                    self.unresolved_calls.push(links.unresolved_call(&edge));
                }
                false
            });
            links.check_pool()?;
            // Generated return-flow edges pass through apply_relation after
            // canonical sorting. Keep only the keys needed for that final pass.
            for edge in &links.returns[first_return..] {
                if let Some(key) = links.strings.relation_key(
                    &edge.from_id,
                    &edge.kind,
                    edge.line,
                    &edge.call_name,
                    &edge.call_receiver,
                ) && let Some(target) = links.relations.remove(&key)
                {
                    return_targets.insert(key, target);
                }
            }
            links.calls.clear();
            links.relations.clear();
            links.imports.clear();
        }
        links.sort_derived(&canonical_ids)?;
        drop(indexed_symbols);
        drop(canonical_ids);
        tx.commit()?;
        drop(scratch);
        links.calls = HashMap::new();
        links.relations = return_targets;
        links.imports = HashMap::new();
        links.append_derived(self);
        let derived = std::mem::take(&mut self.relations);
        links.strings.ids = HashMap::new();
        links.relations = HashMap::new();
        // Materialize public owned relations only after closing the index.
        let count = batches.iter().map(|batch| batch.sites.len()).sum::<usize>();
        timer.lap("revision.batch.resolve", count);
        let count = count + derived.len();
        let strings = links.strings;
        let rows = batches
            .into_iter()
            .flat_map(|batch| batch.sites)
            .map(move |site| site.unpack(&strings))
            .chain(derived);
        Ok(ResolvedSites {
            count,
            rows: Box::new(rows),
        })
    }
}

impl ResolvedLinks {
    fn check_pool(&self) -> Result<()> {
        ensure!(
            u32::try_from(self.strings.values.len()).is_ok(),
            "revision string pool overflow"
        );
        Ok(())
    }
}
