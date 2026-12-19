//! Explicit hosted CLI mode only. The web workbench and MCP never call TypeSafe.
use crate::{
    ContextEngine,
    code::{CodeOptions, Hit},
    runtime::CliTranslation,
};
use anyhow::{Context, Result, ensure};
use memora_decision::{Decision, DecisionLoop, WINDOW};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

fn secret(s: &str) -> bool {
    crate::sensitive(s) || s.to_ascii_lowercase().contains("apikey_")
}

fn key() -> Option<String> {
    let path = Path::new(".env");
    let k = std::env::var("TYPESAFE_API_KEY").ok().or_else(|| {
        if path.is_symlink() || !path.is_file() || path.metadata().ok()?.len() > 65536 {
            return None;
        }
        fs::read_to_string(path)
            .ok()?
            .lines()
            .filter_map(|s| s.split_once('='))
            .find_map(|(n, v)| (n.trim() == "TYPESAFE_API_KEY").then(|| v.trim().to_owned()))
    })?;
    (!k.is_empty() && k.bytes().all(|b| b.is_ascii_graphic())).then_some(k)
}

fn payload(query: &str, english: Option<&str>, hits: &[Hit]) -> Option<Value> {
    if secret(query) || english.is_some_and(secret) || hits.is_empty() || hits.len() > WINDOW {
        return None;
    }
    let mut docs = json!({});
    let mut questions = json!({});
    for (i, h) in hits.iter().enumerate() {
        if secret(&h.location.path) || secret(&h.snippet) {
            return None;
        }
        let id = format!("C{}", i + 1);
        docs[&id] = json!(format!(
            "file: {} (lines {}-{})\n{}",
            h.location.path,
            h.snippet_start,
            h.snippet_end,
            h.snippet.chars().take(512).collect::<String>()
        ));
        questions[&id] = json!({"type":"noul","instructions":format!("Does candidate {id} directly implement the behavior in the query? Judge its code, not just matching keywords or callers.")});
    }
    let mut state = json!({"query":query,"candidates":docs});
    if let Some(text) = english {
        state["english_hint"] = json!(text)
    }
    Some(json!({"model":"jev-latest","state":state,"questions":questions}))
}

fn parse(response: &Value, n: usize) -> Result<Vec<f32>> {
    ensure!(
        response["model"]
            .as_str()
            .is_some_and(|s| s.starts_with("jev-"))
            && response["answers"]
                .as_object()
                .is_some_and(|a| a.len() == n),
        "unexpected Jev response"
    );
    (1..=n)
        .map(|i| {
            let a = &response["answers"][format!("C{i}")];
            ensure!(a["type"] == "noul", "wrong type");
            let p = a["noul"]
                .as_f64()
                .filter(|p| (0.0..=1.0).contains(p))
                .context("invalid probability")?;
            Ok(p as f32)
        })
        .collect()
}

pub fn search(
    engine: &ContextEngine<'_>,
    query: &str,
    mut options: CodeOptions,
    now: i64,
    hosted: bool,
) -> Result<Value> {
    ensure!(
        !options.history && options.semantic && (1..=50).contains(&options.limit),
        "bilingual and Jev modes require code-only hybrid search"
    );
    let q = query.trim();
    let limit = options.limit;
    let index = engine
        .code_index()
        .with_expansion(options.expand)
        .with_modules(options.modules);
    let mt = (!secret(q)).then(|| CliTranslation::start(q)).flatten();
    options.limit = limit.max(WINDOW * 2);
    let mut result = engine.code_with_options(q, options, now)?;
    let initial = &result.results.hits;
    let exact = initial
        .first()
        .is_some_and(|h| h.location.name == q || h.location.name.rsplit("::").next() == Some(q));
    let local_only = exact || result.results.literal_only || secret(q);
    let mut translated = None;
    if !local_only
        && let Some(text) = mt
            .and_then(CliTranslation::finish)
            .filter(|v| !secret(v) && v != q)
    {
        let english = index.search(&text, WINDOW * 2, false, &[])?;
        if !english.hits.is_empty() && !english.literal_only {
            result.results = index.bilingual(result.results, english, limit.max(WINDOW * 2))?;
            translated = Some(text);
        }
    }
    let r = &mut result.results;
    let n = r.hits.len().min(WINDOW);
    let mut calls = 0;
    let mut expanded = 0;
    let mut api_ms = 0;
    let mut model = None;
    let mut input_tokens = 0;
    let mut outcome = if exact {
        "exact"
    } else if secret(q) {
        "sensitive"
    } else if local_only || n < 2 {
        "insufficient"
    } else if !hosted {
        "local"
    } else if crate::code::clear_lead(&r.hits[..n]).is_some() {
        "confident"
    } else {
        "score"
    };
    if outcome == "score" {
        let key = key()
            .context("Set TYPESAFE_API_KEY in .env or the process environment for --rerank=jev")?;
        // Keep the optional hosted client separate from the loopback model client.
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(4)))
            .build()
            .new_agent();
        let start = Instant::now();
        let mut policy = DecisionLoop::noul();
        let mut decision = Decision::Keep;
        for offset in [0, n] {
            let batch = &r.hits[offset..(offset + WINDOW).min(r.hits.len())];
            if batch.is_empty() {
                decision = policy.no_progress();
                outcome = "no_progress";
                break;
            }
            let Some(body) = payload(q, translated.as_deref(), batch) else {
                outcome = "sensitive";
                break;
            };
            let Some(left) = Duration::from_secs(4).checked_sub(start.elapsed()) else {
                outcome = "timeout";
                break;
            };
            calls += 1;
            let before = Instant::now();
            let response: Result<Value> = (|| {
                Ok(agent
                    .post("https://api.typesafe.ai/v1/systemone")
                    .header("Authorization", format!("Bearer {key}"))
                    .config()
                    .timeout_global(Some(left))
                    .build()
                    .send_json(body)?
                    .body_mut()
                    .with_config()
                    .limit(65536)
                    .read_json()?)
            })();
            api_ms += before.elapsed().as_millis();
            let Ok(reply) = response else {
                outcome = "unavailable";
                break;
            };
            let Ok(scores) = parse(&reply, batch.len()) else {
                outcome = "invalid";
                break;
            };
            if model.as_ref().is_some_and(|m| m != &reply["model"]) {
                outcome = "model_changed";
                break;
            }
            model = Some(reply["model"].clone());
            input_tokens += reply["usage"]["input_tokens"].as_u64().unwrap_or_default();
            if offset > 0 {
                expanded = batch.len()
            }
            decision = policy.observe(&scores);
            match decision {
                Decision::Expand(_) => {
                    index.recheck_results(r)?;
                }
                Decision::Keep => {
                    outcome = "uncertain";
                    break;
                }
                Decision::Order(_) => {
                    outcome = if offset > 0 { "expanded" } else { "reranked" };
                    break;
                }
            }
        }
        index.recheck_results(r)?;
        if let Decision::Order(order) = decision {
            let mut pool = r.hits.drain(..order.len()).map(Some).collect::<Vec<_>>();
            r.hits
                .splice(0..0, order.into_iter().map(|i| pool[i].take().unwrap()));
        }
    }
    r.hits.truncate(limit);
    let mut data = serde_json::to_value(result)?;
    data["rerank"] = json!({"status":outcome,"translated":translated.is_some(),"calls":calls,"expanded":expanded,"api_ms":api_ms,"model":model,"input_tokens":input_tokens});
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probabilities_must_match_the_entire_batch_in_candidate_order() {
        let reply = json!({"model":"jev-test","answers":{
            "C2":{"type":"noul","noul":0.8},
            "C1":{"type":"noul","noul":0.1}
        }});
        assert_eq!(parse(&reply, 2).unwrap(), vec![0.1, 0.8]);
        assert!(parse(&reply, 1).is_err());
        assert!(parse(&reply, 3).is_err());
        for invalid in [json!(null), json!("0.5"), json!(1.01), json!(-0.1)] {
            let mut changed = reply.clone();
            changed["answers"]["C1"]["noul"] = invalid;
            assert!(parse(&changed, 2).is_err());
        }
        let mut changed = reply.clone();
        changed["answers"]["C2"]["type"] = json!("choice");
        assert!(parse(&changed, 2).is_err());
        let mut changed = reply;
        changed["model"] = json!("different");
        assert!(parse(&changed, 2).is_err());
    }

    #[test]
    fn skip_sensitive_inputs() {
        assert!(secret("TYPESAFE_API_KEY=example"));
        assert!(secret("const key = 'APIKEY_example'"));
        assert!(!secret("look up the definition of a function"));
    }
}
