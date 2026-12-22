//! Indexed lookups over the symbols and edges of a committed Git tree.
use crate::{
    RevRelation, RevisionGraph,
    provenance::Provenance,
    query::{SymbolCard, revision_card, revision_lookup},
    revision::UnresolvedCall,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use std::collections::HashMap;

const MAX_ENTRIES: usize = 16;
// Budget both row contents and index keys. SQLite may retain freed pages for reuse.
const MAX_ESTIMATED_BYTES: usize = 384 * 1024 * 1024;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS code_revision_nav (
    id INTEGER PRIMARY KEY,
    key BLOB NOT NULL UNIQUE,
    estimated_bytes INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS code_revision_nav_symbol (
    entry INTEGER NOT NULL,
    ord INTEGER NOT NULL,
    id TEXT NOT NULL,
    path TEXT NOT NULL,
    name TEXT NOT NULL,
    qualified TEXT NOT NULL,
    kind TEXT NOT NULL,
    start INTEGER NOT NULL,
    end INTEGER NOT NULL,
    signature TEXT NOT NULL,
    is_test INTEGER NOT NULL,
    PRIMARY KEY (entry, ord)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS code_revision_nav_symbol_name
    ON code_revision_nav_symbol(entry, name);
CREATE INDEX IF NOT EXISTS code_revision_nav_symbol_qualified
    ON code_revision_nav_symbol(entry, qualified);
CREATE INDEX IF NOT EXISTS code_revision_nav_symbol_id
    ON code_revision_nav_symbol(entry, id);
CREATE TABLE IF NOT EXISTS code_revision_nav_node (
    entry INTEGER NOT NULL,
    node INTEGER NOT NULL,
    id TEXT NOT NULL,
    PRIMARY KEY (entry, node),
    UNIQUE (entry, id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS code_revision_nav_edge (
    entry INTEGER NOT NULL,
    ord INTEGER NOT NULL,
    from_node INTEGER NOT NULL,
    to_node INTEGER NOT NULL,
    kind TEXT NOT NULL,
    line INTEGER NOT NULL,
    resolution TEXT NOT NULL,
    confidence REAL NOT NULL,
    provenance TEXT NOT NULL,
    PRIMARY KEY (entry, ord)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS code_revision_nav_edge_out
    ON code_revision_nav_edge(entry, from_node, ord);
CREATE INDEX IF NOT EXISTS code_revision_nav_edge_in
    ON code_revision_nav_edge(entry, to_node, ord);
CREATE INDEX IF NOT EXISTS code_revision_nav_symbol_path
    ON code_revision_nav_symbol(entry, path, start);
CREATE TABLE IF NOT EXISTS code_revision_nav_inventory (
    entry INTEGER NOT NULL PRIMARY KEY, unreadable INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS code_revision_nav_file (
    entry INTEGER NOT NULL, path TEXT NOT NULL,
    PRIMARY KEY(entry, path)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS code_revision_nav_relation_site (
    entry INTEGER NOT NULL, ord INTEGER NOT NULL, name TEXT NOT NULL,
    receiver TEXT NOT NULL,
    PRIMARY KEY(entry, ord)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS code_revision_nav_unresolved_call (
    entry INTEGER NOT NULL, ord INTEGER NOT NULL, source INTEGER NOT NULL,
    line INTEGER NOT NULL, name TEXT NOT NULL, receiver TEXT NOT NULL, resolution TEXT NOT NULL,
    PRIMARY KEY(entry, ord)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS code_revision_nav_unresolved_call_name
    ON code_revision_nav_unresolved_call(entry, name, ord);";

pub(crate) enum Navigation<'a> {
    Graph(&'a RevisionGraph),
    Indexed { db: &'a Connection, entry: i64 },
}

impl Navigation<'_> {
    pub(crate) fn contains_file(&self, path: &str) -> Result<bool> {
        match self {
            Self::Graph(graph) => Ok(graph.files.contains_key(path)),
            Self::Indexed { db, entry } => Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM code_revision_nav_file WHERE entry=? AND path=?)",
                params![entry, path],
                |row| row.get(0),
            )?),
        }
    }

    pub(crate) fn unreadable_count(&self) -> Result<usize> {
        match self {
            Self::Graph(graph) => Ok(graph.unreadable_sources.len()),
            Self::Indexed { db, entry } => Ok(db.query_row(
                "SELECT unreadable FROM code_revision_nav_inventory WHERE entry=?",
                [entry],
                |row| position(row, 0),
            )?),
        }
    }

    pub(crate) fn outline(&self, path: &str) -> Result<Vec<SymbolCard>> {
        match self {
            Self::Graph(graph) => {
                let mut symbols = graph
                    .symbols
                    .iter()
                    .filter(|symbol| symbol.path == path)
                    .map(revision_card)
                    .collect::<Vec<_>>();
                symbols.sort_by(|a, b| (a.start, a.end, &a.id).cmp(&(b.start, b.end, &b.id)));
                Ok(symbols)
            }
            Self::Indexed { db, entry } => {
                let mut stmt = db.prepare_cached(
                    "SELECT id,path,name,qualified,kind,start,end,signature,is_test
                     FROM code_revision_nav_symbol WHERE entry=? AND path=? ORDER BY start,end,id",
                )?;
                Ok(stmt
                    .query_map(params![entry, path], card)?
                    .collect::<rusqlite::Result<_>>()?)
            }
        }
    }

    pub(crate) fn unresolved_calls(&self, name: &str) -> Result<Vec<RevRelation>> {
        match self {
            Self::Graph(graph) => Ok(graph
                .unresolved_calls
                .iter()
                .filter(|call| call.name.as_ref() == name)
                .map(UnresolvedCall::relation)
                .collect()),
            Self::Indexed { db, entry } => {
                let mut stmt = db.prepare_cached(
                    "SELECT node.id,call.line,call.name,call.receiver,call.resolution
                     FROM code_revision_nav_unresolved_call AS call
                     JOIN code_revision_nav_node AS node ON node.entry=call.entry AND node.node=call.source
                     WHERE call.entry=? AND call.name=? ORDER BY call.ord",
                )?;
                Ok(stmt
                    .query_map(params![entry, name], |row| {
                        Ok(UnresolvedCall {
                            from_id: row.get::<_, String>(0)?.into(),
                            line: position(row, 1)?,
                            name: row.get::<_, String>(2)?.into(),
                            receiver: row.get::<_, String>(3)?.into(),
                            resolution: row.get::<_, String>(4)?.into(),
                        }
                        .relation())
                    })?
                    .collect::<rusqlite::Result<_>>()?)
            }
        }
    }

    pub(crate) fn lookup(&self, name: &str, file: Option<&str>) -> Result<Vec<SymbolCard>> {
        match self {
            Self::Graph(graph) => revision_lookup(graph, name, file),
            Self::Indexed { db, entry } => {
                ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
                let mut stmt = db.prepare_cached(
                    "SELECT id,path,name,qualified,kind,start,end,signature,is_test
                     FROM code_revision_nav_symbol
                     WHERE entry=?1 AND ord IN (
                         SELECT ord FROM code_revision_nav_symbol INDEXED BY code_revision_nav_symbol_name
                         WHERE entry=?1 AND name=?2
                         UNION
                         SELECT ord FROM code_revision_nav_symbol INDEXED BY code_revision_nav_symbol_qualified
                         WHERE entry=?1 AND qualified=?2
                     ) AND (?3 IS NULL OR path=?3)
                     ORDER BY path,start,qualified,ord",
                )?;
                Ok(stmt
                    .query_map(params![entry, name, file], card)?
                    .collect::<rusqlite::Result<_>>()?)
            }
        }
    }

    pub(crate) fn symbol(&self, id: &str) -> Result<Option<SymbolCard>> {
        match self {
            Self::Graph(graph) => Ok(graph.symbol(id).map(revision_card)),
            Self::Indexed { db, entry } => Ok(db
                .prepare_cached(
                    "SELECT id,path,name,qualified,kind,start,end,signature,is_test
                     FROM code_revision_nav_symbol INDEXED BY code_revision_nav_symbol_id
                     WHERE entry=? AND id=? ORDER BY ord LIMIT 1",
                )?
                .query_row(params![entry, id], card)
                .optional()?),
        }
    }

    pub(crate) fn edges(&self, id: &str, outgoing: bool, kind: &str) -> Result<Vec<RevRelation>> {
        match self {
            Self::Graph(graph) => Ok(graph
                .relations
                .iter()
                .filter(|edge| {
                    (if outgoing { &edge.from_id } else { &edge.to_id }) == id
                        && (edge.kind == kind
                            || kind == "ALL"
                                && crate::relations::RELATION_TYPES.contains(&edge.kind.as_str()))
                })
                .cloned()
                .collect()),
            Self::Indexed { db, entry } => {
                let node: Option<i64> = db
                    .prepare_cached(
                        "SELECT node FROM code_revision_nav_node WHERE entry=? AND id=?",
                    )?
                    .query_row(params![entry, id], |row| row.get(0))
                    .optional()?;
                let Some(node) = node else {
                    return Ok(Vec::new());
                };
                let sql = if outgoing {
                    "SELECT target.id,edge.kind,edge.line,edge.resolution,edge.confidence,edge.provenance,coalesce(call.name,''),coalesce(call.receiver,'')
                     FROM code_revision_nav_edge AS edge INDEXED BY code_revision_nav_edge_out
                     JOIN code_revision_nav_node AS target ON target.entry=edge.entry AND target.node=edge.to_node
                     LEFT JOIN code_revision_nav_relation_site AS call ON call.entry=edge.entry AND call.ord=edge.ord
                     WHERE edge.entry=?1 AND edge.from_node=?2 AND (?3='ALL' OR edge.kind=?3)
                     ORDER BY edge.ord"
                } else {
                    "SELECT target.id,edge.kind,edge.line,edge.resolution,edge.confidence,edge.provenance,coalesce(call.name,''),coalesce(call.receiver,'')
                     FROM code_revision_nav_edge AS edge INDEXED BY code_revision_nav_edge_in
                     JOIN code_revision_nav_node AS target ON target.entry=edge.entry AND target.node=edge.from_node
                     LEFT JOIN code_revision_nav_relation_site AS call ON call.entry=edge.entry AND call.ord=edge.ord
                     WHERE edge.entry=?1 AND edge.to_node=?2 AND (?3='ALL' OR edge.kind=?3)
                     ORDER BY edge.ord"
                };
                let mut stmt = db.prepare_cached(sql)?;
                Ok(stmt
                    .query_map(params![entry, node, kind], |row| edge(row, id, outgoing))?
                    .collect::<rusqlite::Result<_>>()?)
            }
        }
    }
}

fn position(row: &Row<'_>, column: usize) -> rusqlite::Result<usize> {
    let value: i64 = row.get(column)?;
    usize::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

fn card(row: &Row<'_>) -> rusqlite::Result<SymbolCard> {
    Ok(SymbolCard {
        id: row.get(0)?,
        path: row.get(1)?,
        name: row.get(2)?,
        qualified: row.get(3)?,
        kind: row.get(4)?,
        start: position(row, 5)?,
        end: position(row, 6)?,
        signature: row.get(7)?,
        is_test: row.get(8)?,
        snippet: String::new(),
    })
}

fn edge(row: &Row<'_>, focus: &str, outgoing: bool) -> rusqlite::Result<RevRelation> {
    let provenance = match row.get_ref(5)?.as_str()? {
        "extracted" => Provenance::Extracted,
        "inferred" => Provenance::Inferred,
        "ambiguous" => Provenance::Ambiguous,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let target: String = row.get(0)?;
    let (from_id, to_id) = if outgoing {
        (focus.into(), target)
    } else {
        (target, focus.into())
    };
    Ok(RevRelation {
        from_id,
        to_id,
        kind: row.get(1)?,
        line: position(row, 2)?,
        resolution: row.get(3)?,
        confidence: row.get(4)?,
        provenance,
        call_name: row.get(6)?,
        call_receiver: row.get(7)?,
    })
}

pub(crate) fn read<T>(
    db: &Connection,
    key: &[u8; 32],
    query: impl FnOnce(&Navigation<'_>) -> Result<T>,
) -> Result<Option<T>> {
    // Hold one read snapshot across lookup and traversal so concurrent eviction
    // cannot remove neighbors midway through an answer.
    let tx = db.unchecked_transaction()?;
    let entry = tx
        .query_row(
            "SELECT id FROM code_revision_nav WHERE key=?",
            [key],
            |row| row.get(0),
        )
        .optional()?;
    let result = entry
        .map(|entry| query(&Navigation::Indexed { db: &tx, entry }))
        .transpose()?;
    tx.commit()?;
    Ok(result)
}

pub(crate) fn store(db: &Connection, key: &[u8; 32], graph: &RevisionGraph) -> Result<()> {
    let mut timer = crate::IndexTimer::start();
    let edges = graph
        .relations
        .iter()
        .filter(|edge| crate::relations::RELATION_TYPES.contains(&edge.kind.as_str()));
    // Stable IDs can contain full paths and signatures. Store each endpoint
    // once so the adjacency indexes only carry integer keys.
    let mut nodes = HashMap::<&str, i64>::new();
    let mut node_ids = Vec::<&str>::new();
    let mut size = graph
        .symbols
        .iter()
        .map(|symbol| {
            144 + 2 * (symbol.id.len() + symbol.name.len() + symbol.qualified.len())
                + symbol.path.len()
                + symbol.kind.len()
                + symbol.signature.len()
        })
        .sum::<usize>();
    size += graph
        .files
        .keys()
        .map(|path| 32 + path.len())
        .sum::<usize>();
    for call in &graph.unresolved_calls {
        size += 64 + 2 * call.name.len() + call.receiver.len() + call.resolution.len();
        nodes.entry(call.from_id.as_ref()).or_insert_with(|| {
            let node = node_ids.len() as i64;
            node_ids.push(&call.from_id);
            size += 56 + 2 * call.from_id.len();
            node
        });
    }
    for edge in edges.clone() {
        size += 96 + edge.kind.len() + edge.resolution.len() + edge.provenance.as_str().len();
        if edge.kind == "CALLS" || !edge.call_name.is_empty() || !edge.call_receiver.is_empty() {
            size += 48 + edge.call_name.len() + edge.call_receiver.len();
        }
        for id in [&edge.from_id, &edge.to_id] {
            nodes.entry(id).or_insert_with(|| {
                let node = node_ids.len() as i64;
                node_ids.push(id);
                size += 56 + 2 * id.len();
                node
            });
        }
        if size > MAX_ESTIMATED_BYTES {
            timer.record(
                "revision.navigation",
                "skip_budget",
                graph.symbols.len(),
                size,
            );
            return Ok(());
        }
    }
    if size > MAX_ESTIMATED_BYTES {
        return Ok(());
    }

    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA)?;
    if let Some(entry) = tx
        .query_row(
            "SELECT id FROM code_revision_nav WHERE key=?",
            [key],
            |row| row.get(0),
        )
        .optional()?
    {
        delete(&tx, entry)?;
    }
    tx.execute(
        "INSERT INTO code_revision_nav(key,estimated_bytes) VALUES(?,?)",
        params![key, size as i64],
    )?;
    let entry = tx.last_insert_rowid();
    evict(&tx)?;
    tx.execute(
        "INSERT INTO code_revision_nav_inventory(entry,unreadable) VALUES(?,?)",
        params![entry, graph.unreadable_sources.len() as i64],
    )?;
    {
        let mut insert =
            tx.prepare_cached("INSERT INTO code_revision_nav_file(entry,path) VALUES(?,?)")?;
        for path in graph.files.keys() {
            insert.execute(params![entry, path])?;
        }
    }
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO code_revision_nav_symbol
             (entry,ord,id,path,name,qualified,kind,start,end,signature,is_test)
             VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        )?;
        for (ord, symbol) in graph.symbols.iter().enumerate() {
            insert.execute(params![
                entry,
                ord as i64,
                symbol.id,
                symbol.path,
                symbol.name,
                symbol.qualified,
                symbol.kind,
                symbol.start as i64,
                symbol.end as i64,
                symbol.signature,
                symbol.is_test,
            ])?;
        }
    }
    {
        let mut insert =
            tx.prepare_cached("INSERT INTO code_revision_nav_node(entry,node,id) VALUES(?,?,?)")?;
        for (node, id) in node_ids.into_iter().enumerate() {
            insert.execute(params![entry, node as i64, id])?;
        }
    }
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO code_revision_nav_edge
             (entry,ord,from_node,to_node,kind,line,resolution,confidence,provenance)
             VALUES(?,?,?,?,?,?,?,?,?)",
        )?;
        let mut site = tx.prepare_cached(
            "INSERT INTO code_revision_nav_relation_site(entry,ord,name,receiver) VALUES(?,?,?,?)",
        )?;
        for (ord, edge) in edges.enumerate() {
            insert.execute(params![
                entry,
                ord as i64,
                nodes[edge.from_id.as_str()],
                nodes[edge.to_id.as_str()],
                edge.kind,
                edge.line as i64,
                edge.resolution,
                edge.confidence,
                edge.provenance.as_str(),
            ])?;
            if edge.kind == "CALLS" || !edge.call_name.is_empty() || !edge.call_receiver.is_empty()
            {
                site.execute(params![
                    entry,
                    ord as i64,
                    edge.call_name,
                    edge.call_receiver
                ])?;
            }
        }
    }
    {
        let mut insert = tx.prepare_cached("INSERT INTO code_revision_nav_unresolved_call(entry,ord,source,line,name,receiver,resolution) VALUES(?,?,?,?,?,?,?)")?;
        for (ord, call) in graph.unresolved_calls.iter().enumerate() {
            insert.execute(params![
                entry,
                ord as i64,
                nodes[call.from_id.as_ref()],
                call.line as i64,
                call.name.as_ref(),
                call.receiver.as_ref(),
                call.resolution.as_ref()
            ])?;
        }
    }
    tx.commit()?;
    timer.record("revision.navigation", "stored", graph.symbols.len(), size);
    Ok(())
}

fn evict(db: &Connection) -> Result<()> {
    let mut stmt =
        db.prepare("SELECT id, estimated_bytes FROM code_revision_nav ORDER BY id DESC")?;
    let entries = stmt.query_map([], |row| Ok((row.get::<_, i64>(0)?, position(row, 1)?)))?;
    let mut oldest = Vec::new();
    let mut bytes = 0_usize;
    for (count, row) in entries.enumerate() {
        let (entry, size) = row?;
        bytes = bytes.saturating_add(size);
        if count >= MAX_ENTRIES || bytes > MAX_ESTIMATED_BYTES {
            oldest.push(entry);
        }
    }
    for entry in oldest {
        delete(db, entry)?;
    }
    Ok(())
}

fn delete(db: &Connection, entry: i64) -> Result<()> {
    db.execute(
        "DELETE FROM code_revision_nav_unresolved_call WHERE entry=?",
        [entry],
    )?;
    db.execute(
        "DELETE FROM code_revision_nav_relation_site WHERE entry=?",
        [entry],
    )?;
    db.execute("DELETE FROM code_revision_nav_file WHERE entry=?", [entry])?;
    db.execute(
        "DELETE FROM code_revision_nav_inventory WHERE entry=?",
        [entry],
    )?;
    db.execute("DELETE FROM code_revision_nav_edge WHERE entry=?", [entry])?;
    db.execute("DELETE FROM code_revision_nav_node WHERE entry=?", [entry])?;
    db.execute(
        "DELETE FROM code_revision_nav_symbol WHERE entry=?",
        [entry],
    )?;
    db.execute("DELETE FROM code_revision_nav WHERE id=?", [entry])?;
    Ok(())
}
