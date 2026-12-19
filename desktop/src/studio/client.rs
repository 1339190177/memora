//! Loopback HTTP contract between `desktop/` and the Memora workbench.
//!
//! `desktop/` is excluded from the root workspace. It depends on the `memora`
//! crate with `web` and `cli` enabled, starts `memora::web::Workbench` in-process,
//! and uses this client for every review, search, and lab operation. The browser
//! workbench and any other local host must speak the same contract:
//!
//! - Origin is `http://127.0.0.1:<port>` from the printed workbench URL.
//! - The session key is the URL fragment. Send it as `X-Memora`.
//! - `POST /api` with a JSON object `{ "op": "...", ... }` matching
//!   `memora_runtime::Command`.
//! - Headers: `Host`, `Origin`, `X-Memora`, and `X-Memora-Project` (workspace
//!   scope id).
//! - HTTP 200 returns the command JSON. HTTP 403 is `{ "error": "Access denied" }`.
//!   HTTP 422 is `{ "error": "<message>" }`.
//!
//! MCP clients use stdio (`memora mcp` or the desktop `mcp` subcommand) and do
//! not call this API. Rust embedders can use `Center` or `MemoraService`
//! directly. This module does not open SQLite or depend on GPUI.
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn endpoint(origin: &str) -> Result<(String, String), String> {
    let origin = origin.trim().trim_end_matches('/');
    let host = origin.strip_prefix("http://").ok_or("本地工作台地址无效")?;
    if host.is_empty() || host.contains('/') {
        return Err("本地工作台地址无效".into());
    }
    Ok((host.to_string(), origin.to_string()))
}

pub fn post(origin: &str, key: &str, project: i64, body: &Value) -> Result<Value, String> {
    let (host, origin) = endpoint(origin)?;
    let payload = body.to_string();
    let mut stream = TcpStream::connect(&host).map_err(|_| "无法连接本地工作台".to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(60))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let request = format!(
        "POST /api HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nX-Memora: {key}\r\nX-Memora-Project: {project}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    let raw = String::from_utf8_lossy(&raw);
    let (head, body) = raw.split_once("\r\n\r\n").ok_or("工作台没有返回内容")?;
    let status = head
        .split_whitespace()
        .nth(1)
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    decode(status, body.trim())
}

pub fn decode(status: u16, body: &str) -> Result<Value, String> {
    if status == 403 {
        return Err("请使用当前 Memora 窗口提供的本地链接重新打开。".into());
    }
    let value: Value =
        serde_json::from_str(body).map_err(|_| "工作台返回的内容无法读取".to_string())?;
    if status == 200 {
        return Ok(value);
    }
    let message = value["error"].as_str().unwrap_or("无法读取本地数据");
    Err(if message == "no searchable words" {
        "请输入文字或数字作为关键词。".into()
    } else {
        message.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_errors_use_the_browser_wording() {
        let denied = decode(403, r#"{"error":"Access denied"}"#).unwrap_err();
        assert!(denied.contains("本地链接"));
        let words = decode(422, r#"{"error":"no searchable words"}"#).unwrap_err();
        assert!(words.contains("关键词"));
        assert!(
            decode(200, r#"{"ok":true}"#).unwrap()["ok"]
                .as_bool()
                .unwrap()
        );
    }

    #[test]
    fn workbench_url_keeps_host_and_origin() {
        let (host, origin) = endpoint("http://127.0.0.1:56393/").unwrap();
        assert_eq!(host, "127.0.0.1:56393");
        assert_eq!(origin, "http://127.0.0.1:56393");
    }
}
