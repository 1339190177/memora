//! Persisted cross-domain graph over code, memory, knowledge, and checkpoints.
//!
//! Domain crates keep their own tables. This module projects typed nodes and
//! edges into SQLite so CLI and MCP can walk from a symbol into decisions,
//! sessions, commits, and knowledge without joining those stores at query time.

use anyhow::{Result, ensure};
use memora_memory::store::SCOPED;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
#[cfg(test)]
use std::process::Command;

mod cochange;
#[cfg(feature = "code")]
pub mod evidence;

const DEFAULT_DEPTH: usize = 2;
const MAX_DEPTH: usize = 3;
const DEFAULT_LIMIT: usize = 64;
const MAX_LIMIT: usize = 256;
const MAX_VISIT: usize = 1024;
const MAX_COCHANGE_FILES: usize = 50;

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphNode {
    pub project: String,
    pub kind: String,
    pub key: String,
    pub label: String,
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphEdge {
    pub src_project: String,
    pub src_kind: String,
    pub src_key: String,
    pub dst_project: String,
    pub dst_kind: String,
    pub dst_key: String,
    pub kind: String,
    pub provenance: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct GraphPath {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Clone, Debug, Default)]
pub struct TraverseRequest {
    pub kind: Option<String>,
    pub key: Option<String>,
    pub stable_id: Option<String>,
    pub path: Option<String>,
    pub name: Option<String>,
    pub depth: Option<usize>,
    pub node_kinds: Vec<String>,
    pub edge_kinds: Vec<String>,
    pub limit: Option<usize>,
    pub cross_repo: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TraverseReport {
    pub start: GraphNode,
    pub depth: usize,
    pub cross_repo: bool,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub paths: Vec<GraphPath>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncReport {
    pub nodes: usize,
    pub edges: usize,
    pub synced_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AnchoredMemory {
    pub memory_id: i64,
    pub kind: String,
    pub state: String,
    pub content: String,
    pub path: String,
    pub stable_id: String,
    pub symbol_name: String,
}

pub fn ensure_schema(db: &Connection) -> Result<()> {
    memora_storage::apply_sql(db, include_str!("graph_schema.sql"))?;
    let has_digest = db
        .prepare("SELECT 1 FROM pragma_table_info('graph_meta') WHERE name='source_digest'")?
        .exists([])?;
    if !has_digest {
        db.execute(
            "ALTER TABLE graph_meta ADD COLUMN source_digest TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

pub fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1")?
        .exists([name])?)
}

pub fn backfill(db: &Connection, project: &str, root: &Path, now: i64) -> Result<SyncReport> {
    ensure_schema(db)?;
    rebuild(db, project, root, now, false)
}

fn rebuild(
    db: &Connection,
    project: &str,
    root: &Path,
    now: i64,
    use_history_cache: bool,
) -> Result<SyncReport> {
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let cochanges = cochange::read(&tx, project, root, use_history_cache)?;
    cochanges.save(&tx, project)?;
    tx.execute("DELETE FROM graph_edge WHERE project=?", [project])?;
    tx.execute("DELETE FROM graph_node WHERE project=?", [project])?;
    project_code(&tx, project, now)?;
    project_loci(&tx, project, now)?;
    crate::distill::project_graph(&tx, project, now)?;
    project_checkpoints(&tx, project, now)?;
    project_knowledge(&tx, project, now)?;
    project_cochange(&tx, project, &cochanges.pairs, now)?;
    let nodes: i64 = tx.query_row(
        "SELECT count(*) FROM graph_node WHERE project=?",
        [project],
        |row| row.get(0),
    )?;
    let edges: i64 = tx.query_row(
        "SELECT count(*) FROM graph_edge WHERE project=?",
        [project],
        |row| row.get(0),
    )?;
    let digest = source_digest(&tx, project, &cochanges.pairs, now)?;
    tx.execute(
        "INSERT INTO graph_meta(project,synced_at,nodes,edges,source_digest) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(project) DO UPDATE SET
           synced_at=excluded.synced_at, nodes=excluded.nodes, edges=excluded.edges,
           source_digest=excluded.source_digest",
        params![project, now, nodes, edges, digest],
    )?;
    tx.commit()?;
    crate::graph_cross::link_registered(db, now)?;
    Ok(SyncReport {
        nodes: nodes as usize,
        edges: edges as usize,
        synced_at: now,
    })
}

/// Refresh the project projection after code indexing. Peer manifests can
/// change independently of this project's nodes and edges.
#[cfg(feature = "code")]
pub(crate) fn sync_after_code_index(
    db: &Connection,
    project: &str,
    root: &Path,
    now: i64,
) -> Result<()> {
    if !sync_if_changed(db, project, root, now)? {
        crate::graph_cross::link_registered(db, now)?;
    }
    Ok(())
}

pub fn ensure_synced(db: &Connection, project: &str, root: &Path, now: i64) -> Result<()> {
    sync_if_changed(db, project, root, now).map(|_| ())
}

fn sync_if_changed(db: &Connection, project: &str, root: &Path, now: i64) -> Result<bool> {
    ensure_schema(db)?;
    let tx = db.unchecked_transaction()?;
    let stored: Option<String> = tx
        .query_row(
            "SELECT coalesce(source_digest,'') FROM graph_meta WHERE project=?",
            [project],
            |row| row.get(0),
        )
        .optional()?;
    let (unchanged, cochanges) = if let Some(stored) = stored.filter(|digest| !digest.is_empty()) {
        let cochanges = cochange::read(&tx, project, root, true)?;
        let unchanged = stored == source_digest(&tx, project, &cochanges.pairs, now)?;
        (unchanged, Some(cochanges))
    } else {
        (false, None)
    };
    tx.commit()?;
    if let Some(cochanges) = cochanges {
        // The cache entry includes the inputs from the read snapshot, so a
        // concurrent writer cannot make the cached pairs valid for other paths.
        cochanges.save(db, project)?;
    }
    if !unchanged {
        rebuild(db, project, root, now, true)?;
    }
    Ok(!unchanged)
}

pub fn traverse(
    db: &Connection,
    project: &str,
    root: &Path,
    request: &TraverseRequest,
    now: i64,
) -> Result<TraverseReport> {
    ensure_synced(db, project, root, now)?;
    if request.cross_repo {
        prepare_cross_repo(db, project, now)?;
    }
    let start = resolve_start(db, project, request)?;
    ensure!(
        node_visible(db, project, project, &start, now)?,
        "unknown {} {}",
        start.kind,
        start.key
    );
    let depth = request.depth.unwrap_or(DEFAULT_DEPTH).clamp(1, MAX_DEPTH);
    let limit = request.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let node_filter: BTreeSet<_> = request.node_kinds.iter().cloned().collect();
    let edge_filter: BTreeSet<_> = request.edge_kinds.iter().cloned().collect();

    let mut walked = BTreeMap::<NodeId, GraphNode>::new();
    let mut matched = BTreeMap::<NodeId, GraphNode>::new();
    let mut edges = BTreeMap::<EdgeId, GraphEdge>::new();
    let mut parent: Parents = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let start_id = node_id(&start);
    walked.insert(start_id.clone(), start.clone());
    matched.insert(start_id.clone(), start.clone());
    visited.insert(start_id.clone());
    queue.push_back((start_id, 0usize));

    while let Some((current, dist)) = queue.pop_front() {
        if dist >= depth || visited.len() >= MAX_VISIT {
            continue;
        }
        let mut neighbors = neighbors(
            db,
            project,
            &current.0,
            &current.1,
            &current.2,
            request.cross_repo,
            now,
        )?;
        neighbors.sort();
        for (edge, other) in neighbors {
            if !edge_filter.is_empty() && !edge_filter.contains(&edge.kind) {
                continue;
            }
            let other_id = node_id(&other);
            if visited.contains(&other_id) {
                if matched.contains_key(&current) && matched.contains_key(&other_id) {
                    edges.insert(edge_id(&edge), edge);
                }
                continue;
            }
            if visited.len() >= MAX_VISIT {
                break;
            }
            visited.insert(other_id.clone());
            parent.insert(other_id.clone(), (current.clone(), edge.clone()));
            walked.insert(other_id.clone(), other.clone());
            queue.push_back((other_id.clone(), dist + 1));
            if node_matches(&other, &start, &node_filter) && matched.len() < limit {
                matched.insert(other_id, other);
                edges.insert(edge_id(&edge), edge);
            }
        }
    }

    let mut reached: Vec<_> = matched.values().cloned().collect();
    reached.sort();
    let mut edge_list: Vec<_> = edges
        .into_values()
        .filter(|edge| {
            matched.contains_key(&(
                edge.src_project.clone(),
                edge.src_kind.clone(),
                edge.src_key.clone(),
            )) && matched.contains_key(&(
                edge.dst_project.clone(),
                edge.dst_kind.clone(),
                edge.dst_key.clone(),
            ))
        })
        .collect();
    edge_list.sort();
    let mut paths = Vec::new();
    for node in &reached {
        if node.project == start.project && node.kind == start.kind && node.key == start.key {
            continue;
        }
        if let Some(path) = reconstruct(&start, node, &walked, &parent) {
            paths.push(path);
        }
    }
    paths.sort_by(|a, b| {
        a.nodes
            .len()
            .cmp(&b.nodes.len())
            .then_with(|| path_key(a).cmp(&path_key(b)))
    });
    Ok(TraverseReport {
        start,
        depth,
        cross_repo: request.cross_repo,
        nodes: reached,
        edges: edge_list,
        paths,
    })
}

fn prepare_cross_repo(db: &Connection, project: &str, now: i64) -> Result<()> {
    for peer in crate::graph_cross::registered_projects(db)? {
        if peer == project {
            continue;
        }
        let root = Path::new(&peer);
        if root.is_dir() {
            ensure_synced(db, &peer, root, now)?;
        }
    }
    crate::graph_cross::link_registered(db, now)?;
    Ok(())
}

pub fn anchored(
    db: &Connection,
    project: &str,
    path: Option<&str>,
    stable_id: Option<&str>,
    symbol: Option<&str>,
    active_only: bool,
    now: i64,
) -> Result<Vec<AnchoredMemory>> {
    ensure!(
        path.is_some() || stable_id.is_some() || symbol.is_some(),
        "provide a file path, stable_id, or symbol"
    );
    if !table_exists(db, "memory_locus")? {
        return Ok(Vec::new());
    }
    let mut sql = format!(
        "{SCOPED}
         SELECT m.id, m.kind, m.status, m.content, l.path, l.stable_id, l.symbol_name
         FROM memory_locus l JOIN scoped m ON m.id=l.memory_id
         WHERE m.project=?1"
    );
    if active_only {
        sql.push_str(" AND m.status='active'");
    }
    if path.is_some() {
        sql.push_str(" AND l.path=?3");
    } else {
        sql.push_str(" AND ?3=?3");
    }
    if stable_id.is_some() {
        sql.push_str(" AND l.stable_id=?4");
    } else {
        sql.push_str(" AND ?4=?4");
    }
    if symbol.is_some() {
        sql.push_str(" AND (l.symbol_name=?5 OR l.stable_id=?5)");
    } else {
        sql.push_str(" AND ?5=?5");
    }
    sql.push_str(" ORDER BY m.id, l.path, l.stable_id, l.symbol_name");
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(
        params![
            project,
            now,
            path.unwrap_or(""),
            stable_id.unwrap_or(""),
            symbol.unwrap_or("")
        ],
        |row| {
            Ok(AnchoredMemory {
                memory_id: row.get(0)?,
                kind: json_text(row.get::<_, String>(1)?),
                state: json_text(row.get::<_, String>(2)?),
                content: row.get(3)?,
                path: row.get(4)?,
                stable_id: row.get(5)?,
                symbol_name: row.get(6)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn json_text(value: String) -> String {
    value.trim_matches('"').to_string()
}

fn memory_kind(kind: &str) -> bool {
    matches!(kind, "memory" | "decision")
}

fn node_matches(node: &GraphNode, start: &GraphNode, filter: &BTreeSet<String>) -> bool {
    filter.is_empty()
        || (node.kind == start.kind && node.key == start.key)
        || filter.contains(&node.kind)
}

fn node_visible(
    db: &Connection,
    home: &str,
    project: &str,
    node: &GraphNode,
    now: i64,
) -> Result<bool> {
    if !memory_kind(&node.kind) {
        return Ok(true);
    }
    let Ok(id) = node.key.parse::<i64>() else {
        return Ok(false);
    };
    if memory_active(db, project, id, now)? {
        return Ok(true);
    }
    if project != home {
        return Ok(false);
    }
    crate::distill::distilled_pending_visible(db, project, id, now)
}

pub(crate) fn memory_is_active(db: &Connection, project: &str, id: i64, now: i64) -> Result<bool> {
    memory_active(db, project, id, now)
}

fn memory_active(db: &Connection, project: &str, id: i64, now: i64) -> Result<bool> {
    if !table_exists(db, "memory")? {
        return Ok(false);
    }
    Ok(db
        .prepare(&format!(
            "{SCOPED} SELECT 1 FROM scoped WHERE id=?3 AND status='active'"
        ))?
        .exists(params![project, now, id])?)
}

fn source_digest(
    db: &Connection,
    project: &str,
    cochanges: &[(String, String)],
    now: i64,
) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"graph projection v2");
    // Only hash fields the projection reads. Body edits that preserve the
    // file paths and symbol identities leave the unified graph unchanged.
    for (table, sql) in [
        (
            "code_file",
            "SELECT path FROM code_file WHERE project=? ORDER BY path",
        ),
        (
            "code_symbol",
            "SELECT s.stable_id,s.name,s.qualified,f.path
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.qualified,s.stable_id,s.rowid",
        ),
        (
            "evidence",
            "SELECT e.memory_id,e.agent,e.path,e.position,e.role,e.live
             FROM evidence e JOIN memory m ON m.id=e.memory_id
             WHERE m.project=? ORDER BY e.memory_id,e.agent,e.path,e.position,e.role",
        ),
        (
            "memory_locus",
            "SELECT l.memory_id,l.path,l.stable_id,l.symbol_name
             FROM memory_locus l JOIN memory m ON m.id=l.memory_id
             WHERE m.project=? ORDER BY l.memory_id,l.path,l.stable_id,l.symbol_name",
        ),
        (
            "support",
            "SELECT s.summary,s.observation,orig.state,
                    EXISTS(SELECT 1 FROM evidence e WHERE e.memory_id=orig.id AND e.live)
             FROM support s JOIN memory m ON m.id=s.summary
             JOIN memory orig ON orig.id=s.observation
             WHERE m.project=? ORDER BY s.summary,s.observation",
        ),
        (
            "work_checkpoint",
            "SELECT id,intent FROM work_checkpoint WHERE project=? ORDER BY id",
        ),
        (
            "work_checkpoint_change",
            "SELECT checkpoint_id,path,stable_id,symbol_name
             FROM work_checkpoint_change WHERE project=?
             ORDER BY checkpoint_id,path,stable_id,symbol_name",
        ),
        (
            "work_checkpoint_slice",
            "SELECT checkpoint_id,session_id FROM work_checkpoint_slice
             WHERE project=? ORDER BY checkpoint_id,session_id",
        ),
        (
            "work_checkpoint_commit",
            "SELECT checkpoint_id,commit_sha,confidence FROM work_checkpoint_commit
             WHERE project=? ORDER BY checkpoint_id,commit_sha",
        ),
        (
            "work_checkpoint_pr",
            "SELECT checkpoint_id,provider,pr_number,confidence FROM work_checkpoint_pr
             WHERE project=? ORDER BY checkpoint_id,provider,pr_number,confidence",
        ),
        (
            "knowledge_node",
            "SELECT id,kind,name,path,symbol_id,memory_id,source FROM knowledge_node
             WHERE project=? AND present=1 ORDER BY id",
        ),
        (
            "knowledge_relation",
            "SELECT id,kind,from_id,to_id FROM knowledge_relation
             WHERE project=? AND present=1 ORDER BY id",
        ),
    ] {
        hash_query(db, &mut hasher, table, sql, [project])?;
    }
    // The scoped status includes time-based expiry and evidence availability.
    hash_query(
        db,
        &mut hasher,
        "memory",
        &format!("{SCOPED} SELECT id,kind,state,status,content,replaces FROM scoped ORDER BY id"),
        params![project, now],
    )?;
    for (left, right) in cochanges {
        hash_bytes(&mut hasher, left.as_bytes());
        hash_bytes(&mut hasher, right.as_bytes());
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn hash_bytes(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_query(
    db: &Connection,
    hasher: &mut blake3::Hasher,
    table: &str,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<()> {
    use rusqlite::types::ValueRef;

    hash_bytes(hasher, table.as_bytes());
    if !table_exists(db, table)? {
        return Ok(());
    }
    let mut stmt = db.prepare(sql)?;
    let columns = stmt.column_count();
    let mut rows = stmt.query(params)?;
    while let Some(row) = rows.next()? {
        hasher.update(b"row");
        for index in 0..columns {
            match row.get_ref(index)? {
                ValueRef::Null => {
                    hasher.update(b"N");
                }
                ValueRef::Integer(value) => {
                    hasher.update(b"I");
                    hasher.update(&value.to_le_bytes());
                }
                ValueRef::Real(value) => {
                    hasher.update(b"R");
                    hasher.update(&value.to_le_bytes());
                }
                ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                    hasher.update(b"T");
                    hash_bytes(hasher, bytes);
                }
            }
        }
    }
    Ok(())
}

fn resolve_start(db: &Connection, project: &str, request: &TraverseRequest) -> Result<GraphNode> {
    if let Some(stable_id) = request.stable_id.as_deref().filter(|s| !s.is_empty()) {
        if let Some(node) = load_node(db, project, "code_symbol", stable_id)? {
            return Ok(node);
        }
        anyhow::bail!("unknown code_symbol stable_id {stable_id}");
    }
    if let (Some(path), Some(name)) = (
        request.path.as_deref().filter(|s| !s.is_empty()),
        request.name.as_deref().filter(|s| !s.is_empty()),
    ) {
        if let Some(node) = lookup_symbol(db, project, Some(path), Some(name), None)? {
            return Ok(node);
        }
        anyhow::bail!("unknown code_symbol {path} {name}");
    }
    if let Some(path) = request.path.as_deref().filter(|s| !s.is_empty())
        && request.kind.as_deref().unwrap_or("file") == "file"
        && request.key.is_none()
    {
        if let Some(node) = load_node(db, project, "file", path)? {
            return Ok(node);
        }
        anyhow::bail!("unknown file {path}");
    }
    let kind = request
        .kind
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("provide kind+key, stable_id, or path+name"))?;
    let key = request
        .key
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("provide kind+key, stable_id, or path+name"))?;
    load_node(db, project, kind, key)?.ok_or_else(|| anyhow::anyhow!("unknown {kind} {key}"))
}

fn lookup_symbol(
    db: &Connection,
    project: &str,
    path: Option<&str>,
    name: Option<&str>,
    stable_id: Option<&str>,
) -> Result<Option<GraphNode>> {
    if let Some(stable_id) = stable_id {
        return load_node(db, project, "code_symbol", stable_id);
    }
    let mut stmt = db.prepare(
        "SELECT key, label, path, name FROM graph_node
         WHERE project=?1 AND kind='code_symbol'
           AND (?2='' OR path=?2)
           AND (?3='' OR name=?3 OR label=?3)
         ORDER BY key",
    )?;
    let mut rows = stmt.query(params![project, path.unwrap_or(""), name.unwrap_or("")])?;
    if let Some(row) = rows.next()? {
        return Ok(Some(GraphNode {
            project: project.into(),
            kind: "code_symbol".into(),
            key: row.get(0)?,
            label: row.get(1)?,
            path: row.get(2)?,
            name: row.get(3)?,
        }));
    }
    Ok(None)
}

fn load_node(db: &Connection, project: &str, kind: &str, key: &str) -> Result<Option<GraphNode>> {
    Ok(db
        .query_row(
            "SELECT project, kind, key, label, path, name FROM graph_node
             WHERE project=? AND kind=? AND key=?",
            params![project, kind, key],
            |row| {
                Ok(GraphNode {
                    project: row.get(0)?,
                    kind: row.get(1)?,
                    key: row.get(2)?,
                    label: row.get(3)?,
                    path: row.get(4)?,
                    name: row.get(5)?,
                })
            },
        )
        .optional()?)
}

fn neighbors(
    db: &Connection,
    home: &str,
    project: &str,
    kind: &str,
    key: &str,
    cross_repo: bool,
    now: i64,
) -> Result<Vec<(GraphEdge, GraphNode)>> {
    let mut out = Vec::new();
    let mut stmt = db.prepare(
        "SELECT src_kind, src_key, dst_kind, dst_key, kind, provenance, created_at, updated_at
         FROM graph_edge
         WHERE project=? AND ((src_kind=? AND src_key=?) OR (dst_kind=? AND dst_key=?))
         ORDER BY kind, src_kind, src_key, dst_kind, dst_key",
    )?;
    let rows = stmt.query_map(params![project, kind, key, kind, key], |row| {
        Ok(GraphEdge {
            src_project: project.into(),
            src_kind: row.get(0)?,
            src_key: row.get(1)?,
            dst_project: project.into(),
            dst_kind: row.get(2)?,
            dst_key: row.get(3)?,
            kind: row.get(4)?,
            provenance: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
        })
    })?;
    for edge in rows {
        let edge = edge?;
        let (other_kind, other_key) = if edge.src_kind == kind && edge.src_key == key {
            (edge.dst_kind.clone(), edge.dst_key.clone())
        } else {
            (edge.src_kind.clone(), edge.src_key.clone())
        };
        if let Some(node) = load_node(db, project, &other_kind, &other_key)?
            && node_visible(db, home, project, &node, now)?
        {
            out.push((edge, node));
        }
    }
    if cross_repo {
        out.extend(cross_neighbors(db, home, project, kind, key, now)?);
    }
    Ok(out)
}

fn cross_neighbors(
    db: &Connection,
    home: &str,
    project: &str,
    kind: &str,
    key: &str,
    now: i64,
) -> Result<Vec<(GraphEdge, GraphNode)>> {
    if !table_exists(db, "graph_cross_edge")? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut stmt = db.prepare(
        "SELECT src_project, src_kind, src_key, dst_project, dst_kind, dst_key, kind, provenance, created_at, updated_at
         FROM graph_cross_edge
         WHERE (src_project=? AND src_kind=? AND src_key=?)
            OR (dst_project=? AND dst_kind=? AND dst_key=?)
         ORDER BY kind, src_project, src_key, dst_project, dst_key",
    )?;
    let rows = stmt.query_map(params![project, kind, key, project, kind, key], |row| {
        Ok(GraphEdge {
            src_project: row.get(0)?,
            src_kind: row.get(1)?,
            src_key: row.get(2)?,
            dst_project: row.get(3)?,
            dst_kind: row.get(4)?,
            dst_key: row.get(5)?,
            kind: row.get(6)?,
            provenance: row.get(7)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
        })
    })?;
    for edge in rows {
        let edge = edge?;
        let (other_project, other_kind, other_key) =
            if edge.src_project == project && edge.src_kind == kind && edge.src_key == key {
                (
                    edge.dst_project.clone(),
                    edge.dst_kind.clone(),
                    edge.dst_key.clone(),
                )
            } else {
                (
                    edge.src_project.clone(),
                    edge.src_kind.clone(),
                    edge.src_key.clone(),
                )
            };
        if let Some(node) = load_node(db, &other_project, &other_kind, &other_key)?
            && node_visible(db, home, &other_project, &node, now)?
        {
            out.push((edge, node));
        }
    }
    Ok(out)
}

type NodeId = (String, String, String);
type EdgeId = (String, String, String, String, String, String, String);
type Parents = BTreeMap<NodeId, (NodeId, GraphEdge)>;

fn node_id(node: &GraphNode) -> NodeId {
    (node.project.clone(), node.kind.clone(), node.key.clone())
}

fn reconstruct(
    start: &GraphNode,
    target: &GraphNode,
    nodes: &BTreeMap<NodeId, GraphNode>,
    parent: &Parents,
) -> Option<GraphPath> {
    let mut walk = vec![target.clone()];
    let mut edges = Vec::new();
    let mut current = node_id(target);
    let start_id = node_id(start);
    let mut guard = 0;
    while current != start_id {
        let (prev, edge) = parent.get(&current)?;
        edges.push(edge.clone());
        walk.push(nodes.get(prev)?.clone());
        current = prev.clone();
        guard += 1;
        if guard > MAX_DEPTH + 1 {
            return None;
        }
    }
    walk.reverse();
    edges.reverse();
    Some(GraphPath { nodes: walk, edges })
}

fn path_key(path: &GraphPath) -> String {
    path.nodes
        .iter()
        .map(|node| format!("{}:{}:{}", node.project, node.kind, node.key))
        .collect::<Vec<_>>()
        .join(">")
}

fn edge_id(edge: &GraphEdge) -> EdgeId {
    (
        edge.src_project.clone(),
        edge.src_kind.clone(),
        edge.src_key.clone(),
        edge.dst_project.clone(),
        edge.dst_kind.clone(),
        edge.dst_key.clone(),
        edge.kind.clone(),
    )
}

#[allow(clippy::too_many_arguments)]
fn upsert_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    if key.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO graph_node(project,kind,key,label,path,name,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(project,kind,key) DO UPDATE SET
           label=CASE WHEN excluded.label='' THEN graph_node.label ELSE excluded.label END,
           path=CASE WHEN excluded.path='' THEN graph_node.path ELSE excluded.path END,
           name=CASE WHEN excluded.name='' THEN graph_node.name ELSE excluded.name END,
           updated_at=excluded.updated_at",
        params![project, kind, key, label, path, name, now],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn ensure_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    if key.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT OR IGNORE INTO graph_node(project,kind,key,label,path,name,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![project, kind, key, label, path, name, now],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn upsert_edge(
    db: &Connection,
    project: &str,
    src_kind: &str,
    src_key: &str,
    dst_kind: &str,
    dst_key: &str,
    kind: &str,
    provenance: &str,
    now: i64,
) -> Result<()> {
    if src_key.is_empty() || dst_key.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO graph_edge(
           project,src_kind,src_key,dst_kind,dst_key,kind,provenance,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)
         ON CONFLICT(project,src_kind,src_key,dst_kind,dst_key,kind) DO UPDATE SET
           provenance=excluded.provenance, updated_at=excluded.updated_at",
        params![
            project, src_kind, src_key, dst_kind, dst_key, kind, provenance, now
        ],
    )?;
    Ok(())
}

fn symbol_key(stable_id: &str, path: &str, name: &str) -> String {
    if !stable_id.is_empty() {
        stable_id.to_string()
    } else {
        format!("{path}#{name}")
    }
}

fn project_code(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "code_file")? || !table_exists(db, "code_symbol")? {
        return Ok(());
    }
    // Backfill starts from an empty project. Materialize each file once,
    // including both projections of documentation files, then bulk-project
    // symbols in the same order as the row-wise upserts (colliding stable IDs).
    db.execute(
        "INSERT INTO graph_node(project,kind,key,label,path,name,updated_at)
         SELECT project,'file',path,path,path,'',?2 FROM code_file
         WHERE project=?1 AND path!=''
         UNION ALL
         SELECT project,'doc',path,path,path,'',?2 FROM code_file
         WHERE project=?1 AND (
           lower(path) LIKE '%.md' OR lower(path) LIKE '%.txt' OR lower(path) LIKE '%.rst'
           OR lower(path) LIKE '%.adoc' OR lower(path) LIKE '%.json' OR lower(path) LIKE '%.yaml'
           OR lower(path) LIKE '%.yml' OR lower(path) LIKE '%.docx' OR lower(path) LIKE '%.pdf'
         )",
        params![project, now],
    )?;
    db.execute(
        "INSERT INTO graph_node(project,kind,key,label,path,name,updated_at)
         SELECT f.project,'code_symbol',coalesce(nullif(s.stable_id,''),f.path||'#'||s.qualified),
                s.qualified,f.path,s.name,?2
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 ORDER BY f.path,s.qualified,s.stable_id,s.rowid
         ON CONFLICT(project,kind,key) DO UPDATE SET
           label=CASE WHEN excluded.label='' THEN graph_node.label ELSE excluded.label END,
           path=CASE WHEN excluded.path='' THEN graph_node.path ELSE excluded.path END,
           name=CASE WHEN excluded.name='' THEN graph_node.name ELSE excluded.name END,
           updated_at=excluded.updated_at",
        params![project, now],
    )?;
    // Distinct files can share a symbol key. Project every edge from the
    // original rows, including those hidden by the node-key conflict above.
    db.execute(
        "INSERT INTO graph_edge(project,src_kind,src_key,dst_kind,dst_key,kind,provenance,created_at,updated_at)
         SELECT f.project,'code_symbol',coalesce(nullif(s.stable_id,''),f.path||'#'||s.qualified),
                'file',f.path,'DEFINED_IN','exact',?2,?2
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND f.path!=''
         ON CONFLICT(project,src_kind,src_key,dst_kind,dst_key,kind) DO NOTHING",
        params![project, now],
    )?;
    Ok(())
}

fn project_loci(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "memory_locus")? {
        return Ok(());
    }
    let mut stmt = db.prepare(&format!(
        "{SCOPED}
         SELECT m.id, m.kind, m.content, l.path, l.stable_id, l.symbol_name
         FROM memory_locus l JOIN scoped m ON m.id=l.memory_id
         WHERE m.status='active'
         ORDER BY m.id, l.path, l.stable_id, l.symbol_name"
    ))?;
    let rows = stmt.query_map(params![project, now], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            json_text(row.get::<_, String>(1)?),
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    for row in rows {
        let (id, kind, content, path, stable_id, symbol_name) = row?;
        let node_kind = if kind == "decision" {
            "decision"
        } else {
            "memory"
        };
        let key = id.to_string();
        let label = content.chars().take(80).collect::<String>();
        upsert_node(
            db,
            project,
            node_kind,
            &key,
            &label,
            &path,
            &symbol_name,
            now,
        )?;
        upsert_node(
            db,
            project,
            "memory",
            &key,
            &label,
            &path,
            &symbol_name,
            now,
        )?;
        if !path.is_empty() {
            let file_kind = if memora_knowledge::docs_path(&path) {
                "doc"
            } else {
                "file"
            };
            upsert_node(db, project, file_kind, &path, &path, &path, "", now)?;
            upsert_edge(
                db,
                project,
                node_kind,
                &key,
                file_kind,
                &path,
                "ANCHORED_TO",
                "exact",
                now,
            )?;
        }
        if !stable_id.is_empty() || !symbol_name.is_empty() {
            let symbol = resolve_symbol_key(db, project, &path, &stable_id, &symbol_name)?;
            ensure_node(
                db,
                project,
                "code_symbol",
                &symbol,
                &symbol_name,
                &path,
                &symbol_name,
                now,
            )?;
            upsert_edge(
                db,
                project,
                node_kind,
                &key,
                "code_symbol",
                &symbol,
                "ANCHORED_TO",
                "exact",
                now,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn resolve_projected_symbol(
    db: &Connection,
    project: &str,
    path: &str,
    stable_id: &str,
    name: &str,
) -> Result<String> {
    resolve_symbol_key(db, project, path, stable_id, name)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert_projected_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    upsert_node(db, project, kind, key, label, path, name, now)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_projected_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    ensure_node(db, project, kind, key, label, path, name, now)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert_projected_edge(
    db: &Connection,
    project: &str,
    src_kind: &str,
    src_key: &str,
    dst_kind: &str,
    dst_key: &str,
    kind: &str,
    provenance: &str,
    now: i64,
) -> Result<()> {
    upsert_edge(
        db, project, src_kind, src_key, dst_kind, dst_key, kind, provenance, now,
    )
}

fn resolve_symbol_key(
    db: &Connection,
    project: &str,
    path: &str,
    stable_id: &str,
    name: &str,
) -> Result<String> {
    if !stable_id.is_empty() {
        return Ok(stable_id.to_string());
    }
    if table_exists(db, "code_symbol")? && table_exists(db, "code_file")? {
        let found: Option<String> = db
            .query_row(
                "SELECT s.stable_id FROM code_symbol s JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND (?2='' OR f.path=?2) AND (s.name=?3 OR s.qualified=?3)
                 ORDER BY s.stable_id LIMIT 1",
                params![project, path, name],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(stable_id) = found.filter(|value| !value.is_empty()) {
            return Ok(stable_id);
        }
    }
    Ok(symbol_key("", path, name))
}

fn project_checkpoints(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "work_checkpoint")? {
        return Ok(());
    }
    let mut checkpoints =
        db.prepare("SELECT id, intent FROM work_checkpoint WHERE project=? ORDER BY id")?;
    for row in checkpoints.query_map([project], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (id, intent) = row?;
        upsert_node(db, project, "checkpoint", &id, &intent, "", "", now)?;
    }
    if table_exists(db, "work_checkpoint_slice")? {
        let mut slices = db.prepare(
            "SELECT checkpoint_id, session_id FROM work_checkpoint_slice
             WHERE project=? ORDER BY checkpoint_id, session_id",
        )?;
        for row in slices.query_map([project], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (checkpoint, session) = row?;
            upsert_node(db, project, "session", &session, &session, "", "", now)?;
            upsert_edge(
                db,
                project,
                "checkpoint",
                &checkpoint,
                "session",
                &session,
                "PRODUCED_BY_SESSION",
                "exact",
                now,
            )?;
        }
    }
    if table_exists(db, "work_checkpoint_change")? {
        let mut changes = db.prepare(
            "SELECT checkpoint_id, path, ifnull(stable_id,''), ifnull(symbol_name,'')
             FROM work_checkpoint_change WHERE project=?
             ORDER BY checkpoint_id, path, stable_id, symbol_name",
        )?;
        for row in changes.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })? {
            let (checkpoint, path, stable_id, symbol_name) = row?;
            if !path.is_empty() {
                upsert_node(db, project, "file", &path, &path, &path, "", now)?;
                upsert_edge(
                    db,
                    project,
                    "file",
                    &path,
                    "checkpoint",
                    &checkpoint,
                    "MODIFIED_BY_CHECKPOINT",
                    "exact",
                    now,
                )?;
            }
            if !stable_id.is_empty() || !symbol_name.is_empty() {
                let symbol = resolve_symbol_key(db, project, &path, &stable_id, &symbol_name)?;
                ensure_node(
                    db,
                    project,
                    "code_symbol",
                    &symbol,
                    &symbol_name,
                    &path,
                    &symbol_name,
                    now,
                )?;
                upsert_edge(
                    db,
                    project,
                    "code_symbol",
                    &symbol,
                    "checkpoint",
                    &checkpoint,
                    "MODIFIED_BY_CHECKPOINT",
                    "exact",
                    now,
                )?;
            }
        }
    }
    if table_exists(db, "work_checkpoint_commit")? {
        let mut commits = db.prepare(
            "SELECT checkpoint_id, commit_sha, confidence FROM work_checkpoint_commit
             WHERE project=? ORDER BY checkpoint_id, commit_sha",
        )?;
        for row in commits.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })? {
            let (checkpoint, sha, confidence) = row?;
            upsert_node(db, project, "commit", &sha, &sha, "", "", now)?;
            let provenance = if confidence == "explicit" {
                "exact"
            } else {
                "inferred"
            };
            upsert_edge(
                db,
                project,
                "checkpoint",
                &checkpoint,
                "commit",
                &sha,
                "COMMITTED_IN",
                provenance,
                now,
            )?;
        }
    }
    if table_exists(db, "work_checkpoint_pr")? {
        let mut prs = db.prepare(
            "SELECT checkpoint_id, provider, pr_number, confidence FROM work_checkpoint_pr
             WHERE project=? ORDER BY checkpoint_id, provider, pr_number",
        )?;
        for row in prs.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })? {
            let (checkpoint, provider, number, confidence) = row?;
            let key = format!("{provider}:{number}");
            upsert_node(db, project, "pr", &key, &key, "", "", now)?;
            let provenance = if confidence == "explicit" {
                "exact"
            } else {
                "inferred"
            };
            upsert_edge(
                db,
                project,
                "checkpoint",
                &checkpoint,
                "pr",
                &key,
                "LINKED_TO_PR",
                provenance,
                now,
            )?;
        }
    }
    Ok(())
}

fn project_knowledge(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "knowledge_node")? {
        return Ok(());
    }
    let mut nodes = db.prepare(
        "SELECT id, kind, name, ifnull(path,''), ifnull(symbol_id,''), memory_id, source
         FROM knowledge_node WHERE project=? AND present=1
         ORDER BY id",
    )?;
    for row in nodes.query_map([project], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, String>(6)?,
        ))
    })? {
        let (id, kind, name, path, symbol_id, memory_id, source) = row?;
        upsert_node(db, project, "knowledge_node", &id, &name, &path, &name, now)?;
        if !symbol_id.is_empty() {
            ensure_node(
                db,
                project,
                "code_symbol",
                &symbol_id,
                &name,
                &path,
                &name,
                now,
            )?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                "code_symbol",
                &symbol_id,
                "REALIZES_KNOWLEDGE",
                "extracted",
                now,
            )?;
        }
        if let Some(memory_id) = memory_id
            && memory_active(db, project, memory_id, now)?
        {
            let memory_kind = memory_node_kind(db, memory_id)?;
            let key = memory_id.to_string();
            upsert_node(db, project, memory_kind, &key, &name, &path, "", now)?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                memory_kind,
                &key,
                "EXPLAINS_DECISION",
                "extracted",
                now,
            )?;
        }
        if let Some(doc) = doc_path(&path, &source) {
            upsert_node(db, project, "doc", &doc, &doc, &doc, "", now)?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                "doc",
                &doc,
                "REFERENCES_DOC",
                "extracted",
                now,
            )?;
        }
        if kind == "code_symbol" && !symbol_id.is_empty() {
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                "code_symbol",
                &symbol_id,
                "REALIZES_KNOWLEDGE",
                "extracted",
                now,
            )?;
        }
    }
    if table_exists(db, "knowledge_relation")? {
        let mut rels = db.prepare(
            "SELECT kind, from_id, to_id FROM knowledge_relation
             WHERE project=? AND present=1 ORDER BY kind, from_id, to_id",
        )?;
        for row in rels.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })? {
            let (kind, from_id, to_id) = row?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &from_id,
                "knowledge_node",
                &to_id,
                &kind.to_ascii_uppercase(),
                "extracted",
                now,
            )?;
        }
    }
    Ok(())
}

fn memory_node_kind(db: &Connection, memory_id: i64) -> Result<&'static str> {
    let kind: Option<String> = db
        .query_row("SELECT kind FROM memory WHERE id=?", [memory_id], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(if kind.as_deref().map(json_text_ref) == Some("decision") {
        "decision"
    } else {
        "memory"
    })
}

fn json_text_ref(value: &str) -> &str {
    value.trim_matches('"')
}

fn doc_path(path: &str, source: &str) -> Option<String> {
    if memora_knowledge::docs_path(path) {
        return Some(path.to_string());
    }
    source.strip_prefix("doc:").and_then(|rest| {
        let path = rest
            .split_once(':')
            .map(|(path, _)| path.to_string())
            .unwrap_or_else(|| rest.to_string());
        memora_knowledge::docs_path(&path).then_some(path)
    })
}

fn project_cochange(
    db: &Connection,
    project: &str,
    pairs: &[(String, String)],
    now: i64,
) -> Result<()> {
    for (left, right) in pairs {
        upsert_node(db, project, "file", left, left, left, "", now)?;
        upsert_node(db, project, "file", right, right, right, "", now)?;
        upsert_edge(
            db,
            project,
            "file",
            left,
            "file",
            right,
            "CO_CHANGES_WITH",
            "inferred",
            now,
        )?;
    }
    project_checkpoint_cochange(db, project, now)?;
    Ok(())
}

fn project_checkpoint_cochange(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "work_checkpoint_change")? {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT checkpoint_id, path FROM work_checkpoint_change
         WHERE project=? ORDER BY checkpoint_id, path",
    )?;
    let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in stmt.query_map([project], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (checkpoint, path) = row?;
        grouped.entry(checkpoint).or_default().insert(path);
    }
    for files in grouped.into_values() {
        if files.len() < 2 || files.len() > MAX_COCHANGE_FILES {
            continue;
        }
        let files: Vec<_> = files.into_iter().collect();
        for i in 0..files.len() {
            for j in i + 1..files.len() {
                upsert_edge(
                    db,
                    project,
                    "file",
                    &files[i],
                    "file",
                    &files[j],
                    "CO_CHANGES_WITH",
                    "inferred",
                    now,
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::{Kind, MemoryStore, Proposal, Review};
    use memora_storage::apply_sql;

    fn setup() -> (tempfile::TempDir, MemoryStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::open(dir.path().join("graph.sqlite3"), dir.path()).unwrap();
        ensure_schema(store.connection()).unwrap();
        memora_knowledge::ensure_schema(store.connection()).unwrap();
        memora_handoff::CheckpointStore::ensure_schema(store.connection()).unwrap();
        (dir, store)
    }

    #[test]
    fn schema_is_idempotent() {
        let (_dir, store) = setup();
        ensure_schema(store.connection()).unwrap();
        ensure_schema(store.connection()).unwrap();
        assert!(table_exists(store.connection(), "graph_edge").unwrap());
    }

    #[test]
    fn bulk_code_projection_preserves_collisions_legacy_keys_and_document_aliases() -> Result<()> {
        let db = Connection::open_in_memory()?;
        ensure_schema(&db)?;
        db.execute_batch(
            "
        CREATE TABLE code_file(id INTEGER PRIMARY KEY,project TEXT,path TEXT);
        CREATE TABLE code_symbol(file INTEGER,name TEXT,qualified TEXT,stable_id TEXT);
        INSERT INTO code_file VALUES(1,'p','a.md'),(2,'p','b.rs'),(3,'other','c.rs');
        INSERT INTO code_symbol VALUES(1,'old','a::old','shared'),(2,'new','b::new','shared'),
          (2,'legacy','b::legacy',''),(3,'other','foreign','shared');",
        )?;
        project_code(&db, "p", 5)?;
        let rows = db
            .prepare("SELECT kind,key,label FROM graph_node ORDER BY kind,key")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            rows,
            [
                ("code_symbol", "b.rs#b::legacy", "b::legacy"),
                ("code_symbol", "shared", "b::new"),
                ("doc", "a.md", "a.md"),
                ("file", "a.md", "a.md"),
                ("file", "b.rs", "b.rs")
            ]
            .map(|(k, id, s)| (k.to_owned(), id.to_owned(), s.to_owned()))
        );
        let edges=db.query_row("SELECT count(*) FROM graph_edge WHERE project='p' AND src_key='shared' AND kind='DEFINED_IN' AND created_at=5",[],|r|r.get::<_,i64>(0))?;
        assert_eq!(edges, 2);
        Ok(())
    }

    #[test]
    fn backfill_is_idempotent_and_traverses_two_hops() -> Result<()> {
        let (dir, mut store) = setup();
        apply_sql(
            store.connection(),
            "CREATE TABLE IF NOT EXISTS code_file(
               id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
               UNIQUE(project,path));
             CREATE TABLE IF NOT EXISTS code_symbol(
               id INTEGER PRIMARY KEY, file INTEGER NOT NULL, name TEXT NOT NULL, qualified TEXT NOT NULL,
               kind TEXT NOT NULL, first_line INTEGER NOT NULL, last_line INTEGER NOT NULL,
               snippet TEXT NOT NULL, calls TEXT NOT NULL, stable_id TEXT NOT NULL DEFAULT '');",
        )?;
        let project = store.project().to_string();
        store.connection().execute(
            "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/retry.rs','d')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
             VALUES(1,'retry','retry','function',1,1,'fn retry(){}','[]','compound-v1:retry')",
            [],
        )?;
        let decision = store.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Retry with jitter".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        store.review(decision, Review::Approve, "local", 2)?;
        store.bind_locus(
            decision,
            &memora_memory::CodeLocus {
                path: "src/retry.rs".into(),
                stable_id: "compound-v1:retry".into(),
                symbol_name: "retry".into(),
                ..Default::default()
            },
        )?;
        let memory = store.propose(
            "local",
            Proposal {
                kind: Kind::Procedural,
                content: "Call retry from the worker".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            3,
        )?;
        store.review(memory, Review::Approve, "local", 4)?;
        store.bind_locus(
            memory,
            &memora_memory::CodeLocus {
                path: "src/retry.rs".into(),
                stable_id: "compound-v1:retry".into(),
                symbol_name: "retry".into(),
                ..Default::default()
            },
        )?;
        store.connection().execute(
            "INSERT INTO work_checkpoint(id,project,intent,review_status,created_at,updated_at,source)
             VALUES('cp1',?1,'retry helper','proposed',5,5,'native')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO work_checkpoint_slice(checkpoint_id,project,session_id)
             VALUES('cp1',?1,'sess-1')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO work_checkpoint_change(checkpoint_id,project,path,symbol_name,stable_id)
             VALUES('cp1',?1,'src/retry.rs','retry','compound-v1:retry')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO work_checkpoint_change(checkpoint_id,project,path)
             VALUES('cp1',?1,'src/worker.rs')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO work_checkpoint_commit(checkpoint_id,project,commit_sha,confidence,review_status)
             VALUES('cp1',?1,'abc123','explicit','proposed')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO work_checkpoint_pr(checkpoint_id,project,provider,pr_number,confidence,review_status)
             VALUES('cp1',?1,'github',7,'explicit','proposed')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO knowledge_node(
               id,project,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
               review_state,origin,digest,source_digest,memory_id,symbol_id,path,present,updated_at)
             VALUES('kn1',?1,'concept','Retry policy','Retry with jitter','[]','doc:docs/retry.md:1',
                    'Retry','scope','descriptive',0.8,'approved','explicit_declaration','d','d',
                    ?2,'compound-v1:retry','docs/retry.md',1,6)",
            params![project, decision],
        )?;
        store.connection().execute(
            "INSERT INTO knowledge_node(
               id,project,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
               review_state,origin,digest,source_digest,present,updated_at)
             VALUES('kn2',?1,'rule','Backoff','Use jitter','[]','doc:docs/retry.md:8',
                    'Backoff','scope','descriptive',0.8,'approved','explicit_declaration','d','d',1,6)",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO knowledge_relation(
               id,project,kind,from_id,to_id,source,evidence,scope,modality,confidence,
               review_state,origin,digest,source_digest,present,updated_at)
             VALUES('kr1',?1,'uses_concept','kn2','kn1','doc:docs/retry.md:8','uses','scope',
                    'descriptive',0.7,'approved','explicit_declaration','d','d',1,6)",
            [&project],
        )?;

        let first = backfill(store.connection(), &project, dir.path(), 10)?;
        let second = backfill(store.connection(), &project, dir.path(), 11)?;
        assert_eq!(first.nodes, second.nodes);
        assert_eq!(first.edges, second.edges);

        let two = traverse(
            store.connection(),
            &project,
            dir.path(),
            &TraverseRequest {
                stable_id: Some("compound-v1:retry".into()),
                depth: Some(2),
                ..Default::default()
            },
            12,
        )?;
        let kinds: BTreeSet<_> = two.nodes.iter().map(|node| node.kind.as_str()).collect();
        for kind in [
            "decision",
            "memory",
            "checkpoint",
            "session",
            "commit",
            "pr",
            "file",
            "knowledge_node",
        ] {
            assert!(kinds.contains(kind), "missing {kind} in {:?}", two.nodes);
        }
        assert!(two.edges.iter().any(|edge| edge.kind == "ANCHORED_TO"));
        assert!(two.paths.iter().any(|path| path.nodes.len() == 3));

        let three = traverse(
            store.connection(),
            &project,
            dir.path(),
            &TraverseRequest {
                path: Some("src/retry.rs".into()),
                name: Some("retry".into()),
                depth: Some(3),
                ..Default::default()
            },
            13,
        )?;
        assert!(
            three
                .nodes
                .iter()
                .any(|node| node.kind == "doc" && node.key == "docs/retry.md")
        );
        let named = traverse(
            store.connection(),
            &project,
            dir.path(),
            &TraverseRequest {
                kind: Some("code_symbol".into()),
                key: Some("compound-v1:retry".into()),
                depth: Some(9),
                limit: Some(3),
                node_kinds: vec!["decision".into(), "checkpoint".into()],
                ..Default::default()
            },
            14,
        )?;
        assert_eq!(named.depth, 3);
        assert!(named.nodes.len() <= 3);
        Ok(())
    }

    #[test]
    fn unknown_stable_id_does_not_fall_back_to_another_symbol() -> Result<()> {
        let (dir, store) = setup();
        apply_sql(
            store.connection(),
            "CREATE TABLE IF NOT EXISTS code_file(
               id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
               UNIQUE(project,path));
             CREATE TABLE IF NOT EXISTS code_symbol(
               id INTEGER PRIMARY KEY, file INTEGER NOT NULL, name TEXT NOT NULL, qualified TEXT NOT NULL,
               kind TEXT NOT NULL, first_line INTEGER NOT NULL, last_line INTEGER NOT NULL,
               snippet TEXT NOT NULL, calls TEXT NOT NULL, stable_id TEXT NOT NULL DEFAULT '');",
        )?;
        let project = store.project().to_string();
        store.connection().execute(
            "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/retry.rs','d')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
             VALUES(1,'retry','retry','function',1,1,'fn retry(){}','[]','compound-v1:retry')",
            [],
        )?;
        backfill(store.connection(), &project, dir.path(), 10)?;
        let err = traverse(
            store.connection(),
            &project,
            dir.path(),
            &TraverseRequest {
                stable_id: Some("compound-v1:missing".into()),
                ..Default::default()
            },
            11,
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("unknown code_symbol stable_id compound-v1:missing"),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn ensure_synced_rebuilds_when_code_index_changes() -> Result<()> {
        let (dir, store) = setup();
        apply_sql(
            store.connection(),
            "CREATE TABLE IF NOT EXISTS code_file(
               id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
               UNIQUE(project,path));
             CREATE TABLE IF NOT EXISTS code_symbol(
               id INTEGER PRIMARY KEY, file INTEGER NOT NULL, name TEXT NOT NULL, qualified TEXT NOT NULL,
               kind TEXT NOT NULL, first_line INTEGER NOT NULL, last_line INTEGER NOT NULL,
               snippet TEXT NOT NULL, calls TEXT NOT NULL, stable_id TEXT NOT NULL DEFAULT '');",
        )?;
        let project = store.project().to_string();
        store.connection().execute(
            "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/retry.rs','d1')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
             VALUES(1,'retry','retry','function',1,1,'fn retry(){}','[]','compound-v1:retry')",
            [],
        )?;
        backfill(store.connection(), &project, dir.path(), 10)?;
        store.connection().execute(
            "UPDATE code_file SET digest='body-edit' WHERE project=? AND path='src/retry.rs'",
            [&project],
        )?;
        assert!(!sync_if_changed(
            store.connection(),
            &project,
            dir.path(),
            11
        )?);
        let synced_at: i64 = store.connection().query_row(
            "SELECT synced_at FROM graph_meta WHERE project=?",
            [&project],
            |row| row.get(0),
        )?;
        assert_eq!(synced_at, 10);

        store.connection().execute(
            "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/fresh.rs','d2')",
            [&project],
        )?;
        store.connection().execute(
            "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
             VALUES(2,'fresh','fresh','function',1,1,'fn fresh(){}','[]','compound-v1:fresh')",
            [],
        )?;
        ensure_synced(store.connection(), &project, dir.path(), 11)?;
        let found = traverse(
            store.connection(),
            &project,
            dir.path(),
            &TraverseRequest {
                path: Some("src/fresh.rs".into()),
                name: Some("fresh".into()),
                ..Default::default()
            },
            12,
        )?;
        assert_eq!(found.start.key, "compound-v1:fresh");
        Ok(())
    }

    fn test_git(root: &Path, args: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .args([
                "-c",
                "user.email=graph@example.com",
                "-c",
                "user.name=Graph Test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(root)
            .output()?;
        ensure!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    #[test]
    fn graph_sync_tracks_git_pairs_and_checkpoint_links() -> Result<()> {
        let (dir, store) = setup();
        let db = store.connection();
        let project = store.project();
        let git = |args: &[&str]| test_git(dir.path(), args);
        git(&["init", "-q"])?;
        git(&["commit", "--allow-empty", "-qm", "empty"])?;
        db.execute(
            "CREATE TABLE code_file(id INTEGER PRIMARY KEY,project TEXT,path TEXT)",
            [],
        )?;
        db.execute(
            "INSERT INTO code_file(project,path) VALUES(?1,'a.rs'),(?1,'b.rs')",
            [project],
        )?;
        backfill(db, project, dir.path(), 10)?;
        assert!(!sync_if_changed(db, project, dir.path(), 11)?);

        std::fs::write(dir.path().join("a.rs"), "fn a() {}")?;
        std::fs::write(dir.path().join("b.rs"), "fn b() {}")?;
        git(&["add", "a.rs", "b.rs"])?;
        git(&["commit", "-qm", "add both"])?;
        assert!(sync_if_changed(db, project, dir.path(), 12)?);
        assert!(
            db.prepare("SELECT 1 FROM graph_edge WHERE kind='CO_CHANGES_WITH'")?
                .exists([])?
        );
        assert!(!sync_if_changed(db, project, dir.path(), 13)?);

        db.execute(
            "INSERT INTO work_checkpoint(id,project,intent,review_status,created_at,updated_at,source)
             VALUES('cp',?1,'graph','proposed',1,1,'native')",
            [project],
        )?;
        assert!(sync_if_changed(db, project, dir.path(), 14)?);
        db.execute(
            "INSERT INTO work_checkpoint_commit(checkpoint_id,project,commit_sha,confidence,review_status)
             VALUES('cp',?1,'abcd','explicit','proposed')",
            [project],
        )?;
        assert!(sync_if_changed(db, project, dir.path(), 15)?);
        assert!(
            db.prepare("SELECT 1 FROM graph_edge WHERE kind='COMMITTED_IN'")?
                .exists([])?
        );
        Ok(())
    }

    #[test]
    fn graph_sync_caches_cochanges_for_each_worktree_and_path_set() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("repo");
        let linked = dir.path().join("linked");
        std::fs::create_dir(&repo)?;
        let git = |args: &[&str]| test_git(&repo, args);
        git(&["init", "-q"])?;
        for path in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(repo.join(path), "initial")?;
            git(&["add", path])?;
            git(&["commit", "-qm", "add one file"])?;
        }
        git(&[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ])?;
        for path in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(linked.join(path), "changed")?;
        }
        test_git(&linked, &["commit", "-qam", "change together"])?;
        git(&["pack-refs", "--all"])?;

        let db = Connection::open_in_memory()?;
        ensure_schema(&db)?;
        db.execute("CREATE TABLE code_file(project TEXT,path TEXT)", [])?;
        db.execute(
            "INSERT INTO code_file VALUES('repo','a.rs'),('repo','b.rs'),
                                          ('linked','a.rs'),('linked','b.rs')",
            [],
        )?;
        let root = cochange::read(&db, "repo", &repo, true)?;
        let alternate = cochange::read(&db, "linked", &linked, true)?;
        assert!(root.pairs.is_empty());
        assert_eq!(alternate.pairs, [("a.rs".into(), "b.rs".into())]);
        root.save(&db, "repo")?;
        alternate.save(&db, "linked")?;
        let entries: i64 = db.query_row("SELECT count(*) FROM graph_git_cochange", [], |row| {
            row.get(0)
        })?;
        assert_eq!(entries, 2);
        assert_eq!(
            cochange::read(&db, "linked", &linked, true)?.pairs,
            alternate.pairs
        );

        db.execute(
            "UPDATE code_file SET path='c.rs' WHERE project='linked' AND path='b.rs'",
            [],
        )?;
        assert_eq!(
            cochange::read(&db, "linked", &linked, true)?.pairs,
            [("a.rs".into(), "c.rs".into())]
        );
        Ok(())
    }

    #[test]
    fn graph_sync_tracks_shallow_boundary_without_head_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("repo");
        let shallow = dir.path().join("shallow");
        std::fs::create_dir(&repo)?;
        let git = |args: &[&str]| test_git(&repo, args);
        git(&["init", "-q"])?;
        for path in ["a.rs", "b.rs", "notes.txt"] {
            std::fs::write(repo.join(path), path)?;
            git(&["add", path])?;
            git(&["commit", "-qm", "add one file"])?;
        }
        git(&[
            "clone",
            "--no-local",
            "--depth",
            "1",
            ".",
            shallow.to_str().unwrap(),
        ])?;
        let shallow_git = |args: &[&str]| test_git(&shallow, args);
        let head = shallow_git(&["rev-parse", "HEAD"])?;

        let store = MemoryStore::open(dir.path().join("graph.db"), &shallow)?;
        let db = store.connection();
        let project = store.project();
        db.execute("CREATE TABLE code_file(project TEXT,path TEXT)", [])?;
        db.execute(
            "INSERT INTO code_file VALUES(?1,'a.rs'),(?1,'b.rs')",
            [project],
        )?;
        backfill(db, project, &shallow, 10)?;
        let has_pair = || -> Result<bool> {
            Ok(db
                .prepare("SELECT 1 FROM graph_edge WHERE kind='CO_CHANGES_WITH'")?
                .exists([])?)
        };
        assert!(has_pair()?);
        assert!(!sync_if_changed(db, project, &shallow, 11)?);

        shallow_git(&["config", "log.showRoot", "false"])?;
        assert!(sync_if_changed(db, project, &shallow, 12)?);
        assert!(!has_pair()?);
        shallow_git(&["config", "log.showRoot", "true"])?;
        assert!(sync_if_changed(db, project, &shallow, 13)?);
        assert!(has_pair()?);

        shallow_git(&["fetch", "--unshallow"])?;
        assert_eq!(shallow_git(&["rev-parse", "HEAD"])?, head);
        assert!(sync_if_changed(db, project, &shallow, 14)?);
        assert!(!has_pair()?);
        assert!(!sync_if_changed(db, project, &shallow, 15)?);
        Ok(())
    }

    #[test]
    fn graph_sync_expires_anchored_memory() -> Result<()> {
        let (dir, mut store) = setup();
        let project = store.project().to_owned();
        let id = store.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Use an ephemeral workflow".into(),
                topic: None,
                valid_until: Some(13),
                replaces: None,
            },
            1,
        )?;
        store.review(id, Review::Approve, "local", 2)?;
        store.bind_locus(
            id,
            &memora_memory::CodeLocus {
                path: "workflow.rs".into(),
                ..Default::default()
            },
        )?;
        let db = store.connection();
        backfill(db, &project, dir.path(), 10)?;
        let key = id.to_string();
        assert!(load_node(db, &project, "decision", &key)?.is_some());
        assert!(!sync_if_changed(db, &project, dir.path(), 12)?);
        assert!(sync_if_changed(db, &project, dir.path(), 13)?);
        assert!(load_node(db, &project, "decision", &key)?.is_none());
        Ok(())
    }

    #[test]
    fn checkpoint_cochange_skips_huge_file_sets() -> Result<()> {
        let (dir, store) = setup();
        let project = store.project().to_string();
        store.connection().execute(
            "INSERT INTO work_checkpoint(id,project,intent,review_status,created_at,updated_at,source)
             VALUES('cp-big',?1,'bulk','proposed',5,5,'native')",
            [&project],
        )?;
        for index in 0..60 {
            store.connection().execute(
                "INSERT INTO work_checkpoint_change(checkpoint_id,project,path)
                 VALUES('cp-big',?1,?2)",
                params![project, format!("src/f{index}.rs")],
            )?;
        }
        backfill(store.connection(), &project, dir.path(), 10)?;
        let edges: i64 = store.connection().query_row(
            "SELECT count(*) FROM graph_edge WHERE project=? AND kind='CO_CHANGES_WITH'",
            [&project],
            |row| row.get(0),
        )?;
        assert_eq!(edges, 0);
        Ok(())
    }
}
