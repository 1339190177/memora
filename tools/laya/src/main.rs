//! One local R2 model, no repository access, prompt logging or network clients.
use anyhow::{Context, Result, ensure};
use laya_model::{DEFAULT_QUESTION_TEMPLATE, DeviceKind, LayaModel};
use serde::Deserialize;
use std::{
    io::Read,
    path::PathBuf,
    time::{Duration, Instant},
};
use tiny_http::{Method, Request, Response, Server};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    snapshot: String,
    query: String,
    states: Vec<String>,
}

fn predict(model: &LayaModel, req: &mut Request) -> Result<String> {
    ensure!(
        req.method() == &Method::Post
            && req.url() == "/score"
            && req
                .headers()
                .iter()
                .any(|h| h.field.equiv("X-Memora-Model") && h.value.as_str() == "laya-code-r2"),
        "invalid request"
    );
    let mut buf = Vec::new();
    req.as_reader().take(131073).read_to_end(&mut buf)?;
    ensure!(buf.len() <= 131072, "oversize");
    let batch: Batch = serde_json::from_slice(&buf)?;
    ensure!(
        batch.snapshot.len() == 64
            && (1..=12).contains(&batch.states.len())
            && (1..=4096).contains(&batch.query.len()),
        "invalid batch"
    );
    let question = DEFAULT_QUESTION_TEMPLATE.replace("{task}", &batch.query);
    let ids = batch
        .states
        .iter()
        .map(|s| model.sequences().encode_state(s, Some(128)))
        .collect::<Result<Vec<_>, _>>()?;
    let scores = model.noul_ids(
        &question,
        &ids,
        Some(Instant::now() + Duration::from_millis(800)),
    )?;
    ensure!(scores.len() == ids.len(), "incomplete");
    Ok(
        serde_json::json!({"model":"laya-code-r2","snapshot":batch.snapshot,"scores":scores})
            .to_string(),
    )
}

fn listen_port() -> Result<u16> {
    let port = match std::env::args_os().nth(2) {
        Some(value) => value
            .to_str()
            .context("invalid Laya port")?
            .parse()
            .context("invalid Laya port")?,
        None => match std::env::var("MEMORA_LAYA_PORT") {
            Ok(value) => value.parse().context("invalid MEMORA_LAYA_PORT")?,
            Err(_) => 18887,
        },
    };
    anyhow::ensure!(port != 0, "Laya port must be between 1 and 65535");
    Ok(port)
}

fn main() -> Result<()> {
    let dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("usage: memora-laya MODEL_DIR [PORT]")?,
    );
    let port = listen_port()?;
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("rl_agent_config.json"))?)?;
    ensure!(
        config["model_name"] == "laya-code-r2",
        "expected Laya Code R2"
    );
    let model = LayaModel::load(&dir, DeviceKind::Auto)?;
    let _ = model.noul(
        "Is this code relevant to sorting?",
        &["fn sort() {}".into()],
    )?;
    let server = Server::http(("127.0.0.1", port)).map_err(|e| anyhow::anyhow!("{e}"))?;
    eprintln!(
        "laya-code-r2 ready on 127.0.0.1:{port} ({:?})",
        model.device_kind()
    );
    for mut req in server.incoming_requests() {
        let reply = match predict(&model, &mut req) {
            Ok(json) => Response::from_string(json),
            Err(_) => Response::from_string("batch rejected").with_status_code(400),
        };
        let _ = req.respond(reply);
    }
    Ok(())
}
