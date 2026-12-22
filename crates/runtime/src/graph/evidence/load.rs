//! Typed projection of live index rows. Foreign row ids are only lookup
//! keys during this transaction. Every public endpoint uses a stable id.
use super::{Entity, Evidence, Graph, Id};
use anyhow::{Result, ensure};
use memora_code::{Provenance, external_descriptor, relation_provenance};
use memora_knowledge::{Fact, KnowledgeStore, Modality, NodeKind, boundaries::table_accesses};
use memora_storage::sensitive;
use rusqlite::Connection;
use std::collections::HashMap;

fn is_table(signature: &str) -> bool {
    let mut tokens = signature.split_whitespace();
    tokens
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("CREATE"))
        && tokens
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("TABLE"))
}

impl Graph {
    pub(super) fn load_index(&mut self, db: &Connection, project: &str) -> Result<()> {
        let mut files = HashMap::new();
        let mut stmt =
            db.prepare("SELECT id,path,digest FROM code_file WHERE project=? ORDER BY path")?;
        let mut rows = stmt.query([project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(1)?;
            if sensitive(&path) {
                self.coverage.skipped_sensitive += 1;
                continue;
            }
            if !super::markdown::is_markdown(&path) {
                let id = self.insert(Entity::new(format!("file:{path}"), "file", &path, &path, 1));
                files.insert(row.get::<_, i64>(0)?, id);
            }
            self.digests.insert(path, row.get(2)?);
        }

        let mut symbols = HashMap::new();
        let mut schemas = HashMap::new();
        let mut accesses = Vec::new();
        let mut stmt = db.prepare(
            "SELECT s.id,s.file,s.stable_id,s.qualified,s.name,s.kind,s.first_line,s.last_line,
                    s.is_test,s.facts,CASE WHEN f.path LIKE '%.sql' THEN s.signature ELSE '' END
             FROM code_symbol s JOIN code_file f ON s.file=f.id
             WHERE f.project=? ORDER BY f.path,s.first_line,s.stable_id,s.last_line",
        )?;
        let mut rows = stmt.query([project])?;
        while let Some(row) = rows.next()? {
            let Some(&file) = files.get(&row.get::<_, i64>(1)?) else {
                continue;
            };
            let path = self.nodes[file].source_file.clone();
            let stable: String = row.get(2)?;
            let qualified: String = row.get(3)?;
            let name: String = row.get(4)?;
            let kind: String = row.get(5)?;
            let line = row.get::<_, u32>(6)? as usize;
            if sensitive(&stable) || sensitive(&qualified) || sensitive(&name) {
                self.coverage.skipped_sensitive += 1;
                continue;
            }
            ensure!(
                !stable.is_empty() && !self.ids.contains_key(&stable),
                "invalid symbol identity in code index"
            );
            let mut node = Entity::new(stable, "code_symbol", &qualified, &path, line);
            node.symbol_kind = Some(kind);
            node.end_line = Some(row.get::<_, u32>(7)? as usize);
            node.is_test = row.get(8)?;
            if name != qualified {
                node.aliases.push(name);
            }
            let symbol = self.insert(node);
            symbols.insert(row.get::<_, i64>(0)?, symbol);
            self.connect(
                file,
                symbol,
                Evidence::new("CONTAINS", &path, line, "definition"),
            );
            if self.nodes[symbol].symbol_kind.as_deref() == Some("type")
                && is_table(row.get_ref(10)?.as_str()?)
            {
                schemas
                    .entry(row.get_ref(4)?.as_str()?.to_ascii_lowercase())
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(symbol));
            }
            if row.get_ref(9)?.as_str()? != "[]" {
                for fact in serde_json::from_str::<Vec<Fact>>(row.get_ref(9)?.as_str()?)? {
                    let Some((_, tables)) = table_accesses(&fact) else {
                        continue;
                    };
                    for (name, write) in tables {
                        if sensitive(&name) {
                            continue;
                        }
                        let mut evidence = Evidence::new(
                            if write { "WRITES" } else { "READS" },
                            &path,
                            fact.line,
                            "static_sql",
                        );
                        evidence.column = (fact.col > 0).then_some(fact.col);
                        evidence.conditional = fact.nested || !fact.conditions.is_empty();
                        accesses.push((symbol, name, evidence));
                    }
                }
            }
        }
        // Retain an abstract resource when no unique DDL is available.
        // Only a reviewed runtime trace could establish which physical DB
        // was used. A lexical match to one schema is strictly inferred.
        for (symbol, name, mut evidence) in accesses {
            let key = format!("table:{name}");
            let target = if let Some(&Some(ddl)) = schemas.get(&name) {
                self.ids.insert(key.clone(), ddl);
                if !self.nodes[ddl].aliases.contains(&key) {
                    self.nodes[ddl].aliases.push(key);
                }
                evidence.resolution = "static_sql_schema".into();
                evidence = evidence.scored(Provenance::Inferred, 0.95);
                ddl
            } else {
                self.insert(Entity::new(
                    key,
                    "table",
                    &name,
                    &evidence.source_file,
                    evidence.line,
                ))
            };
            self.connect(symbol, target, evidence);
        }
        self.add_type_members();
        self.load_relations(db, project, &symbols)?;
        let mut stmt = db.prepare(
            "SELECT i.file,i.target,i.module,i.line FROM code_import i JOIN code_file f ON f.id=i.file
             WHERE f.project=? ORDER BY f.path,i.line,i.module"
        )?;
        let mut rows = stmt.query([project])?;
        while let Some(row) = rows.next()? {
            let Some(&src) = files.get(&row.get::<_, i64>(0)?) else {
                continue;
            };
            let module: String = row.get(2)?;
            let line = row.get::<_, u32>(3)? as usize;
            let path = self.nodes[src].source_file.clone();
            let target = match row.get::<_, Option<i64>>(1)? {
                Some(file) => match files.get(&file) {
                    Some(&id) => id,
                    None => continue,
                },
                None if !module.is_empty() && !sensitive(&module) => self.insert(Entity::new(
                    format!("external:import:{module}"),
                    "import",
                    &module,
                    &path,
                    line,
                )),
                None => continue,
            };
            self.connect(src, target, Evidence::new("IMPORTS", &path, line, "import"));
        }
        Ok(())
    }

    // A lexical owner is evidence of membership, not of a call. Only bind
    // a unique type in the same file. Qualified names can repeat across files.
    fn add_type_members(&mut self) {
        let mut owners = HashMap::new();
        for (id, node) in self.nodes.iter().enumerate() {
            if matches!(
                node.symbol_kind.as_deref(),
                Some("type" | "class" | "struct" | "enum" | "interface" | "trait")
            ) {
                owners
                    .entry((&node.source_file, node.label.as_str()))
                    .and_modify(|hit| *hit = None)
                    .or_insert(Some(id));
            }
        }
        for (dst, node) in self.nodes.iter().enumerate() {
            if node.kind == "code_symbol"
                && let Some((owner, _)) = node.label.rsplit_once("::")
                && let Some(&Some(src)) = owners.get(&(&node.source_file, owner))
            {
                self.edges.push(super::Edge {
                    src,
                    dst,
                    evidence: Evidence::new(
                        "CONTAINS",
                        &node.source_file,
                        node.line,
                        "qualified_member",
                    ),
                });
            }
        }
    }

    fn load_relations(
        &mut self,
        db: &Connection,
        project: &str,
        symbols: &HashMap<i64, Id>,
    ) -> Result<()> {
        let mut stmt = db.prepare(
            "SELECT c.caller AS src,c.target,'CALLS' AS kind,c.line,c.col,c.resolution,c.confidence,c.name
             FROM code_call c JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
             WHERE f.project=?1
             UNION ALL
             SELECT r.src,r.target,r.kind,r.line,NULL,r.resolution,r.confidence,r.name
             FROM code_rel r JOIN code_symbol s ON s.id=r.src JOIN code_file f ON f.id=s.file
             WHERE f.project=?1 AND (r.target IS NOT NULL OR r.resolution='pattern')"
        )?;
        // Defer external nodes to give them a stable identity and first site
        // even when an incremental refresh changes SQLite row order.
        let mut external = Vec::new();
        let mut rows = stmt.query([project])?;
        while let Some(row) = rows.next()? {
            let Some(&src) = symbols.get(&row.get::<_, i64>(0)?) else {
                continue;
            };
            let kind = row.get_ref(2)?.as_str()?;
            let line = row.get::<_, u32>(3)? as usize;
            let path = &self.nodes[src].source_file;
            let resolution = row.get_ref(5)?.as_str_or_null()?.unwrap_or_default();
            let score: Option<f64> = row.get(6)?;
            let mut evidence = Evidence::new(kind, path, line, resolution).scored(
                relation_provenance(Some(resolution), score),
                score.unwrap_or(0.0),
            );
            evidence.column = row.get::<_, Option<u32>>(4)?.map(|n| n as usize);
            let dst = match row.get::<_, Option<i64>>(1)? {
                Some(id) => match symbols.get(&id) {
                    Some(&i) => i,
                    None => continue, // never relabel an invisible endpoint as external
                },
                None if kind == "CALLS" => {
                    self.coverage.unresolved_calls += 1;
                    continue;
                }
                None => {
                    let Some((key, ty, label)) =
                        external_descriptor(kind, row.get_ref(7)?.as_str()?)
                    else {
                        continue;
                    };
                    if sensitive(&label) {
                        continue;
                    }
                    external.push((key, ty, label, src, evidence));
                    continue;
                }
            };
            self.connect(src, dst, evidence);
        }
        external.sort_by(|a, b| {
            (&a.0, &a.4.source_file, a.4.line).cmp(&(&b.0, &b.4.source_file, b.4.line))
        });
        for (key, ty, label, src, evidence) in external {
            let dst = self.insert(Entity::new(
                key,
                &ty,
                &label,
                &evidence.source_file,
                evidence.line,
            ));
            self.connect(src, dst, evidence);
        }
        Ok(())
    }

    /// Join approved, current Domain IR evidence only. Never let a candidate,
    /// missing definition, ignored document or retired assertion act as a bridge.
    pub(super) fn add_knowledge(&mut self, store: &KnowledgeStore<'_>, now: i64) -> Result<()> {
        let mut remap = HashMap::new();
        for node in store.nodes(false, now)? {
            let path = node.path.as_deref().unwrap_or_default();
            let source = &node.provenance.source;
            let line = source
                .rsplit_once(':')
                .and_then(|(_, n)| n.parse::<usize>().ok())
                .unwrap_or(1);
            let id = if node.kind == NodeKind::CodeSymbol {
                let Some(&id) = node.symbol_id.as_ref().and_then(|s| self.ids.get(s)) else {
                    continue;
                };
                if self.digests.get(path) != Some(&node.source_digest) {
                    continue;
                }
                id
            } else if let Some(manifest) = source.strip_prefix("crate:") {
                let Some(digest) = self.digests.get(manifest) else {
                    continue;
                };
                if digest.split_once(':').map(|p| p.1) != Some(node.source_digest.as_str()) {
                    continue;
                }
                let id = self.insert(Entity::new(
                    node.id.clone(),
                    "component",
                    &node.name,
                    manifest,
                    1,
                ));
                if let Some(&file) = self.ids.get(&format!("file:{manifest}")) {
                    self.connect(
                        file,
                        id,
                        Evidence::new("DECLARES", manifest, 1, "package_manifest"),
                    );
                }
                id
            } else if source.starts_with("doc:") {
                let Some(doc) = self.documents.get(path) else {
                    continue;
                };
                if self.digests[path].split_once(':').map(|p| p.1)
                    != Some(node.source_digest.as_str())
                {
                    continue;
                }
                let section = doc.owner(line);
                let Some(&owner) = self.ids.get(&doc.key(path, section)) else {
                    continue;
                };
                if self.nodes[owner].label == node.name {
                    owner
                } else {
                    let id = self.insert(Entity::new(
                        node.id.clone(),
                        node.kind.as_str(),
                        &node.name,
                        path,
                        line,
                    ));
                    self.connect(
                        owner,
                        id,
                        Evidence::new("DECLARES", path, line, "domain_ir"),
                    );
                    id
                }
            } else if (node.is_code_claim()
                && (node.path.is_none() || self.digests.contains_key(path)))
                || node.memory_id.is_some()
            {
                self.insert(Entity::new(
                    node.id.clone(),
                    node.kind.as_str(),
                    &node.name,
                    path,
                    line,
                ))
            } else {
                continue;
            };
            if self.nodes[id].id != node.id {
                self.ids.insert(node.id.clone(), id);
                self.nodes[id].aliases.push(node.id.clone());
            }
            remap.insert(node.id, id);
        }
        for rel in store.relations(false, now)? {
            let (Some(&from), Some(&to)) = (remap.get(&rel.from_id), remap.get(&rel.to_id)) else {
                continue;
            };
            if from == to {
                continue;
            }
            let p = &rel.provenance;
            let node = if p.source.starts_with("code:") || p.source.starts_with("test:") {
                &self.nodes[to]
            } else {
                &self.nodes[from]
            };
            let source = match p.modality {
                Modality::Observed | Modality::Declared | Modality::Approved => {
                    Provenance::Extracted
                }
                _ => Provenance::Inferred,
            };
            let mut evidence =
                Evidence::new(rel.kind.as_str(), &node.source_file, node.line, "domain_ir")
                    .scored(source, p.confidence);
            evidence.review_id = Some(rel.id);
            evidence.review_state = Some(p.review_state);
            self.connect(from, to, evidence);
        }
        Ok(())
    }
}
