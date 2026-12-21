//! Indexed lookups over the symbols and edges of a committed Git tree.
use crate::{
    RevRelation, RevisionGraph,
    provenance::Provenance,
    query::{SymbolCard, revision_card, revision_lookup},
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

const MAX_ENTRIES: usize = 16;
// Budget both row contents and index keys. SQLite may retain freed pages for reuse.
const MAX_ESTIMATED_BYTES: usize = 256 * 1024 * 1024;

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
CREATE TABLE IF NOT EXISTS code_revision_nav_edge (
    entry INTEGER NOT NULL,
    ord INTEGER NOT NULL,
    from_id TEXT NOT NULL,
    to_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    line INTEGER NOT NULL,
    resolution TEXT NOT NULL,
    confidence REAL NOT NULL,
    provenance TEXT NOT NULL,
    PRIMARY KEY (entry, ord)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS code_revision_nav_edge_out
    ON code_revision_nav_edge(entry, from_id, ord);
CREATE INDEX IF NOT EXISTS code_revision_nav_edge_in
    ON code_revision_nav_edge(entry, to_id, ord);";

pub(crate) enum Navigation<'a> {
    Graph(&'a RevisionGraph),
    Indexed { db: &'a Connection, entry: i64 },
}

impl Navigation<'_> {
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
                let sql = if outgoing {
                    "SELECT from_id,to_id,kind,line,resolution,confidence,provenance
                     FROM code_revision_nav_edge INDEXED BY code_revision_nav_edge_out
                     WHERE entry=?1 AND from_id=?2 AND (?3='ALL' OR kind=?3) ORDER BY ord"
                } else {
                    "SELECT from_id,to_id,kind,line,resolution,confidence,provenance
                     FROM code_revision_nav_edge INDEXED BY code_revision_nav_edge_in
                     WHERE entry=?1 AND to_id=?2 AND (?3='ALL' OR kind=?3) ORDER BY ord"
                };
                let mut stmt = db.prepare_cached(sql)?;
                Ok(stmt
                    .query_map(params![entry, id, kind], edge)?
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

fn edge(row: &Row<'_>) -> rusqlite::Result<RevRelation> {
    let provenance = match row.get_ref(6)?.as_str()? {
        "extracted" => Provenance::Extracted,
        "inferred" => Provenance::Inferred,
        "ambiguous" => Provenance::Ambiguous,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(RevRelation {
        from_id: row.get(0)?,
        to_id: row.get(1)?,
        kind: row.get(2)?,
        line: position(row, 3)?,
        resolution: row.get(4)?,
        confidence: row.get(5)?,
        provenance,
        call_name: String::new(),
        call_receiver: String::new(),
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
    let edges = graph
        .relations
        .iter()
        .filter(|edge| crate::relations::RELATION_TYPES.contains(&edge.kind.as_str()));
    let size = graph
        .symbols
        .iter()
        .map(|symbol| {
            144 + 2 * (symbol.id.len() + symbol.name.len() + symbol.qualified.len())
                + symbol.path.len()
                + symbol.kind.len()
                + symbol.signature.len()
        })
        .sum::<usize>()
        + edges
            .clone()
            .map(|edge| {
                112 + 2 * (edge.from_id.len() + edge.to_id.len())
                    + edge.kind.len()
                    + edge.resolution.len()
                    + edge.provenance.as_str().len()
            })
            .sum::<usize>();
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
        let mut insert = tx.prepare_cached(
            "INSERT INTO code_revision_nav_edge
             (entry,ord,from_id,to_id,kind,line,resolution,confidence,provenance)
             VALUES(?,?,?,?,?,?,?,?,?)",
        )?;
        for (ord, edge) in edges.enumerate() {
            insert.execute(params![
                entry,
                ord as i64,
                edge.from_id,
                edge.to_id,
                edge.kind,
                edge.line as i64,
                edge.resolution,
                edge.confidence,
                edge.provenance.as_str(),
            ])?;
        }
    }
    tx.commit()?;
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
    db.execute("DELETE FROM code_revision_nav_edge WHERE entry=?", [entry])?;
    db.execute(
        "DELETE FROM code_revision_nav_symbol WHERE entry=?",
        [entry],
    )?;
    db.execute("DELETE FROM code_revision_nav WHERE id=?", [entry])?;
    Ok(())
}
