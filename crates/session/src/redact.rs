use crate::model::SessionDocument;
use memora_storage::sensitive;

pub fn redact_text(value: &str) -> (String, bool) {
    if !session_sensitive(value) {
        return (value.to_string(), false);
    }
    let mut out = String::with_capacity(value.len());
    let mut redacted = false;
    for line in value.split_inclusive('\n') {
        if session_sensitive(line) {
            out.push_str("[redacted]\n");
            redacted = true;
        } else {
            out.push_str(line);
        }
    }
    if redacted && !value.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    (out, redacted)
}

pub fn redact_json(value: &serde_json::Value) -> (serde_json::Value, bool) {
    match value {
        serde_json::Value::String(text) => {
            let (text, redacted) = redact_text(text);
            (serde_json::Value::String(text), redacted)
        }
        serde_json::Value::Array(items) => {
            let mut redacted = false;
            let items = items
                .iter()
                .map(|item| {
                    let (item, hit) = redact_json(item);
                    redacted |= hit;
                    item
                })
                .collect();
            (serde_json::Value::Array(items), redacted)
        }
        serde_json::Value::Object(map) => {
            let mut redacted = false;
            let mut next = serde_json::Map::new();
            for (key, item) in map {
                if secret_key(key) {
                    next.insert(key.clone(), serde_json::Value::String("[redacted]".into()));
                    redacted = true;
                    continue;
                }
                let (item, hit) = redact_json(item);
                redacted |= hit;
                next.insert(key.clone(), item);
            }
            (serde_json::Value::Object(next), redacted)
        }
        other => (other.clone(), false),
    }
}

pub fn redact_session(session: &mut SessionDocument) -> bool {
    let mut hit = false;
    hit |= redact_opt(&mut session.header.title);
    hit |= redact_opt(&mut session.header.native_session_id);
    hit |= redact_opt(&mut session.header.product);
    hit |= redact_opt(&mut session.header.model);
    hit |= redact_opt(&mut session.header.workspace.branch);
    for warning in &mut session.header.warnings {
        let (text, redacted) = redact_text(warning);
        if redacted {
            *warning = text;
            hit = true;
        }
    }
    for item in &mut session.items {
        hit |= redact_opt(&mut item.text);
        hit |= redact_opt(&mut item.name);
        hit |= redact_opt(&mut item.call_id);
        hit |= redact_opt(&mut item.model);
        if let Some(input) = &mut item.input {
            let (value, redacted) = redact_json(input);
            if redacted {
                *input = value;
                hit = true;
            }
        }
    }
    hit
}

fn redact_opt(value: &mut Option<String>) -> bool {
    let Some(text) = value else {
        return false;
    };
    let (redacted_text, redacted) = redact_text(text);
    if redacted {
        *text = redacted_text;
    }
    redacted
}

fn session_sensitive(value: &str) -> bool {
    if sensitive(value) {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    [
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "authorization: basic ",
        "aws_secret_access_key",
        "\"password\"",
        "'password'",
        "password:",
        "password=",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn secret_key(key: &str) -> bool {
    if session_sensitive(key) {
        return true;
    }
    matches!(
        key.to_ascii_lowercase().as_str(),
        "password"
            | "passwd"
            | "secret"
            | "token"
            | "api_key"
            | "apikey"
            | "authorization"
            | "aws_secret_access_key"
            | "aws_access_key_id"
    )
}
