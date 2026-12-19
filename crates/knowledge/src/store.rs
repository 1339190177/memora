use crate::domain::*;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};

pub struct KnowledgeStore<'a> {
    db: &'a Connection,
    project: &'a str,
}

impl<'a> KnowledgeStore<'a> {
    pub fn new(db: &'a Connection, project: &'a str) -> Result<Self> {
        ensure_schema(db)?;
        Ok(Self { db, project })
    }

    pub fn connection(&self) -> &'a Connection {
        self.db
    }

    pub fn project(&self) -> &'a str {
        self.project
    }

    pub fn revision(&self) -> Result<i64> {
        Ok(self
            .db
            .query_row(
                "SELECT revision FROM knowledge_revision WHERE project=?",
                [self.project],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn upsert_node(&self, node: &Node, now: i64) -> Result<()> {
        node.provenance.validate()?;
        ensure!(!node.name.trim().is_empty(), "empty node name");
        let aliases = serde_json::to_string(&node.aliases)?;
        let existing: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT digest, review_state FROM knowledge_node WHERE id=?",
                [&node.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let review = match existing {
            Some((digest, state)) if digest == node.digest => ReviewState::parse(&state)?,
            Some((_, state)) => {
                let previous = ReviewState::parse(&state)?;
                if node.provenance.modality == Modality::Observed
                    && node.provenance.origin == Origin::StaticAnalysis
                {
                    ReviewState::Approved
                } else if previous == ReviewState::Approved {
                    ReviewState::Pending
                } else {
                    previous
                }
            }
            None => node.provenance.review_state,
        };
        self.db.execute(
            "INSERT INTO knowledge_node(
                id,project,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
                review_state,origin,digest,source_digest,memory_id,symbol_id,path,updated_at)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, summary=excluded.summary, aliases=excluded.aliases,
                source=excluded.source, evidence=excluded.evidence, scope=excluded.scope,
                modality=excluded.modality, confidence=excluded.confidence,
                review_state=excluded.review_state, origin=excluded.origin, digest=excluded.digest,
                source_digest=excluded.source_digest, memory_id=excluded.memory_id,
                symbol_id=excluded.symbol_id, path=excluded.path, updated_at=excluded.updated_at",
            params![
                node.id,
                self.project,
                node.kind.as_str(),
                node.name,
                node.summary,
                aliases,
                node.provenance.source,
                node.provenance.evidence,
                node.provenance.scope,
                node.provenance.modality.as_str(),
                node.provenance.confidence,
                review.as_str(),
                node.provenance.origin.as_str(),
                node.digest,
                node.source_digest,
                node.memory_id,
                node.symbol_id,
                node.path,
                now
            ],
        )?;
        self.reindex_node(&node.id, &node.name, &node.summary, &node.aliases)?;
        Ok(())
    }

    pub fn upsert_relation(&self, relation: &Relation, now: i64) -> Result<()> {
        relation.provenance.validate()?;
        ensure!(
            self.node(&relation.from_id)?.is_some() && self.node(&relation.to_id)?.is_some(),
            "relation endpoints must exist"
        );
        let existing: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT digest, review_state FROM knowledge_relation WHERE id=?",
                [&relation.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let review = match existing {
            Some((digest, state)) if digest == relation.digest => ReviewState::parse(&state)?,
            Some((_, state)) => {
                let previous = ReviewState::parse(&state)?;
                if relation.provenance.modality == Modality::Observed {
                    ReviewState::Approved
                } else if previous == ReviewState::Approved {
                    ReviewState::Pending
                } else {
                    previous
                }
            }
            None => relation.provenance.review_state,
        };
        self.db.execute(
            "INSERT INTO knowledge_relation(
                id,project,kind,from_id,to_id,source,evidence,scope,modality,confidence,
                review_state,origin,digest,source_digest,updated_at)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET
                source=excluded.source, evidence=excluded.evidence, scope=excluded.scope,
                modality=excluded.modality, confidence=excluded.confidence,
                review_state=excluded.review_state, origin=excluded.origin, digest=excluded.digest,
                source_digest=excluded.source_digest, updated_at=excluded.updated_at",
            params![
                relation.id,
                self.project,
                relation.kind.as_str(),
                relation.from_id,
                relation.to_id,
                relation.provenance.source,
                relation.provenance.evidence,
                relation.provenance.scope,
                relation.provenance.modality.as_str(),
                relation.provenance.confidence,
                review.as_str(),
                relation.provenance.origin.as_str(),
                relation.digest,
                relation.source_digest,
                now
            ],
        )?;
        Ok(())
    }

    pub fn node(&self, id: &str) -> Result<Option<Node>> {
        self.db
            .query_row(
                "SELECT id,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
                        review_state,origin,digest,source_digest,memory_id,symbol_id,path,updated_at
                 FROM knowledge_node WHERE project=? AND id=?",
                params![self.project, id],
                read_node,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn node_at(&self, id: &str, now: i64) -> Result<Option<Node>> {
        let node = self
            .db
            .query_row(
                "SELECT id,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
                        review_state,origin,digest,source_digest,memory_id,symbol_id,path,updated_at
                 FROM knowledge_node WHERE project=? AND id=?",
                params![self.project, id],
                read_node,
            )
            .optional()?;
        match node {
            Some(node) => Ok(Some(self.revalidate_node(node, now)?)),
            None => Ok(None),
        }
    }

    pub fn relation(&self, id: &str) -> Result<Option<Relation>> {
        self.db
            .query_row(
                "SELECT id,kind,from_id,to_id,source,evidence,scope,modality,confidence,
                        review_state,origin,digest,source_digest,updated_at
                 FROM knowledge_relation WHERE project=? AND id=?",
                params![self.project, id],
                read_relation,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn nodes(&self, include_ineligible: bool, now: i64) -> Result<Vec<Node>> {
        let sql = if include_ineligible {
            "SELECT id,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
                    review_state,origin,digest,source_digest,memory_id,symbol_id,path,updated_at
             FROM knowledge_node WHERE project=? ORDER BY kind, name"
        } else {
            "SELECT id,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
                    review_state,origin,digest,source_digest,memory_id,symbol_id,path,updated_at
             FROM knowledge_node WHERE project=? AND review_state='approved' ORDER BY kind, name"
        };
        let mut stmt = self.db.prepare(sql)?;
        let rows = stmt.query_map([self.project], read_node)?;
        let mut nodes = Vec::new();
        for node in rows {
            let node = self.revalidate_node(node?, now)?;
            if include_ineligible || node.provenance.review_state.eligible() {
                nodes.push(node);
            }
        }
        Ok(nodes)
    }

    pub fn relations(&self, include_ineligible: bool, now: i64) -> Result<Vec<Relation>> {
        let sql = if include_ineligible {
            "SELECT id,kind,from_id,to_id,source,evidence,scope,modality,confidence,
                    review_state,origin,digest,source_digest,updated_at
             FROM knowledge_relation WHERE project=? ORDER BY kind, id"
        } else {
            "SELECT id,kind,from_id,to_id,source,evidence,scope,modality,confidence,
                    review_state,origin,digest,source_digest,updated_at
             FROM knowledge_relation WHERE project=? AND review_state='approved' ORDER BY kind, id"
        };
        let mut stmt = self.db.prepare(sql)?;
        let rows = stmt.query_map([self.project], read_relation)?;
        let mut relations = Vec::new();
        for relation in rows {
            let relation = relation?;
            if include_ineligible || self.relation_live(&relation, now)? {
                relations.push(relation);
            }
        }
        Ok(relations)
    }

    pub fn search(
        &self,
        query: &str,
        include_ineligible: bool,
        limit: usize,
        now: i64,
    ) -> Result<Vec<Node>> {
        ensure!(
            !query.trim().is_empty() && (1..=50).contains(&limit),
            "invalid knowledge query"
        );
        let match_query = fts_query(query)?;
        let sql = if include_ineligible {
            "SELECT n.id,n.kind,n.name,n.summary,n.aliases,n.source,n.evidence,n.scope,n.modality,
                    n.confidence,n.review_state,n.origin,n.digest,n.source_digest,n.memory_id,n.symbol_id,
                    n.path,n.updated_at
             FROM knowledge_terms t JOIN knowledge_node n ON n.id=t.id
             WHERE n.project=? AND knowledge_terms MATCH ?
             ORDER BY rank LIMIT ?"
        } else {
            "SELECT n.id,n.kind,n.name,n.summary,n.aliases,n.source,n.evidence,n.scope,n.modality,
                    n.confidence,n.review_state,n.origin,n.digest,n.source_digest,n.memory_id,n.symbol_id,
                    n.path,n.updated_at
             FROM knowledge_terms t JOIN knowledge_node n ON n.id=t.id
             WHERE n.project=? AND n.review_state='approved' AND knowledge_terms MATCH ?
             ORDER BY rank LIMIT ?"
        };
        let mut stmt = self.db.prepare(sql)?;
        let rows = stmt.query_map(params![self.project, match_query, limit as i64], read_node)?;
        let mut hits = Vec::new();
        for node in rows {
            let node = self.revalidate_node(node?, now)?;
            if include_ineligible || node.provenance.review_state.eligible() {
                hits.push(node);
            }
        }
        if hits.is_empty() {
            hits = self.fallback_search(query, include_ineligible, limit, now)?;
        }
        Ok(hits)
    }

    pub fn by_symbol(&self, symbol_id: &str) -> Result<Option<Node>> {
        self.db
            .query_row(
                "SELECT id,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
                        review_state,origin,digest,source_digest,memory_id,symbol_id,path,updated_at
                 FROM knowledge_node WHERE project=? AND symbol_id=?",
                params![self.project, symbol_id],
                read_node,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn by_path_and_name(&self, path: &str, name: &str) -> Result<Vec<Node>> {
        let mut stmt = self.db.prepare(
            "SELECT id,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
                    review_state,origin,digest,source_digest,memory_id,symbol_id,path,updated_at
             FROM knowledge_node
             WHERE project=? AND path=? AND (name=? OR aliases LIKE ?)
             ORDER BY kind, name",
        )?;
        let like = format!("%\"{name}\"%");
        let rows = stmt.query_map(params![self.project, path, name, like], read_node)?;
        let mut nodes = Vec::new();
        for node in rows {
            nodes.push(node?);
        }
        Ok(nodes)
    }

    pub fn by_path_and_name_at(&self, path: &str, name: &str, now: i64) -> Result<Vec<Node>> {
        let mut nodes = Vec::new();
        for node in self.by_path_and_name(path, name)? {
            nodes.push(self.revalidate_node(node, now)?);
        }
        Ok(nodes)
    }

    pub fn review(
        &self,
        target_id: &str,
        action: ReviewAction,
        actor: &str,
        now: i64,
    ) -> Result<ReviewState> {
        ensure!(!actor.trim().is_empty(), "missing actor");
        if let Some(node) = self.node(target_id)? {
            let next = action.apply(node.provenance.review_state)?;
            self.db.execute(
                "UPDATE knowledge_node SET review_state=?, updated_at=? WHERE project=? AND id=?",
                params![next.as_str(), now, self.project, target_id],
            )?;
            self.db.execute(
                "INSERT INTO knowledge_review(project,target_kind,target_id,action,actor,at)
                 VALUES(?,?,?,?,?,?)",
                params![self.project, "node", target_id, action.as_str(), actor, now],
            )?;
            return Ok(next);
        }
        if let Some(relation) = self.relation(target_id)? {
            let next = action.apply(relation.provenance.review_state)?;
            self.db.execute(
                "UPDATE knowledge_relation SET review_state=?, updated_at=? WHERE project=? AND id=?",
                params![next.as_str(), now, self.project, target_id],
            )?;
            self.db.execute(
                "INSERT INTO knowledge_review(project,target_kind,target_id,action,actor,at)
                 VALUES(?,?,?,?,?,?)",
                params![
                    self.project,
                    "relation",
                    target_id,
                    action.as_str(),
                    actor,
                    now
                ],
            )?;
            return Ok(next);
        }
        anyhow::bail!("unknown knowledge target")
    }

    pub fn inspect(&self, id: &str, now: i64) -> Result<Inspection> {
        if let Some(node) = self.node_at(id, now)? {
            return Ok(Inspection {
                outgoing: self.adjacent(&node.id, true, true, now)?,
                incoming: self.adjacent(&node.id, false, true, now)?,
                reviews: self.reviews(id)?,
                node: Some(node),
                relation: None,
                from: None,
                to: None,
            });
        }
        if let Some(relation) = self.relation(id)? {
            return Ok(Inspection {
                from: self.node_at(&relation.from_id, now)?,
                to: self.node_at(&relation.to_id, now)?,
                reviews: self.reviews(id)?,
                node: None,
                relation: Some(relation),
                outgoing: Vec::new(),
                incoming: Vec::new(),
            });
        }
        anyhow::bail!("unknown knowledge target")
    }

    pub fn adjacent(
        &self,
        id: &str,
        outgoing: bool,
        include_ineligible: bool,
        now: i64,
    ) -> Result<Vec<Relation>> {
        let column = if outgoing { "from_id" } else { "to_id" };
        let sql = if include_ineligible {
            format!(
                "SELECT id,kind,from_id,to_id,source,evidence,scope,modality,confidence,
                        review_state,origin,digest,source_digest,updated_at
                 FROM knowledge_relation WHERE project=? AND {column}=?"
            )
        } else {
            format!(
                "SELECT id,kind,from_id,to_id,source,evidence,scope,modality,confidence,
                        review_state,origin,digest,source_digest,updated_at
                 FROM knowledge_relation WHERE project=? AND {column}=? AND review_state='approved'"
            )
        };
        let mut stmt = self.db.prepare(&sql)?;
        let rows = stmt.query_map(params![self.project, id], read_relation)?;
        let mut relations = Vec::new();
        for relation in rows {
            let relation = relation?;
            if include_ineligible || self.relation_live(&relation, now)? {
                relations.push(relation);
            }
        }
        Ok(relations)
    }

    pub fn mark_missing(&self, live_ids: &[String], now: i64) -> Result<usize> {
        let mut stmt = self
            .db
            .prepare("SELECT id FROM knowledge_node WHERE project=? AND review_state!='revoked'")?;
        let ids = stmt
            .query_map([self.project], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut revoked = 0;
        for id in ids {
            if !live_ids.iter().any(|live| live == &id) {
                self.db.execute(
                    "UPDATE knowledge_node SET review_state='revoked', updated_at=? WHERE id=?",
                    params![now, id],
                )?;
                revoked += 1;
            }
        }
        self.db.execute(
            "UPDATE knowledge_relation SET review_state='revoked', updated_at=?
             WHERE project=? AND review_state!='revoked' AND (
                from_id IN (SELECT id FROM knowledge_node WHERE project=? AND review_state='revoked')
                OR to_id IN (SELECT id FROM knowledge_node WHERE project=? AND review_state='revoked')
             )",
            params![now, self.project, self.project, self.project],
        )?;
        Ok(revoked)
    }

    pub fn publish_revision(&self, now: i64, source_digest: &str) -> Result<i64> {
        let next = self.revision()? + 1;
        self.db.execute(
            "INSERT INTO knowledge_revision(project,revision,built_at,source_digest)
             VALUES(?,?,?,?)
             ON CONFLICT(project) DO UPDATE SET
                revision=excluded.revision, built_at=excluded.built_at,
                source_digest=excluded.source_digest",
            params![self.project, next, now, source_digest],
        )?;
        Ok(next)
    }

    fn fallback_search(
        &self,
        query: &str,
        include_ineligible: bool,
        limit: usize,
        now: i64,
    ) -> Result<Vec<Node>> {
        let needle = query.to_lowercase();
        Ok(self
            .nodes(include_ineligible, now)?
            .into_iter()
            .filter(|node| {
                node.name.to_lowercase().contains(&needle)
                    || node.summary.to_lowercase().contains(&needle)
                    || node
                        .aliases
                        .iter()
                        .any(|alias| alias.to_lowercase().contains(&needle))
            })
            .take(limit)
            .collect())
    }

    fn reindex_node(&self, id: &str, name: &str, summary: &str, aliases: &[String]) -> Result<()> {
        self.db
            .execute("DELETE FROM knowledge_terms WHERE id=?", [id])?;
        let body = format!("{name} {summary} {}", aliases.join(" "));
        self.db.execute(
            "INSERT INTO knowledge_terms(id, body) VALUES(?,?)",
            params![id, tokenize(&body)],
        )?;
        Ok(())
    }

    fn revalidate_node(&self, mut node: Node, now: i64) -> Result<Node> {
        let Some(memory_id) = node.memory_id else {
            return Ok(node);
        };
        if self.memory_currently_valid(memory_id, now)? {
            return Ok(node);
        }
        node.provenance.review_state = ReviewState::Pending;
        node.provenance.modality = Modality::Unknown;
        node.provenance.confidence = node.provenance.confidence.min(0.2);
        Ok(node)
    }

    fn relation_live(&self, relation: &Relation, now: i64) -> Result<bool> {
        if !relation.provenance.review_state.eligible() {
            return Ok(false);
        }
        let from = self.node_at(&relation.from_id, now)?;
        let to = self.node_at(&relation.to_id, now)?;
        Ok(from.is_some_and(|n| n.provenance.review_state.eligible())
            && to.is_some_and(|n| n.provenance.review_state.eligible()))
    }

    fn memory_currently_valid(&self, memory_id: i64, now: i64) -> Result<bool> {
        let has_supported: bool = self
            .db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='view' AND name='supported_memory'",
                [],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if has_supported {
            let row = self.db.query_row(
                "SELECT state, valid_until, sources, missing_support
                 FROM supported_memory WHERE project=? AND id=?",
                params![self.project, memory_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            );
            return Ok(match row {
                Ok((state, valid_until, sources, missing)) => {
                    state == "active"
                        && valid_until.is_none_or(|until| until > now)
                        && sources > 0
                        && missing == 0
                }
                Err(rusqlite::Error::QueryReturnedNoRows) => false,
                Err(err) => return Err(err.into()),
            });
        }
        let row = self.db.query_row(
            "SELECT state, valid_until FROM memory WHERE project=? AND id=?",
            params![self.project, memory_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
        );
        Ok(match row {
            Ok((state, valid_until)) => {
                state == "active" && valid_until.is_none_or(|until| until > now)
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => false,
            Err(err) => return Err(err.into()),
        })
    }

    fn reviews(&self, id: &str) -> Result<Vec<ReviewEvent>> {
        let mut stmt = self.db.prepare(
            "SELECT at, actor, action FROM knowledge_review
             WHERE project=? AND target_id=? ORDER BY id",
        )?;
        let rows = stmt.query_map(params![self.project, id], |r| {
            Ok(ReviewEvent {
                at: r.get(0)?,
                actor: r.get(1)?,
                action: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

pub fn ensure_schema(db: &Connection) -> Result<()> {
    memora_storage::apply_sql(db, include_str!("schema.sql"))?;
    Ok(())
}

fn read_node(r: &Row) -> rusqlite::Result<Node> {
    let aliases: String = r.get(4)?;
    Ok(Node {
        id: r.get(0)?,
        kind: NodeKind::parse(&r.get::<_, String>(1)?).map_err(to_sql)?,
        name: r.get(2)?,
        summary: r.get(3)?,
        aliases: serde_json::from_str(&aliases).unwrap_or_default(),
        provenance: Provenance {
            source: r.get(5)?,
            evidence: r.get(6)?,
            scope: r.get(7)?,
            modality: Modality::parse(&r.get::<_, String>(8)?).map_err(to_sql)?,
            confidence: r.get(9)?,
            review_state: ReviewState::parse(&r.get::<_, String>(10)?).map_err(to_sql)?,
            origin: Origin::parse(&r.get::<_, String>(11)?).map_err(to_sql)?,
        },
        digest: r.get(12)?,
        source_digest: r.get(13)?,
        memory_id: r.get(14)?,
        symbol_id: r.get(15)?,
        path: r.get(16)?,
        updated_at: r.get(17)?,
    })
}

fn read_relation(r: &Row) -> rusqlite::Result<Relation> {
    Ok(Relation {
        id: r.get(0)?,
        kind: RelationKind::parse(&r.get::<_, String>(1)?).map_err(to_sql)?,
        from_id: r.get(2)?,
        to_id: r.get(3)?,
        provenance: Provenance {
            source: r.get(4)?,
            evidence: r.get(5)?,
            scope: r.get(6)?,
            modality: Modality::parse(&r.get::<_, String>(7)?).map_err(to_sql)?,
            confidence: r.get(8)?,
            review_state: ReviewState::parse(&r.get::<_, String>(9)?).map_err(to_sql)?,
            origin: Origin::parse(&r.get::<_, String>(10)?).map_err(to_sql)?,
        },
        digest: r.get(11)?,
        source_digest: r.get(12)?,
        updated_at: r.get(13)?,
    })
}

fn to_sql(err: anyhow::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(err.into())
}

fn tokenize(s: &str) -> String {
    let mut t = String::new();
    for c in s.chars() {
        if ('\u{3400}'..='\u{9fff}').contains(&c) {
            t.extend([' ', c, ' ']);
        } else if c.is_alphanumeric() {
            t.push(c);
        } else {
            t.push(' ');
        }
    }
    t
}

fn fts_query(s: &str) -> Result<String> {
    let parts: Vec<_> = s
        .split_whitespace()
        .map(tokenize)
        .filter(|part| !part.trim().is_empty())
        .take(32)
        .flat_map(|part| {
            part.split_whitespace()
                .filter(|token| token.len() > 1)
                .map(|token| format!("\"{token}\""))
                .collect::<Vec<_>>()
        })
        .take(32)
        .collect();
    if parts.is_empty() {
        let compact = tokenize(s);
        ensure!(!compact.trim().is_empty(), "no searchable words");
        return Ok(format!("\"{}\"", compact.trim()));
    }
    Ok(parts.join(" OR "))
}
