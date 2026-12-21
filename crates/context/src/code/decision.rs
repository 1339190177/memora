//! Local System 1 driver. The scorer sees only this query and validated code.
//! No generated locations, history or remote providers.
use super::{CodeContext, CodeOptions, ContextEngine, Hit, Ranking, RerankPolicy};
use anyhow::{Result, ensure};
use memora_decision::{Decision, DecisionLoop, FRONTIER, WINDOW};
use memora_memory::{embedding, models::Settings, sensitive};
use serde::Deserialize;
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(900);

#[derive(Deserialize)]
struct Prediction {
    model: String,
    snapshot: String,
    scores: Vec<f32>,
}
impl Prediction {
    fn validate(self, expected: &str, n: usize) -> Result<Vec<f32>> {
        ensure!(
            self.model == "laya-code-r2"
                && self.snapshot == expected
                && self.scores.len() == n
                && self.scores.iter().all(|p| (0.0..=1.0).contains(p)),
            "invalid decision response"
        );
        Ok(self.scores)
    }
}

fn states(hits: &[Hit]) -> Vec<String> {
    hits.iter()
        .map(|h| {
            format!(
                "file: {} (lines {}-{})\n{}",
                h.location.path, h.snippet_start, h.snippet_end, h.snippet
            )
        })
        .collect()
}

fn predict(port: u16, query: &str, states: &[String], deadline: Instant) -> Result<Vec<f32>> {
    let snapshot = blake3::hash(&serde_json::to_vec(&(query, states))?)
        .to_hex()
        .to_string();
    let left = deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| anyhow::anyhow!("budget"))?;
    let response: Prediction = embedding::client_with_timeout(left).post_json_header(
        &memora_model::loopback_url(port, "/score"),
        serde_json::json!({"snapshot":snapshot,"query":query,"states":states}),
        ("X-Memora-Model", "laya-code-r2"),
        8192,
    )?;
    ensure!(Instant::now() < deadline, "late response");
    response.validate(&snapshot, states.len())
}

impl ContextEngine<'_> {
    pub(super) fn code_decision(
        &self,
        query: &str,
        mut options: CodeOptions,
        now: i64,
        policy: RerankPolicy,
    ) -> Result<CodeContext> {
        let limit = options.limit;
        options.limit = limit.max(WINDOW);
        let expand = options.expand && policy == RerankPolicy::Gar;
        let index = self.code_index().with_modules(options.modules);
        let mut result = self.code_with_options(query, options, now)?;
        let r = &mut result.results;
        let n = r.hits.len().min(WINDOW);
        let query = query.trim();
        let initial_batch = states(&r.hits[..n]);
        let status = if n < 2 || r.literal_only {
            Ranking::Insufficient
        } else if r.hits[0].location.name.rsplit("::").next() == Some(query)
            || r.hits[0].location.name == query
        {
            Ranking::Exact
        } else if sensitive(query) || initial_batch.iter().any(|s| sensitive(s)) {
            Ranking::Sensitive
        } else {
            let mut policy = DecisionLoop::new(expand);
            let start = Instant::now();
            let deadline = start + BUDGET;
            let mut steps = 1;
            let mut extra = Vec::new();
            let mut outcome = "ordered";
            let laya = Settings::read(self.db)
                .map(|settings| settings.laya)
                .unwrap_or(memora_model::DEFAULT_LAYA_PORT);
            let initial = predict(laya, query, &initial_batch, deadline);
            let mut model_ms = start.elapsed().as_millis();
            let mut decision = match initial {
                Ok(scores) => policy.observe(&scores),
                Err(_) => {
                    outcome = "unavailable";
                    Decision::Keep
                }
            };
            if let Decision::Expand(seeds) = decision {
                let neighbors = index.frontier(r, &seeds, FRONTIER)?;
                let batch = states(&neighbors);
                if batch.is_empty() || batch.iter().any(|s| sensitive(s)) {
                    outcome = if batch.is_empty() {
                        "no_progress"
                    } else {
                        "sensitive_neighbor"
                    };
                    decision = policy.no_progress();
                } else {
                    let next = Instant::now();
                    steps += 1;
                    decision = match predict(laya, query, &batch, deadline) {
                        Ok(scores) => {
                            extra = neighbors;
                            policy.observe(&scores)
                        }
                        Err(_) => {
                            outcome = "incomplete";
                            Decision::Keep
                        }
                    };
                    model_ms += next.elapsed().as_millis();
                }
            }
            index.recheck_results(r)?;
            let graph = extra.len();
            if let Decision::Order(order) = decision {
                let mut pool = r.hits.drain(..n).chain(extra).map(Some).collect::<Vec<_>>();
                let ranked = order.into_iter().map(|i| pool[i].take().unwrap());
                r.hits.splice(0..0, ranked);
            } else if outcome == "ordered" {
                outcome = "uncertain";
            }
            Ranking::Decision {
                candidates: n,
                graph,
                steps,
                outcome,
                model_ms,
            }
        };
        result.rerank = Some(status);
        r.hits.truncate(limit);
        Ok(result)
    }
}

#[test]
fn rejects_stale_or_partial_predictions() {
    for (id, scores) in [
        ("stale", vec![0.5]),
        ("ok", vec![]),
        ("ok", vec![1.1]),
        ("ok", vec![f32::NAN]),
    ] {
        assert!(
            Prediction {
                model: "laya-code-r2".into(),
                snapshot: id.into(),
                scores
            }
            .validate("ok", 1)
            .is_err()
        );
    }
}
