//! Opt-in evidence orchestration. Source ranks remain local to their provider;
//! the only global comparison is a measured, diverse response budget.
use crate::{MemoraService, TaskRequest, task};
use anyhow::{Context, Result, ensure};
use memora_code::{GitRepo, NavigationSession, token_count};
use memora_context::{ContextRequest, PackRequest};
use memora_knowledge::{Modality, Node, NodeKind, Origin};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::path::{Component, Path};

mod forward;
mod review;

const SOURCE_LINES: usize = 192;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    Code,
    History,
    Knowledge,
    ApprovedMemory,
}

impl EvidenceSource {
    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "code" => Self::Code,
            "history" => Self::History,
            "knowledge" => Self::Knowledge,
            "approved_memory" => Self::ApprovedMemory,
            _ => anyhow::bail!("expected source code, history, knowledge or approved_memory"),
        })
    }
}

/// Explicit opt-in; absence of these options keeps the legacy task JSON.
pub struct TaskEvidenceOptions<'a> {
    pub sources: &'a [EvidenceSource],
    pub expected_head: Option<&'a str>,
    pub review_base: Option<&'a str>,
}

struct QueryPlan<'a> {
    q: &'a str,
    intent: &'a str,
    sources: Vec<EvidenceSource>,
    semantic: bool,
}

impl<'a> QueryPlan<'a> {
    fn new(request: &TaskRequest<'a>, options: &TaskEvidenceOptions<'_>) -> Result<Self> {
        let mut sources = options.sources.to_vec();
        ensure!(
            !sources.is_empty() && sources.iter().collect::<HashSet<_>>().len() == sources.len(),
            "expected distinct task sources"
        );
        ensure!(
            !request.sessions,
            "task evidence does not include raw sessions"
        );
        let q = request.query.trim();
        ensure!(
            !q.is_empty() && q.len() <= 4096 && !memora_storage::sensitive(q),
            "invalid or sensitive query"
        );
        let intent = task::intent(request.intent, q)?.mode();
        sources.sort_by_key(|source| match (intent, source) {
            ("why", EvidenceSource::History) | ("should", EvidenceSource::ApprovedMemory) => 0,
            (_, EvidenceSource::Code) => 1,
            (_, EvidenceSource::Knowledge) => 2,
            _ => 3,
        });
        Ok(Self {
            q,
            intent,
            sources,
            semantic: request.semantic,
        })
    }

    fn uses(&self, source: EvidenceSource) -> bool {
        self.sources.contains(&source)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Anchor {
    Lines {
        start: usize,
        end: usize,
    },
    CodeEdge {
        line: usize,
        from: String,
        to: String,
        relation: String,
    },
    Bytes {
        ranges: Vec<memora_memory::passage::Passage>,
    },
    Document {
        locator: String,
    },
    Record,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
struct EvidenceRef {
    provider: EvidenceSource,
    record: String,
    revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    anchor: Anchor,
}

#[derive(Serialize)]
struct Candidate {
    #[serde(rename = "ref")]
    reference: EvidenceRef,
    kind: String,
    provenance: &'static str,
    rank: usize,
    excerpt: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProviderState {
    Available,
    NoMatch,
    Unverifiable,
    Unavailable,
}

#[derive(Clone, Serialize)]
struct Coverage {
    source: EvidenceSource,
    state: ProviderState,
    candidates: usize,
    selected: usize,
    deduplicated: usize,
    budget_omitted: usize,
    #[serde(skip_serializing_if = "is_zero")]
    filtered_unverifiable: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

struct ProviderResult {
    coverage: Coverage,
    items: VecDeque<Candidate>,
}

impl ProviderResult {
    fn new(source: EvidenceSource, result: Batch) -> Self {
        // Error text may contain local paths or query material. Only emit the
        // provider identity and a distinct unavailable state.
        let (state, items, revision, rejected) = match result {
            Ok((items, revision, rejected)) => (
                if !items.is_empty() {
                    ProviderState::Available
                } else if rejected > 0 {
                    ProviderState::Unverifiable
                } else {
                    ProviderState::NoMatch
                },
                items,
                revision,
                rejected,
            ),
            Err(_) => (ProviderState::Unavailable, Vec::new(), None, 0),
        };
        Self {
            coverage: Coverage {
                source,
                state,
                candidates: items.len() + rejected,
                selected: 0,
                deduplicated: 0,
                budget_omitted: 0,
                filtered_unverifiable: rejected,
                revision,
            },
            items: items.into(),
        }
    }
}

#[derive(Serialize)]
pub struct ContextEnvelope {
    schema: &'static str,
    workspace: String,
    head: Option<String>,
    intent: String,
    untrusted: bool,
    limit_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_tokens: Option<usize>,
    used_bytes: usize,
    providers: Vec<Coverage>,
    evidence: Vec<Candidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<review::ReviewScope>,
}

#[derive(Default, Serialize)]
struct CodeTrace {
    generated_files: usize,
    generated_intervals: usize,
    shortlisted_files: usize,
    ranked_lines: usize,
    materialized_lines: usize,
    materialized_intervals: usize,
    graph_intervals: usize,
}

fn evidence_trace_enabled() -> bool {
    std::env::var("MEMORA_TASK_EVIDENCE_TRACE").as_deref() == Ok("1")
}

fn write_trace(code: &Option<CodeTrace>, output: &ContextEnvelope, verification: &str) {
    use std::io::Write;
    let trace = json!({
        "schema": "memora.task-evidence-trace/v1",
        "code": code,
        "providers": output.providers.iter().map(|p| json!({
            "source":p.source,"state":p.state,"candidates":p.candidates,
            "selected":p.selected,"deduplicated":p.deduplicated,
            "budget_omitted":p.budget_omitted,"filtered_unverifiable":p.filtered_unverifiable,
        })).collect::<Vec<_>>(),
        "used_bytes": output.used_bytes,
        "verification": verification,
    });
    let _ = writeln!(std::io::stderr().lock(), "memora.task_evidence {trace}");
}

struct BudgetAllocator {
    bytes: usize,
    tokens: Option<usize>,
}

impl BudgetAllocator {
    fn new(bytes: usize, tokens: Option<usize>) -> Result<Self> {
        ensure!(
            (1024..=65536).contains(&bytes),
            "expected budget 1024..65536 bytes"
        );
        ensure!(
            tokens.is_none_or(|n| (512..=32768).contains(&n)),
            "expected budget_tokens 512..32768"
        );
        Ok(Self { bytes, tokens })
    }

    fn fits(&self, output: &mut ContextEnvelope) -> Result<bool> {
        loop {
            let wire = serde_json::to_string(output)?;
            if wire.len() == output.used_bytes {
                return Ok(wire.len() <= self.bytes
                    && self.tokens.is_none_or(|limit| token_count(&wire) <= limit));
            }
            output.used_bytes = wire.len();
        }
    }

    fn pack(&self, output: &mut ContextEnvelope, batches: &mut [ProviderResult]) -> Result<()> {
        let mut seen = HashSet::new();
        for batch in &mut *batches {
            let coverage = &mut batch.coverage;
            batch
                .items
                .retain(|candidate| seen.insert(candidate.reference.clone()));
            coverage.deduplicated =
                coverage.candidates - coverage.filtered_unverifiable - batch.items.len();
            coverage.budget_omitted = batch.items.len();
            output.providers.push(coverage.clone());
        }
        ensure!(self.fits(output)?, "task evidence metadata exceeds budget");
        // At most one candidate per source per round. This preserves each
        // provider's ranking without pretending raw source scores are comparable.
        while batches.iter().any(|batch| !batch.items.is_empty()) {
            for (index, batch) in batches.iter_mut().enumerate() {
                let Some(item) = batch.items.pop_front() else {
                    continue;
                };
                output.evidence.push(item);
                output.providers[index].selected += 1;
                output.providers[index].budget_omitted -= 1;
                if !self.fits(output)? {
                    output.evidence.pop();
                    output.providers[index].selected -= 1;
                    output.providers[index].budget_omitted += 1;
                }
            }
        }
        ensure!(self.fits(output)?, "task evidence exceeds budget");
        Ok(())
    }
}

fn digest(text: &str) -> String {
    format!("blake3:{}", blake3::hash(text.as_bytes()).to_hex())
}

fn source_current(root: &Path, node: &Node, allowed: &HashSet<String>) -> bool {
    if node.memory_id.is_some() || node.provenance.origin == Origin::Memory {
        // This route never emits memory nodes, regardless of review state.
        return false;
    }
    let Some(path) = node.path.as_deref().filter(|p| allowed.contains(*p)) else {
        return false;
    };
    let relative = Path::new(path);
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return false;
    }
    let file = root.join(relative);
    if file.canonicalize().ok().as_deref() != Some(file.as_path())
        || !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 4_194_304)
    {
        return false;
    }
    // These source families are compiled from raw text. Structured documents
    // that only carry a digest of extracted blocks are not asserted current.
    let raw_source = node.kind == NodeKind::CodeSymbol
        || node.provenance.source.starts_with("crate:")
        || node.provenance.source.starts_with("claim:")
        || relative
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
    if !raw_source {
        return false;
    }
    std::fs::read_to_string(file).is_ok_and(|text| {
        let hashed = blake3::hash(text.as_bytes()).to_hex();
        !memora_storage::sensitive(&text)
            && node.source_digest.rsplit(':').next() == Some(hashed.as_str())
    })
}

fn node_provenance(node: &Node) -> &'static str {
    match node.provenance.modality {
        Modality::Inferred | Modality::Hypothesis | Modality::Unknown => "needs_verification",
        _ if node.provenance.origin == Origin::ExplicitDeclaration => "declared",
        _ if node.memory_id.is_some() => "approved",
        _ => "extracted",
    }
}

type Batch = Result<(Vec<Candidate>, Option<String>, usize)>;

impl MemoraService {
    pub fn task_evidence(
        &self,
        request: TaskRequest<'_>,
        options: TaskEvidenceOptions<'_>,
        nav: &mut NavigationSession,
        now: i64,
        tokens: Option<usize>,
    ) -> Result<ContextEnvelope> {
        let plan = QueryPlan::new(&request, &options)?;
        let budget = BudgetAllocator::new(request.budget, tokens)?;
        let repo = GitRepo::open(self.project())?;
        let head = repo.head()?;
        if let Some(expected) = options.expected_head {
            ensure!(
                head.as_deref() == Some(expected),
                "stale task evidence: expected_head does not match HEAD"
            );
        }
        let engine = self.engine();
        let index = engine.code_index();
        let mut review = if let Some(base) = options.review_base {
            ensure!(
                [
                    EvidenceSource::Code,
                    EvidenceSource::History,
                    EvidenceSource::Knowledge
                ]
                .into_iter()
                .all(|source| plan.uses(source)),
                "review_base requires code, history and knowledge sources"
            );
            let head = options
                .expected_head
                .context("review_base requires expected_head")?;
            Some(review::ReviewPlan::prepare(&repo, &index, base, head)?)
        } else {
            None
        };
        // Only a caller who opted into both sources can use Domain IR to
        // contribute code candidates. Its failure must not stop lexical code.
        let mut forward = if review.is_none()
            && matches!(plan.intent, "what" | "should")
            && plan.uses(EvidenceSource::Code)
            && plan.uses(EvidenceSource::Knowledge)
            && let Some(head) = &head
        {
            (|| {
                let store = self.knowledge()?;
                if store.revision()? == 0 {
                    return Ok(forward::Forward::default());
                }
                let mut request = PackRequest::new(plan.q);
                request.include_memory = false;
                request.include_code = false;
                let nodes = engine.domain_matches(&request, now)?;
                forward::discover(&repo, &index, &store, head, nodes, now)
            })()
            .unwrap_or_default()
        } else {
            forward::Forward::default()
        };
        let mut pending = NavigationSession::default();
        let mut files = Vec::new();
        let mut symbols = Vec::new();
        let mut memory_versions = Vec::new();

        let trace_enabled = evidence_trace_enabled();
        let mut trace = None;
        let code: Batch = if plan.uses(EvidenceSource::Code) {
            (|| {
                let q = review.as_ref().map(|r| r.source_query(plan.q));
                let source = pending.prepare_source_task(
                    engine.code_index(),
                    q.as_deref().unwrap_or(plan.q),
                    plan.semantic,
                    |_, _| Ok(()),
                )?;
                ensure!(
                    source.head() == head.as_deref(),
                    "workspace changed during retrieval"
                );
                files.clone_from(&source.files);
                symbols.clone_from(&source.symbols);
                if let Some(review) = &review {
                    files.retain(|path| review.allowed_path(path));
                    symbols = review.symbols();
                }
                let selection = 0..source.lines().min(SOURCE_LINES);
                let page = source.page(selection.clone())?;
                let mut items = review
                    .as_mut()
                    .map(|r| r.code_items())
                    .unwrap_or_else(|| std::mem::take(&mut forward.code));
                if trace_enabled {
                    let (generated_files, generated_intervals, shortlisted_files, ranked_lines) =
                        source.source_counts();
                    trace = Some(CodeTrace {
                        generated_files,
                        generated_intervals,
                        shortlisted_files,
                        ranked_lines,
                        materialized_lines: selection.len(),
                        materialized_intervals: page.entries.iter().map(|f| f.ranges.len()).sum(),
                        graph_intervals: items.len(),
                    });
                }
                if review.is_none() {
                    for item in &items {
                        if !files.contains(&item.reference.record) {
                            files.push(item.reference.record.clone());
                        }
                        if let Some(symbol) = item.excerpt["symbol"].as_str()
                            && !symbols.iter().any(|s| s == symbol)
                        {
                            symbols.push(symbol.into());
                        }
                    }
                }
                for file in page.entries {
                    if review.as_ref().is_some_and(|r| !r.allowed_path(&file.path)) {
                        continue;
                    }
                    let kind = file.category();
                    for range in file.ranges {
                        items.push(Candidate {
                            reference: EvidenceRef {
                                provider: EvidenceSource::Code,
                                record: file.path.clone(),
                                revision: head.clone().unwrap_or_else(|| "unborn".into()),
                                digest: Some(digest(&range.text)),
                                anchor: Anchor::Lines {
                                    start: range.start,
                                    end: range.end,
                                },
                            },
                            kind: kind.into(),
                            provenance: "working_tree",
                            rank: items.len() + 1,
                            excerpt: json!(range.text),
                            handle: Some(range.handle),
                        });
                    }
                }
                for (i, item) in items.iter_mut().enumerate() {
                    item.rank = i + 1;
                }
                source.issue(&mut pending, selection)?;
                Ok((items, head.clone(), 0))
            })()
        } else {
            Ok((vec![], None, 0))
        };

        let code_available = code.is_ok();
        let mut code = Some(code);
        let mut batches = Vec::new();
        for source in &plan.sources {
            let result = match source {
                EvidenceSource::Code => code.take().expect("distinct providers"),
                EvidenceSource::History => (|| {
                    let Some(head) = &head else {
                        return Ok((vec![], None, 0));
                    };
                    let mut commits = index.lineage(head)?;
                    if plan.intent == "why" && plan.semantic {
                        index.rank_lineage(&mut commits, plan.q);
                    }
                    let mut items = review.as_ref().map(|r| r.history(head)).unwrap_or_default();
                    let lineage = task::history_hits(commits, plan.q, &files)
                        .into_iter()
                        .enumerate()
                        .map(|(rank, item)| {
                            let data = &item["history"];
                            let commit = data["commit"].as_str().context("missing commit")?;
                            Ok(Candidate {
                                reference: EvidenceRef {
                                    provider: *source,
                                    record: commit.into(),
                                    revision: commit.into(),
                                    digest: None,
                                    anchor: Anchor::Record,
                                },
                                kind: "commit".into(),
                                provenance: "git",
                                rank: rank + 1,
                                excerpt: data.clone(),
                                handle: None,
                            })
                        })
                        .collect::<Result<Vec<_>>>()?;
                    items.extend(lineage.into_iter().filter_map(|mut item| {
                        let Some(review) = &review else {
                            return Some(item);
                        };
                        let files = item.excerpt["files"].as_array_mut()?;
                        let before = files.len();
                        files
                            .retain(|f| f["path"].as_str().is_some_and(|p| review.allowed_path(p)));
                        if files.is_empty() {
                            return None;
                        }
                        if files.len() != before {
                            item.excerpt["partial"] = json!(true);
                        }
                        Some(item)
                    }));
                    for (i, item) in items.iter_mut().enumerate() {
                        item.rank = i + 1;
                    }
                    Ok((items, Some(head.clone()), 0))
                })(),
                EvidenceSource::ApprovedMemory => (|| {
                    crate::lifecycle::refresh(&self.store, now)?;
                    let mut query = ContextRequest::new(plan.q, budget.bytes);
                    query.files.clone_from(&files);
                    query.symbols.clone_from(&symbols);
                    let (recall, records) = engine.recall_with_sources(&query, now)?;
                    let mut items = Vec::new();
                    for record in records {
                        let Some(text) = recall.memory_content(record.id, &record.content) else {
                            continue;
                        };
                        if !self.matches_active(record.id, &record.content, now)? {
                            continue;
                        }
                        let ranges = recall.passages_for(record.id);
                        let revision = digest(&record.content);
                        items.push(Candidate {
                            reference: EvidenceRef {
                                provider: *source,
                                record: record.id.to_string(),
                                revision,
                                digest: None,
                                anchor: if ranges.is_empty() {
                                    Anchor::Record
                                } else {
                                    Anchor::Bytes {
                                        ranges: ranges.to_vec(),
                                    }
                                },
                            },
                            kind: "approved_memory".into(),
                            provenance: "approved",
                            rank: items.len() + 1,
                            excerpt: json!({"kind": record.kind, "content": text}),
                            handle: None,
                        });
                        memory_versions.push(record);
                    }
                    Ok((items, None, 0))
                })(),
                EvidenceSource::Knowledge => (|| {
                    let store = self.knowledge()?;
                    let revision = store.revision()?;
                    ensure!(revision > 0, "Domain IR index has not been built");
                    let allowed = repo.evidence_paths()?;
                    let mut query = PackRequest::new(plan.q);
                    query.include_code = plan.uses(EvidenceSource::Code);
                    // Memory records use the approved-memory provider; do not
                    // expose their content through the knowledge-only route.
                    query.include_memory = false;
                    query.symbols.clone_from(&symbols);
                    let (nodes, relations, mut rejected) = match &review {
                        Some(review) => review.knowledge(&repo, &store, now)?,
                        None => {
                            let mut nodes = std::mem::take(&mut forward.nodes);
                            for node in engine.domain_matches(&query, now)? {
                                if !nodes.iter().any(|existing| existing.id == node.id) {
                                    nodes.push(node);
                                }
                            }
                            // A failed Code provider cannot leave orphaned
                            // graph supplements under the knowledge source.
                            let edges = if code_available {
                                std::mem::take(&mut forward.relations)
                            } else {
                                vec![]
                            };
                            (nodes, edges, forward.filtered)
                        }
                    };
                    let mut items = Vec::new();
                    for node in nodes {
                        if !source_current(repo.root(), &node, &allowed)
                            || memora_storage::sensitive(&node.summary)
                        {
                            rejected += 1;
                            continue;
                        }
                        let provenance = node_provenance(&node);
                        items.push(Candidate {
                            reference: EvidenceRef {
                                provider: *source,
                                record: node.id.clone(),
                                revision: node.digest.clone(),
                                digest: Some(node.source_digest.clone()),
                                anchor: Anchor::Document {
                                    locator: node.provenance.source.clone(),
                                },
                            },
                            kind: node.kind.as_str().into(),
                            provenance,
                            rank: items.len() + 1,
                            excerpt: json!({"name":node.name, "statement":node.summary}),
                            handle: None,
                        });
                    }
                    items.extend(relations.into_iter().map(review::relation_candidate));
                    for (i, item) in items.iter_mut().enumerate() {
                        item.rank = i + 1;
                    }
                    Ok((items, Some(revision.to_string()), rejected))
                })(),
            };
            batches.push(ProviderResult::new(*source, result));
        }

        let mut output = ContextEnvelope {
            schema: "memora.task-evidence/v1",
            workspace: request.workspace.into(),
            head,
            intent: plan.intent.into(),
            untrusted: true,
            limit_bytes: budget.bytes,
            limit_tokens: budget.tokens,
            used_bytes: 0,
            providers: Vec::new(),
            evidence: Vec::new(),
            review: review.as_ref().map(|r| r.scope().clone()),
        };
        budget.pack(&mut output, &mut batches)?;
        // Revalidate only references that survived the final shared budget.
        let handles = output
            .evidence
            .iter()
            .filter_map(|item| item.handle.clone())
            .collect();
        let verified = (|| -> Result<Vec<i64>> {
            if !output.evidence.iter().all(|item| item.handle.is_none()) {
                pending.verify_task_files(self.project(), &handles)?;
            }
            let mut saved_memories = Vec::new();
            for candidate in &output.evidence {
                if candidate.reference.provider == EvidenceSource::ApprovedMemory {
                    let record = memory_versions
                        .iter()
                        .find(|m| m.id.to_string() == candidate.reference.record)
                        .context("missing memory version")?;
                    ensure!(
                        self.matches_active(record.id, &record.content, now)?,
                        "approved memory changed during retrieval"
                    );
                    saved_memories.push(record.id);
                }
            }
            if output
                .evidence
                .iter()
                .any(|item| item.reference.provider == EvidenceSource::Knowledge)
            {
                let store = self.knowledge()?;
                let allowed = repo.evidence_paths()?;
                for candidate in output
                    .evidence
                    .iter()
                    .filter(|item| item.reference.provider == EvidenceSource::Knowledge)
                {
                    if candidate.kind == "relation" {
                        review::verify_relation(
                            &repo,
                            &store,
                            candidate,
                            &allowed,
                            output.head.as_deref(),
                            now,
                        )?;
                        continue;
                    }
                    let node = store
                        .node_at(&candidate.reference.record, now)?
                        .filter(|node| node.provenance.review_state.eligible())
                        .context("Domain IR evidence changed during retrieval")?;
                    ensure!(
                        node.digest == candidate.reference.revision
                            && candidate.reference.digest.as_deref() == Some(&node.source_digest)
                            && source_current(repo.root(), &node, &allowed)
                            && (review.is_none()
                                || review::node_is_committed(
                                    &repo,
                                    &node,
                                    output.head.as_deref()
                                )?),
                        "Domain IR evidence changed during retrieval"
                    );
                }
            }
            if review.is_some() {
                let head = output.head.as_deref().context("missing review HEAD")?;
                for item in output.evidence.iter().filter(|item| item.handle.is_some()) {
                    ensure!(
                        review::verify_excerpt(&repo, head, item)?,
                        "review source does not match committed HEAD"
                    );
                }
                ensure!(
                    repo.tracked_checkout_clean()?,
                    "tracked checkout changed during review"
                );
            }
            for item in output
                .evidence
                .iter()
                .filter(|e| e.kind.starts_with("domain_linked_"))
            {
                let store = self.knowledge()?;
                let allowed = repo.evidence_paths()?;
                let support = forward
                    .support
                    .iter()
                    .find(|(key, _)| key == &item.reference)
                    .map(|(_, relation)| relation)
                    .context("missing evidence route")?;
                review::verify_relation(
                    &repo,
                    &store,
                    support,
                    &allowed,
                    output.head.as_deref(),
                    now,
                )?;
            }
            ensure!(
                repo.head()? == output.head,
                "workspace changed during retrieval"
            );
            Ok(saved_memories)
        })();
        if trace_enabled {
            write_trace(
                &trace,
                &output,
                if verified.is_ok() {
                    "passed"
                } else {
                    "rejected"
                },
            );
        }
        let saved_memories = verified?;
        nav.adopt_task(pending, &handles);
        for id in saved_memories {
            let _ = self.record_vitality(id, "memory.recall", output.head.as_deref(), plan.q, now);
        }
        Ok(output)
    }
}
