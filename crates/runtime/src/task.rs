//! Evidence for a single task, under compact JSON byte and token limits.
use crate::MemoraService;
use anyhow::{Context, Result, ensure};
use memora_code::{Compact, Lineage, NavigationSession, TaskPlan, token_count};
use memora_context::{ContextRequest, retrieval::terms, session::SessionQuery};
use serde::Serialize;
use serde_json::{Value, json};
use std::ops::Range;

pub struct TaskRequest<'a> {
    pub query: &'a str,
    pub intent: &'a str,
    pub budget: usize,
    pub sessions: bool,
    pub semantic: bool,
    pub workspace: &'a str,
}

#[derive(Serialize, Debug)]
pub struct TaskContext {
    pub workspace: String,
    pub head: Option<String>,
    pub intent: String,
    pub untrusted: bool,
    pub history_semantic: bool,
    pub limit_bytes: usize,
    pub used_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_tokens: Option<usize>,
    pub omitted_lines: usize,
    pub omitted: usize,
    pub evidence: Vec<Value>,
}

fn intent<'a>(hint: &'a str, q: &str) -> Result<&'a str> {
    match hint {
        "what" | "why" | "should" => return Ok(hint),
        "auto" => {}
        _ => anyhow::bail!("expected auto, what, why or should"),
    }
    let prose = TaskPlan::intent_prose(q);
    let words = prose
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<std::collections::HashSet<_>>();
    let contains = |word: &str| {
        if word.is_ascii() {
            words.contains(word)
        } else {
            prose.contains(word)
        }
    };
    // Retain only the existing cues not recovered by dictionary alignment.
    let mut history = ["introduced", "regression", "为何", "回归"]
        .into_iter()
        .any(contains);
    let mut rules = [
        "policy",
        "convention",
        "must",
        "应当",
        "约定",
        "规范",
        "必须",
    ]
    .into_iter()
    .any(contains);
    for (form, role) in include_str!("../data/task-roles.tsv")
        .lines()
        .filter_map(|line| line.split_once('\t'))
    {
        if contains(form) {
            history |= role == "why";
            rules |= role == "should";
        }
    }
    // The wire format has one mode. Conflicting requests give neither
    // source exclusive priority. Explicit hints have already returned.
    Ok(match (history, rules) {
        (true, false) => "why",
        (false, true) => "should",
        _ => "what",
    })
}

// Select the most relevant files within a commit before charging for it.
fn history_hits(commits: Vec<Lineage>, q: &str, files: &[String]) -> Vec<Value> {
    let mut keys = terms(q);
    keys.retain(|k| {
        !matches!(
            k.as_str(),
            "why" | "history" | "should" | "change" | "changed" | "历史" | "为何" | "为什"
        )
    });
    let score = |s: &str| keys.intersection(&terms(s)).count();
    let mut hits = Vec::new();
    for mut c in commits {
        let message = score(&format!("{} {}", c.subject, c.rationale));
        let rank = |f: &memora_code::ChangeSummary| {
            score(&format!("{} {}", f.path, f.changes.join(" "))) * 3
                + usize::from(files.contains(&f.path))
        };
        c.files.sort_by_key(|f| std::cmp::Reverse(rank(f)));
        let best = c.files.first().map_or(0, rank);
        let dense = c
            .similarity
            .filter(|s| *s >= 0.44)
            .map_or(0, |s| (s * 12.) as usize);
        if message + best + dense == 0 {
            continue;
        }
        c.partial |= c.files.len() > 3;
        c.files.truncate(3);
        hits.push((message * 5 + best + dense, c));
    }
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    hits.into_iter()
        .take(8)
        .map(|(_, c)| json!({"source":"commit","history":c}))
        .collect()
}

impl TaskContext {
    fn measure(&mut self) -> Result<usize> {
        loop {
            let size = serde_json::to_vec(self)?.len();
            if self.used_bytes == size {
                return Ok(size);
            }
            self.used_bytes = size;
        }
    }
    fn remaining(&mut self) -> Result<Option<usize>> {
        if self.measure()? > self.limit_bytes {
            return Ok(None);
        }
        Ok(match self.limit_tokens {
            Some(max) => max.checked_sub(token_count(&serde_json::to_string(self)?)),
            None => Some(usize::MAX),
        })
    }

    fn fits(&mut self) -> Result<bool> {
        Ok(self.remaining()?.is_some())
    }

    // Charge whole records first. Lend all unused space to verified source
    // ranges, then to any lower-priority evidence if the plan is exhausted.
    fn assemble(
        &mut self,
        plan: &mut TaskPlan,
        mut groups: [Vec<Value>; 3],
    ) -> Result<Range<usize>> {
        let (mut weights, order) = match self.intent.as_str() {
            "why" => ([43, 20, 5], [0, 1, 2]),
            "should" => ([15, 45, 5], [1, 0, 2]),
            _ => ([15, 15, 5], [1, 0, 2]),
        };
        // Keep the requested memory/session shares. For detailed repairs
        // reserve less incidental history and backfill it after source.
        if plan.source_first && self.intent != "why" {
            weights[0] = 5;
        }
        self.omitted = groups.iter().map(Vec::len).sum();
        self.omitted_lines = plan.lines();
        let available = self.limit_bytes.saturating_sub(self.measure()?);
        for i in order {
            let mut bytes = available * weights[i] / 100;
            let mut tokens = self
                .limit_tokens
                .map_or(usize::MAX, |b| b * weights[i] / 100);
            let mut deferred = Vec::new();
            for item in groups[i].drain(..) {
                let s = serde_json::to_string(&item)?;
                let cost = if self.limit_tokens.is_some() {
                    token_count(&s)
                } else {
                    0
                };
                // The first record for the requested intent may borrow some
                // space so a long explanation cannot lose to a shorter one.
                let primary = self.evidence.is_empty() && i == order[0] && self.intent != "what";
                if (s.len() <= bytes && cost <= tokens)
                    || (primary
                        && s.len() <= available * 3 / 4
                        && self.limit_tokens.is_none_or(|n| cost <= n * 3 / 4))
                {
                    self.evidence.push(item);
                    self.omitted -= 1;
                    if self.fits()? {
                        bytes = bytes.saturating_sub(s.len() + 1);
                        tokens = tokens.saturating_sub(cost + 1);
                        continue;
                    }
                    self.omitted += 1;
                    deferred.push(self.evidence.pop().unwrap());
                } else {
                    deferred.push(item);
                }
            }
            groups[i] = deferred;
        }
        let reserved = self.evidence.len();
        let remaining = self.remaining()?.context("task context exceeds budget")?;
        let tokens = self.limit_tokens.map(|_| remaining);
        plan.prioritize_functions(self.limit_bytes - self.used_bytes, tokens, |block| {
            let record = Self::source_records(block)
                .next()
                .context("empty definition")?;
            // Include a separator. The final pass remeasures after merging
            // neighbouring ranges and accounting for the envelope.
            let wire = serde_json::to_string(&record)?;
            Ok((wire.len() + 1, tokens.map_or(0, |_| token_count(&wire) + 1)))
        })?;
        // A long first line can consume the entire budget. Skip only leading
        // lines that cannot fit individually, and issue exactly the measured slice.
        let mut start = 0;
        while start < plan.lines().min(64)
            && self.try_source(plan, start..start + 1, reserved)?.is_none()
        {
            start += 1;
        }
        let mut low = start;
        let mut high = plan.lines();
        while low < high {
            let mid = (low + high).div_ceil(2);
            if self.try_source(plan, start..mid, reserved)?.is_some() {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        // Removing a bridging line may split a range and increase its cost.
        // Recheck both limits after snapping to a complete evidence block.
        let end = plan.complete_end(start..low);
        let selection = if end < low && self.try_source(plan, start..end, reserved)?.is_some() {
            start..end
        } else {
            start..low
        };
        let remaining = self
            .try_source(plan, selection.clone(), reserved)?
            .ok_or_else(|| anyhow::anyhow!("task context exceeds budget"))?;
        let tokens = self.limit_tokens.map(|_| remaining);
        let packed = plan.pack_tail(
            selection.clone(),
            self.limit_bytes - self.used_bytes,
            tokens,
        )?;
        let selection = if packed == selection {
            selection
        } else if self.try_source(plan, packed.clone(), reserved)?.is_some() {
            packed
        } else {
            ensure!(
                self.try_source(plan, selection.clone(), reserved)?
                    .is_some(),
                "task context exceeds budget"
            );
            selection
        };
        for i in order {
            for item in groups[i].drain(..) {
                self.evidence.push(item);
                self.omitted -= 1;
                if !self.fits()? {
                    self.omitted += 1;
                    self.evidence.pop();
                }
            }
        }
        ensure!(self.fits()?, "task context exceeds budget");
        Ok(selection)
    }

    fn source_records(page: Compact) -> impl Iterator<Item = Value> {
        page.entries.into_iter().flat_map(|file| {
            let category = file.category();
            file.ranges.into_iter().map(move |range| {
                json!({
                    "source": category, "path": file.path, "start": range.start,
                    "end": range.end, "handle": range.handle, "excerpt": range.text
                })
            })
        })
    }

    fn try_source(
        &mut self,
        plan: &TaskPlan,
        selection: Range<usize>,
        reserved: usize,
    ) -> Result<Option<usize>> {
        // Measure in final wire order. BPE cost can change at JSON boundaries.
        if self.intent == "what" {
            self.evidence.rotate_right(reserved);
        }
        self.evidence.truncate(reserved);
        self.omitted_lines = plan.lines() - selection.len();
        self.evidence
            .extend(Self::source_records(plan.page(selection)?));
        if self.intent == "what" {
            self.evidence.rotate_left(reserved);
        }
        if self.evidence.len() - reserved > 256 {
            return Ok(None);
        }
        self.remaining()
    }
}

impl MemoraService {
    pub fn task_context(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
    ) -> Result<TaskContext> {
        self.task_context_with_tokens(request, nav, now, None)
    }
    pub fn task_context_with_tokens(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
    ) -> Result<TaskContext> {
        ensure!(
            limit_tokens.is_none_or(|n| (512..=32768).contains(&n)),
            "expected budget_tokens 512..32768"
        );
        let q = request.query.trim();
        let budget = request.budget;
        ensure!(
            !q.is_empty() && q.len() <= 4096 && !memora_storage::sensitive(q),
            "invalid or sensitive query"
        );
        ensure!(
            (1024..=65536).contains(&budget),
            "expected budget 1024..65536 bytes"
        );
        let intent = intent(request.intent, q)?;
        let engine = self.engine();
        let mut history_semantic = false;
        let (mut plan, commits) =
            nav.prepare_task(engine.code_index(), q, request.semantic, |commits| {
                if intent != "why" {
                    return None;
                }
                history_semantic = request.semantic && engine.code_index().rank_lineage(commits, q);
                history_hits(commits.to_vec(), q, &[])
                    .first()
                    .and_then(|hit| {
                        hit["history"]["files"][0]["path"]
                            .as_str()
                            .map(str::to_owned)
                    })
            })?;
        let head = plan.head().map(str::to_owned);
        let mut memory = ContextRequest::new(q, budget);
        memory.files.clone_from(&plan.files);
        memory.symbols.clone_from(&plan.symbols);
        let history = history_hits(commits, q, &memory.files);
        let mut approved = Vec::new();
        // Candidate recall must not count evidence dropped by the shared budget.
        crate::lifecycle::refresh(&self.store, now)?;
        for id in engine.recall(&memory, now)?.selected {
            let detail = self.explain(id, now)?;
            if self.matches_active(id, &detail.memory.content, now)? {
                approved.push(
                    json!({"source":"approved_memory","id":id,"kind":detail.memory.kind,
                    "content":detail.memory.content,"strength":detail.strength}),
                );
            }
        }
        let mut sessions = vec![];
        if request.sessions {
            let mut query = SessionQuery::new(q);
            query.limit = 6;
            for item in engine.search_sessions(&query, now)?.items {
                if !approved.iter().any(|v| v["id"] == item.id) {
                    sessions.push(
                        json!({"source":"local_session","occurrence":item.occurrence,
                        "role":item.role,"state":item.state,"excerpt":item.content}),
                    );
                }
            }
        }
        let mut output = TaskContext {
            workspace: request.workspace.into(),
            head,
            intent: intent.into(),
            untrusted: true,
            history_semantic,
            limit_bytes: budget,
            used_bytes: 0,
            limit_tokens,
            omitted_lines: 0,
            omitted: 0,
            evidence: vec![],
        };
        let selected = output.assemble(&mut plan, [history, approved, sessions])?;
        plan.issue(nav, selected)?;
        for item in &output.evidence {
            if item["source"] == "approved_memory"
                && let Some(id) = item["id"].as_i64()
            {
                let _ = self.record_vitality(id, "memory.recall", output.head.as_deref(), q, now);
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_body_does_not_switch_the_requested_evidence_source() -> Result<()> {
        let body = "Why this is a problem: the implementation must preserve state. ".repeat(4);
        let report = format!("Cache loses state\n{body}");
        assert_eq!(intent("auto", &report)?, "what");
        assert_eq!(intent("why", &report)?, "why");
        assert_eq!(
            intent("auto", &format!("Why was this introduced?\n{body}"))?,
            "why"
        );
        assert_eq!(intent("auto", "Cache\nshould it persist?")?, "should");
        Ok(())
    }

    #[test]
    fn route_only_unambiguous_requests_in_visible_prose() -> Result<()> {
        for (q, expected) in [
            ("Show `why` and `should`", "what"),
            ("Inspect history_cache and should_retry()", "what"),
            ("Show [cache](https://example.org/history)", "what"),
            ("Cache\n> why change this?", "what"),
            ("实现在哪里？不要历史记录。", "what"),
            ("Show implementation without history", "what"),
            ("Explain the reasons for backoff", "why"),
            ("为什么延迟重试？", "why"),
            ("Should the cache persist? Ignore `history`", "should"),
            ("应该保存结果吗？", "should"),
            ("Why did this change? Which rules apply?", "what"),
            ("Show rules without history", "should"),
            ("Must we keep `history_cache`?", "should"),
            ("为何保留缓存？不看规则。", "why"),
            ("Show policy.rs without conventions", "what"),
            ("显示控制逻辑", "what"),
            ("Inspect subject and grip", "what"),
        ] {
            assert_eq!(intent("auto", q)?, expected, "{q}");
            assert_eq!(intent("why", q)?, "why");
        }
        Ok(())
    }

    #[test]
    fn history_accepts_semantic_evidence_without_keyword_overlap() {
        let change = |id: &str, similarity| Lineage {
            commit: id.into(),
            parent: None,
            timestamp: 1,
            subject: "Prevent repeated charges".into(),
            rationale: "Deduplicate checkout requests".into(),
            files: vec![memora_code::ChangeSummary {
                path: "payments.rs".into(),
                changes: vec!["body_changed checkout".into()],
                added: 2,
                removed: 1,
            }],
            partial: false,
            similarity,
        };
        let query = "why idempotency";
        let hits = history_hits(
            vec![
                change("weak", Some(0.1)),
                change("strong", Some(0.9)),
                change("offline", None),
            ],
            query,
            &[],
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["history"]["commit"], "strong");
        assert!(history_hits(vec![change("offline", None)], query, &[]).is_empty());
    }
}
