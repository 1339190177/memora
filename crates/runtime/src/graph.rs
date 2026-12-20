//! Persisted cross-domain graph over code, memory, knowledge, and checkpoints.
//!
//! Domain crates keep their own tables. This module projects typed nodes and
//! edges into SQLite so CLI and MCP can walk from a symbol into decisions,
//! sessions, commits, and knowledge without joining those stores at query time.

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::process::Command;

const DEFAULT_DEPTH: usize = 2;
const MAX_DEPTH: usize = 3;
const DEFAULT_LIMIT: usize = 64;
const MAX_LIMIT: usize = 256;

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphNode {
    pub kind: String,
    pub key: String,
    pub label: String,
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphEdge {
    pub src_kind: String,
    pub src_key: String,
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
}

#[derive(Clone, Debug, Serialize)]
pub struct TraverseReport {
    pub start: GraphNode,
    pub depth: usize,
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
    memora_storage::apply_sql(db, include_str!("graph_schema.sql"))
}

pub fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1")?
        .exists([name])?)
}

pub fn backfill(db: &Connection, project: &str, root: &Path, now: i64) -> Result<SyncReport> {
    ensure_schema(db)?;
    let tx = db.unchecked_transaction()?;
    tx.execute("DELETE FROM graph_edge WHERE project=?", [project])?;
    tx.execute("DELETE FROM graph_node WHERE project=?", [project])?;
    project_code(&tx, project, now)?;
    project_loci(&tx, project, now)?;
    project_checkpoints(&tx, project, now)?;
    project_knowledge(&tx, project, now)?;
    project_cochange(&tx, project, root, now)?;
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
    tx.execute(
        "INSERT INTO graph_meta(project,synced_at,nodes,edges) VALUES(?1,?2,?3,?4)
         ON CONFLICT(project) DO UPDATE SET
           synced_at=excluded.synced_at, nodes=excluded.nodes, edges=excluded.edges",
        params![project, now, nodes, edges],
    )?;
    tx.commit()?;
    Ok(SyncReport {
        nodes: nodes as usize,
        edges: edges as usize,
        synced_at: now,
    })
}

pub fn ensure_synced(db: &Connection, project: &str, root: &Path, now: i64) -> Result<()> {
    ensure_schema(db)?;
    let synced: Option<i64> = db
        .query_row(
            "SELECT synced_at FROM graph_meta WHERE project=?",
            [project],
            |row| row.get(0),
        )
        .optional()?;
    if synced.is_none() {
        backfill(db, project, root, now)?;
    }
    Ok(())
}

pub fn traverse(
    db: &Connection,
    project: &str,
    root: &Path,
    request: &TraverseRequest,
    now: i64,
) -> Result<TraverseReport> {
    ensure_synced(db, project, root, now)?;
    let start = resolve_start(db, project, request)?;
    let depth = request.depth.unwrap_or(DEFAULT_DEPTH).clamp(1, MAX_DEPTH);
    let limit = request.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let node_filter: BTreeSet<_> = request.node_kinds.iter().cloned().collect();
    let edge_filter: BTreeSet<_> = request.edge_kinds.iter().cloned().collect();

    let mut nodes = BTreeMap::<(String, String), GraphNode>::new();
    let mut edges = BTreeMap::<(String, String, String, String, String), GraphEdge>::new();
    let mut parent: Parents = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    nodes.insert((start.kind.clone(), start.key.clone()), start.clone());
    visited.insert((start.kind.clone(), start.key.clone()));
    queue.push_back(((start.kind.clone(), start.key.clone()), 0usize));

    while let Some(((kind, key), dist)) = queue.pop_front() {
        if dist >= depth || nodes.len() >= limit {
            continue;
        }
        let mut neighbors = neighbors(db, project, &kind, &key)?;
        neighbors.sort();
        for (edge, other) in neighbors {
            if !edge_filter.is_empty() && !edge_filter.contains(&edge.kind) {
                continue;
            }
            let other_id = (other.kind.clone(), other.key.clone());
            if visited.contains(&other_id) {
                if nodes.contains_key(&(kind.clone(), key.clone())) && nodes.contains_key(&other_id)
                {
                    edges.insert(edge_id(&edge), edge);
                }
                continue;
            }
            if nodes.len() >= limit {
                break;
            }
            visited.insert(other_id.clone());
            parent.insert(
                other_id.clone(),
                ((kind.clone(), key.clone()), edge.clone()),
            );
            nodes.insert(other_id.clone(), other);
            edges.insert(edge_id(&edge), edge);
            queue.push_back((other_id, dist + 1));
        }
    }

    let mut reached: Vec<_> = nodes.values().cloned().collect();
    if !node_filter.is_empty() {
        reached.retain(|node| {
            node.kind == start.kind && node.key == start.key || node_filter.contains(&node.kind)
        });
    }
    reached.sort();
    let mut edge_list: Vec<_> = edges.into_values().collect();
    edge_list.sort();
    let mut paths = Vec::new();
    for node in &reached {
        if node.kind == start.kind && node.key == start.key {
            continue;
        }
        if let Some(path) = reconstruct(&start, node, &nodes, &parent) {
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
        nodes: reached,
        edges: edge_list,
        paths,
    })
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
    let mut sql = String::from(
        "SELECT m.id, m.kind, m.state, m.content, l.path, l.stable_id, l.symbol_name
         FROM memory_locus l JOIN memory m ON m.id=l.memory_id
         WHERE m.project=?1",
    );
    if active_only {
        sql.push_str(" AND m.state='active' AND (m.valid_until IS NULL OR m.valid_until>?2)");
    } else {
        sql.push_str(" AND ?2=?2");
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

fn resolve_start(db: &Connection, project: &str, request: &TraverseRequest) -> Result<GraphNode> {
    if let Some(stable_id) = request.stable_id.as_deref().filter(|s| !s.is_empty()) {
        if let Some(node) = load_node(db, project, "code_symbol", stable_id)? {
            return Ok(node);
        }
        if let Some(node) = lookup_symbol(db, project, None, None, Some(stable_id))? {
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
    if let Some(stable_id) = stable_id
        && let Some(node) = load_node(db, project, "code_symbol", stable_id)?
    {
        return Ok(Some(node));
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
            "SELECT kind, key, label, path, name FROM graph_node
             WHERE project=? AND kind=? AND key=?",
            params![project, kind, key],
            |row| {
                Ok(GraphNode {
                    kind: row.get(0)?,
                    key: row.get(1)?,
                    label: row.get(2)?,
                    path: row.get(3)?,
                    name: row.get(4)?,
                })
            },
        )
        .optional()?)
}

fn neighbors(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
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
            src_kind: row.get(0)?,
            src_key: row.get(1)?,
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
        if let Some(node) = load_node(db, project, &other_kind, &other_key)? {
            out.push((edge, node));
        }
    }
    Ok(out)
}

type NodeId = (String, String);
type Parents = BTreeMap<NodeId, (NodeId, GraphEdge)>;

fn reconstruct(
    start: &GraphNode,
    target: &GraphNode,
    nodes: &BTreeMap<NodeId, GraphNode>,
    parent: &Parents,
) -> Option<GraphPath> {
    let mut walk = vec![target.clone()];
    let mut edges = Vec::new();
    let mut current = (target.kind.clone(), target.key.clone());
    let start_id = (start.kind.clone(), start.key.clone());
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
        .map(|node| format!("{}:{}", node.kind, node.key))
        .collect::<Vec<_>>()
        .join(">")
}

fn edge_id(edge: &GraphEdge) -> (String, String, String, String, String) {
    (
        edge.src_kind.clone(),
        edge.src_key.clone(),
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
    let mut files = db.prepare("SELECT path FROM code_file WHERE project=? ORDER BY path")?;
    for path in files.query_map([project], |row| row.get::<_, String>(0))? {
        let path = path?;
        let kind = if path.ends_with(".md") { "doc" } else { "file" };
        upsert_node(db, project, kind, &path, &path, &path, "", now)?;
        if kind == "doc" {
            upsert_node(db, project, "file", &path, &path, &path, "", now)?;
        }
    }
    let mut symbols = db.prepare(
        "SELECT s.stable_id, s.name, s.qualified, f.path
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?
         ORDER BY f.path, s.qualified, s.stable_id",
    )?;
    let rows = symbols.query_map([project], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (stable_id, name, qualified, path) = row?;
        let key = symbol_key(&stable_id, &path, &qualified);
        upsert_node(
            db,
            project,
            "code_symbol",
            &key,
            &qualified,
            &path,
            &name,
            now,
        )?;
        upsert_node(db, project, "file", &path, &path, &path, "", now)?;
        upsert_edge(
            db,
            project,
            "code_symbol",
            &key,
            "file",
            &path,
            "DEFINED_IN",
            "exact",
            now,
        )?;
    }
    Ok(())
}

fn project_loci(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "memory_locus")? {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT m.id, m.kind, m.content, l.path, l.stable_id, l.symbol_name
         FROM memory_locus l JOIN memory m ON m.id=l.memory_id
         WHERE m.project=?
         ORDER BY m.id, l.path, l.stable_id, l.symbol_name",
    )?;
    let rows = stmt.query_map([project], |row| {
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
            let file_kind = if path.ends_with(".md") { "doc" } else { "file" };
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
        if let Some(memory_id) = memory_id {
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
    if path.ends_with(".md") {
        return Some(path.to_string());
    }
    source
        .strip_prefix("doc:")
        .and_then(|rest| rest.rsplit_once(':').map(|(path, _)| path.to_string()))
        .filter(|path| path.ends_with(".md"))
}

fn project_cochange(db: &Connection, project: &str, root: &Path, now: i64) -> Result<()> {
    let mut paths = BTreeSet::new();
    if table_exists(db, "code_file")? {
        let mut stmt = db.prepare("SELECT path FROM code_file WHERE project=?")?;
        for path in stmt.query_map([project], |row| row.get::<_, String>(0))? {
            paths.insert(path?);
        }
    }
    if table_exists(db, "work_checkpoint_change")? {
        let mut stmt =
            db.prepare("SELECT DISTINCT path FROM work_checkpoint_change WHERE project=?")?;
        for path in stmt.query_map([project], |row| row.get::<_, String>(0))? {
            paths.insert(path?);
        }
    }
    if paths.len() < 2 || !root.join(".git").exists() {
        project_checkpoint_cochange(db, project, now)?;
        return Ok(());
    }
    for (left, right) in git_cochange_pairs(root, &paths) {
        upsert_node(db, project, "file", &left, &left, &left, "", now)?;
        upsert_node(db, project, "file", &right, &right, &right, "", now)?;
        upsert_edge(
            db,
            project,
            "file",
            &left,
            "file",
            &right,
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

fn git_cochange_pairs(root: &Path, paths: &BTreeSet<String>) -> Vec<(String, String)> {
    let output = Command::new("git")
        .args([
            "-c",
            "i18n.logOutputEncoding=UTF-8",
            "log",
            "--no-relative",
            "--name-only",
            "--pretty=format:--memora-commit--",
            "-n",
            "128",
        ])
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut current = BTreeSet::new();
    let flush = |current: &mut BTreeSet<String>, counts: &mut BTreeMap<(String, String), usize>| {
        if current.len() <= 1 || current.len() > 50 {
            current.clear();
            return;
        }
        let selected: Vec<_> = current
            .iter()
            .filter(|path| paths.contains(*path))
            .cloned()
            .collect();
        for i in 0..selected.len() {
            for j in i + 1..selected.len() {
                *counts
                    .entry((selected[i].clone(), selected[j].clone()))
                    .or_default() += 1;
            }
        }
        current.clear();
    };
    for line in text.lines() {
        if line == "--memora-commit--" {
            flush(&mut current, &mut counts);
            continue;
        }
        if !line.is_empty() {
            current.insert(line.to_string());
        }
    }
    flush(&mut current, &mut counts);
    counts.into_keys().take(128).collect()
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
}
