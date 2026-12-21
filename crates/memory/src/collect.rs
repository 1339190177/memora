use crate::{Kind, MemoryStore, Proposal, domain::sensitive, store::insert};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Format {
    Session,
    Rules,
    Notebook,
    CodexIndex,
    OpenCode,
}
#[derive(Debug, Serialize)]
pub struct Source {
    pub agent: String,
    pub path: PathBuf,
    format: Format,
}
#[derive(Debug, Serialize, Default)]
pub struct Inventory {
    pub sources: Vec<Source>,
    pub errors: Vec<String>,
}
#[derive(Debug, Default, Serialize)]
pub struct Scan {
    pub discovered: usize,
    pub unchanged: usize,
    pub snapshots: usize,
    pub appended: usize,
    pub withdrawn: usize,
    pub observations: usize,
    pub skipped: usize,
    pub unfinished: usize,
    pub errors: Vec<String>,
}
struct Record {
    pub text: String,
    pub role: String,
    pub position: String,
    pub time: Option<String>,
    pub kind: Option<Kind>,
}
struct Checkpoint {
    hash: String,
    offset: usize,
    cwd: Option<String>,
}

fn reader(path: &Path) -> Result<Box<dyn BufRead>> {
    let f = File::open(path)?;
    if path.extension().is_some_and(|x| x == "zst") {
        Ok(Box::new(BufReader::new(zstd::Decoder::new(f)?)))
    } else {
        Ok(Box::new(BufReader::new(f)))
    }
}

/// Re-read one imported source record by agent, path and stored position.
/// JSONL offsets are decompressed when the path ends in `.zst`.
pub fn extract_evidence_text(agent: &str, path: &Path, position: &str) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    if agent == "opencode" || path.extension().is_some_and(|ext| ext == "db") {
        return extract_opencode(path, position);
    }
    let mut bytes = Vec::new();
    reader(path)?.read_to_end(&mut bytes)?;
    if let Some(offset) = position.strip_prefix("byte:") {
        let offset: usize = offset.parse().unwrap_or(usize::MAX);
        if offset >= bytes.len() {
            return Ok(None);
        }
        let line = bytes[offset..]
            .split_inclusive(|b| *b == b'\n')
            .next()
            .unwrap_or(&bytes[offset..]);
        let row: Value = match serde_json::from_slice(line) {
            Ok(row) => row,
            Err(_) => return Ok(None),
        };
        let mut cwd = None;
        if let Some(record) = message(agent, &row, &mut cwd, "", offset) {
            return Ok(Some(record.text));
        }
        return Ok(extract_json_text(agent, &row));
    }
    if let Some(line_no) = position.strip_prefix("line:") {
        let line_no: usize = line_no.parse().unwrap_or(0);
        let text = std::str::from_utf8(&bytes)?;
        if let Some(line) = text.lines().nth(line_no.saturating_sub(1)) {
            return Ok(Some(line.trim_start_matches("- ").to_owned()));
        }
        return Ok(None);
    }
    Ok(None)
}

fn extract_json_text(agent: &str, row: &Value) -> Option<String> {
    let body = match agent {
        "codex" => &row["payload"],
        "pi" | "claude" | "qoder" | "cursor" => row.get("message").unwrap_or(row),
        _ => row,
    };
    let content = body.get("content").or_else(|| row.get("content"))?;
    let text = match content.as_str() {
        Some(s) => s.to_string(),
        None => content
            .as_array()?
            .iter()
            .filter(|b| {
                matches!(
                    b["type"].as_str(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn extract_opencode(path: &Path, position: &str) -> Result<Option<String>> {
    let Some((session, part)) = position.split_once(':') else {
        return Ok(None);
    };
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(db
        .query_row(
            "SELECT json_extract(p.data,'$.text') FROM part p
             WHERE p.session_id=? AND p.id=?",
            params![session, part],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}
impl Inventory {
    fn add(&mut self, agent: &str, path: PathBuf, format: Format) {
        if path.is_file() && !path.is_symlink() {
            self.sources.push(Source {
                agent: agent.into(),
                path,
                format,
            });
        }
    }
    fn tree(
        &mut self,
        agent: &str,
        root: PathBuf,
        format: Format,
        depth: usize,
        archives: bool,
        project: &str,
    ) {
        if !root.exists() || root.is_symlink() {
            return;
        }
        for entry in WalkDir::new(&root).max_depth(depth).sort_by_file_name() {
            let e = match entry {
                Ok(e) => e,
                Err(err) => {
                    self.errors.push(err.to_string());
                    continue;
                }
            };
            if !e.file_type().is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy();
            if format == Format::Session {
                if !(name.ends_with(".jsonl") || archives && name.ends_with(".jsonl.zst")) {
                    continue;
                }
                if agent == "codex" || agent == "pi" {
                    let mut header = String::new();
                    match reader(e.path()).and_then(|mut r| Ok(r.read_line(&mut header)?)) {
                        Ok(0) => continue,
                        Err(err) => {
                            self.errors.push(format!("{}: {err}", e.path().display()));
                            continue;
                        }
                        _ => {}
                    }
                    if !header.ends_with('\n') {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&header) else {
                        self.errors
                            .push(format!("invalid header: {}", e.path().display()));
                        continue;
                    };
                    if v.get("payload").unwrap_or(&v)["cwd"].as_str() != Some(project) {
                        continue;
                    }
                }
            } else if !name.ends_with(".md") && !name.ends_with(".mdc") {
                continue;
            }
            self.add(agent, e.into_path(), format);
        }
    }
}
impl MemoryStore {
    pub fn discover(&self, home: &Path, archives: bool) -> Inventory {
        let project = &self.project;
        let slug = memora_storage::project_slug(project);
        let mut out = Inventory::default();
        for (agent, root, depth) in [
            ("codex", ".codex/sessions".to_owned(), 5),
            ("pi", ".pi/agent/sessions".to_owned(), 2),
            (
                "cursor",
                format!(
                    ".cursor/projects/{}/agent-transcripts",
                    slug.trim_start_matches('-')
                ),
                2,
            ),
            ("claude", format!(".claude/projects/{slug}"), 1),
            ("qoder", format!(".qoder/projects/{slug}"), 1),
            ("qoder", format!(".qoder/projects/{slug}/transcript"), 1),
        ] {
            out.tree(
                agent,
                home.join(root),
                Format::Session,
                depth,
                archives,
                project,
            )
        }
        if archives {
            out.tree(
                "codex",
                home.join(".codex/archived_sessions"),
                Format::Session,
                2,
                true,
                project,
            )
        }
        out.add(
            "codex",
            home.join(".codex/memories/MEMORY.md"),
            Format::CodexIndex,
        );
        let opencode = home.join(".local/share/opencode/opencode.db");
        out.add("opencode", opencode.clone(), Format::OpenCode);
        if std::env::home_dir().as_deref() == Some(home) {
            #[cfg(not(windows))]
            if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
            {
                let path = xdg.join("opencode").join("opencode.db");
                if path != opencode {
                    out.add("opencode", path, Format::OpenCode);
                }
            }
            #[cfg(windows)]
            if let Some(local) = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
            {
                out.add(
                    "opencode",
                    local.join("opencode").join("opencode.db"),
                    Format::OpenCode,
                );
            }
        }
        for agent in ["claude", "qoder"] {
            out.tree(
                agent,
                home.join(format!(".{agent}/projects/{slug}/memory")),
                Format::Notebook,
                3,
                false,
                project,
            );
        }
        let root = Path::new(project);
        for (agent, file) in [
            ("project", "AGENTS.md"),
            ("claude", "CLAUDE.md"),
            ("cursor", ".cursorrules"),
            ("qoder", "QODER.md"),
        ] {
            out.add(agent, root.join(file), Format::Rules)
        }
        for (agent, dir) in [
            ("cursor", ".cursor/rules"),
            ("qoder", ".qoder/rules"),
            ("claude", ".claude/rules"),
            ("project", ".agents/skills"),
        ] {
            out.tree(agent, root.join(dir), Format::Rules, 3, false, project);
        }
        out
    }
    pub fn scan(&mut self, home: &Path, archives: bool, now: i64) -> Result<Scan> {
        let inventory = self.discover(home, archives);
        let mut report = Scan {
            discovered: inventory.sources.len(),
            errors: inventory.errors,
            ..Default::default()
        };
        let mut live = HashSet::new();
        for src in inventory.sources {
            live.insert(src.path.clone());
            if let Err(err) = self.ingest(&src, now, &mut report) {
                report
                    .errors
                    .push(format!("{}: {err:#}", src.path.display()));
            }
        }
        let previous = self
            .db
            .prepare("SELECT path,agent FROM checkpoint WHERE project=?")?
            .query_map([&self.project], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (file, agent) in previous {
            let path = Path::new(&file);
            if live.contains(path) {
                continue;
            }
            if path.try_exists()?
                && (!report.errors.is_empty()
                    || (!archives
                        && (path.extension().is_some_and(|s| s == "zst")
                            || path.starts_with(home.join(".codex/archived_sessions")))))
            {
                continue;
            }
            let tx = self.db.transaction()?;
            withdraw(&tx, &self.project, &agent, &file)?;
            tx.execute(
                "DELETE FROM checkpoint WHERE project=? AND agent=? AND path=?",
                params![self.project, agent, file],
            )?;
            tx.commit()?;
            report.withdrawn += 1;
        }
        Ok(report)
    }
    fn ingest(&mut self, src: &Source, now: i64, report: &mut Scan) -> Result<()> {
        let file = src.path.to_str().context("invalid source path")?;
        let prior = self.db.query_row(
            "SELECT digest,offset,workspace FROM checkpoint WHERE project=? AND agent=? AND path=?",
            params![self.project,src.agent,file],
            |r| Ok(Checkpoint{
                hash:r.get(0)?,
                offset:r.get::<_,i64>(1)? as usize,
                cwd:r.get(2)?
            })
        ).optional()?;
        let mut bytes = vec![];
        let mut records = vec![];
        let hash = if src.format == Format::OpenCode {
            records = opencode(&src.path, &self.project)?;
            let mut h = blake3::Hasher::new();
            for r in &records {
                h.update(&serde_json::to_vec(&(
                    &r.position,
                    &r.text,
                    &r.role,
                    &r.time,
                ))?);
            }
            h.finalize()
        } else {
            reader(&src.path)?.read_to_end(&mut bytes)?;
            if src.format == Format::Session && !bytes.is_empty() && !bytes.ends_with(b"\n") {
                report.unfinished += 1;
                bytes.truncate(bytes.iter().rposition(|&x| x == b'\n').map_or(0, |i| i + 1));
            }
            blake3::hash(&bytes)
        }
        .to_hex()
        .to_string();
        if prior.as_ref().is_some_and(|p| p.hash == hash) {
            report.unchanged += 1;
            return Ok(());
        }
        let resume = prior.filter(|p| {
            src.format == Format::Session
                && p.offset > 0
                && p.offset < bytes.len()
                && blake3::hash(&bytes[..p.offset]).to_hex().as_str() == p.hash
        });
        let mut cwd = resume.as_ref().and_then(|p| p.cwd.clone());
        let mut offset = resume.as_ref().map_or(0, |p| p.offset);
        match src.format {
            Format::Session => {
                for line in bytes[offset..].split_inclusive(|&b| b == b'\n') {
                    if !line.iter().all(u8::is_ascii_whitespace) {
                        let row: Value = serde_json::from_slice(line)
                            .with_context(|| format!("bad JSON at byte {offset}"))?;
                        if let Some(r) = message(&src.agent, &row, &mut cwd, &self.project, offset)
                        {
                            records.push(r)
                        }
                    }
                    offset += line.len();
                }
            }
            Format::OpenCode => {}
            _ => records = markdown(std::str::from_utf8(&bytes)?, src.format, &self.project),
        }
        let tx = self.db.transaction()?;
        if resume.is_none() {
            withdraw(&tx, &self.project, &src.agent, file)?;
        }
        let total = records.len();
        let mut kept = 0;
        for r in records {
            if observe(&tx, &self.project, src, r, now)? {
                kept += 1
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO checkpoint VALUES(?,?,?,?,?,?)",
            params![self.project, src.agent, file, hash, offset as i64, cwd],
        )?;
        tx.commit()?;
        if resume.is_some() {
            report.appended += 1
        } else {
            report.snapshots += 1
        }
        report.observations += kept;
        report.skipped += total - kept;
        Ok(())
    }
}

fn withdraw(db: &Connection, project: &str, agent: &str, path: &str) -> Result<()> {
    db.execute("UPDATE evidence SET live=0 WHERE agent=? AND path=? AND live AND memory_id IN (SELECT id FROM memory WHERE project=?)",params![agent,path,project])?;
    Ok(())
}
fn message(
    agent: &str,
    row: &Value,
    cwd: &mut Option<String>,
    project: &str,
    offset: usize,
) -> Option<Record> {
    let ty = row["type"].as_str().unwrap_or("");
    let body = match agent {
        "codex" => {
            let p = &row["payload"];
            if matches!(ty, "turn_context" | "session_meta") {
                *cwd = p["cwd"].as_str().map(str::to_owned);
            }
            if ty != "response_item" || p["type"] != "message" || cwd.as_deref() != Some(project) {
                return None;
            }
            p
        }
        "pi" => {
            if ty == "session" {
                *cwd = row["cwd"].as_str().map(str::to_owned);
            }
            if ty != "message" || cwd.as_deref() != Some(project) {
                return None;
            }
            &row["message"]
        }
        "claude" | "qoder" => {
            if !matches!(ty, "user" | "assistant")
                || row["cwd"] != project
                || row["isSidechain"] == true
            {
                return None;
            }
            &row["message"]
        }
        "cursor" => &row["message"],
        _ => return None,
    };
    let role = body["role"].as_str().or_else(|| row["role"].as_str())?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    let content = &body["content"];
    let text = match content.as_str() {
        Some(s) => s.to_string(),
        None => content
            .as_array()?
            .iter()
            .filter(|b| {
                matches!(
                    b["type"].as_str(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if text.trim().is_empty()
        || text.starts_with("# AGENTS.md instructions")
        || text.starts_with("<environment_context>")
    {
        return None;
    }
    Some(Record {
        text,
        role: role.into(),
        position: format!("byte:{offset}"),
        time: row["timestamp"].as_str().map(str::to_owned),
        kind: None,
    })
}

fn markdown(text: &str, format: Format, project: &str) -> Vec<Record> {
    let mut out = vec![];
    let mut line = 1;
    for group in text.split("\n# Task Group: ") {
        let start = line;
        line += group.matches('\n').count() + 1;
        if format == Format::CodexIndex {
            let mut owners = group
                .lines()
                .filter_map(|s| s.strip_prefix("applies_to: cwd="))
                .map(|s| s.split(';').next().unwrap().trim());
            if owners.next() != Some(project) || owners.next().is_some() {
                continue;
            }
            if group
                .lines()
                .filter_map(|s| {
                    s.split_once("(cwd=")
                        .map(|(_, t)| t.split(',').next().unwrap().trim())
                })
                .any(|p| p != project)
            {
                continue;
            }
        }
        let mut section = None;
        for (idx, s) in group.lines().enumerate() {
            if s.starts_with("## ") {
                section = Some(s);
                continue;
            }
            let kind = match format {
                Format::CodexIndex => match section {
                    Some("## User preferences") => Kind::Preference,
                    Some("## Reusable knowledge") => Kind::Semantic,
                    Some("## Failures and how to do differently") => Kind::Procedural,
                    _ => continue,
                },
                Format::Rules => Kind::Constraint,
                _ => Kind::Semantic,
            };
            if format == Format::CodexIndex && !s.starts_with("- ") {
                continue;
            }
            if s.trim().is_empty() || s.starts_with('#') || s.starts_with("\x60\x60\x60") {
                continue;
            }
            out.push(Record {
                text: s.trim_start_matches("- ").into(),
                role: "document".into(),
                position: format!("line:{}", start + idx),
                time: None,
                kind: Some(kind),
            });
        }
    }
    out
}

fn opencode(path: &Path, project: &str) -> Result<Vec<Record>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt=db.prepare("SELECT p.session_id,p.id,p.time_created,json_extract(m.data,'$.role'),json_extract(p.data,'$.text')
        FROM session s JOIN message m ON s.id=m.session_id JOIN part p ON m.id=p.message_id AND s.id=p.session_id
        WHERE s.directory=? AND json_extract(p.data,'$.type')='text' AND json_extract(m.data,'$.role') IN ('assistant','user')
        AND json_type(p.data,'$.text')='text' AND coalesce(json_extract(p.data,'$.synthetic'),0)=0 ORDER BY p.id")?;
    Ok(stmt
        .query_map([project], |r| {
            Ok(Record {
                position: format!("{}:{}", r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                time: Some(r.get::<_, i64>(2)?.to_string()),
                role: r.get(3)?,
                text: r.get(4)?,
                kind: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn observe(
    tx: &Transaction,
    project: &str,
    src: &Source,
    record: Record,
    now: i64,
) -> Result<bool> {
    let text = record.text.trim();
    if text.is_empty() || text.len() > 65536 || sensitive(text) {
        return Ok(false);
    }
    let kind = record.kind.unwrap_or_else(|| Kind::infer(text));
    let p = Proposal {
        kind,
        content: text.into(),
        topic: None,
        valid_until: None,
        replaces: None,
    };
    let id = insert(tx, project, &p, now, &src.agent, "scan")?;
    tx.execute("INSERT INTO evidence VALUES(?,?,?,?,?,?,?,1) ON CONFLICT DO UPDATE SET live=1,event_time=excluded.event_time, role=excluded.role",
        params![id,src.agent,src.path.to_str(),record.position,record.role,record.time,blake3::hash(text.as_bytes()).to_hex().as_str()])?;
    Ok(true)
}
