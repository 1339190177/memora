//! Provider-native session identity. File names and worktree paths are never
//! treated as a stable SessionRef.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionProvider {
    ClaudeCode,
    Codex,
    Cursor,
    Opencode,
    Gemini,
    Other,
}

impl SessionProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Opencode => "opencode",
            Self::Gemini => "gemini",
            Self::Other => "other",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude_code" | "claude-code" => Self::ClaudeCode,
            "codex" => Self::Codex,
            "cursor" => Self::Cursor,
            "opencode" | "open_code" => Self::Opencode,
            "gemini" => Self::Gemini,
            _ => Self::Other,
        }
    }

    pub fn compatible_with_actor(self, actor: &str) -> bool {
        let actor = actor.trim().to_ascii_lowercase();
        match self {
            Self::ClaudeCode => matches!(actor.as_str(), "claude" | "claude_code" | "claude-code"),
            Self::Codex => actor == "codex",
            Self::Cursor => actor == "cursor",
            Self::Opencode => matches!(actor.as_str(), "opencode" | "open_code"),
            Self::Gemini => actor == "gemini",
            Self::Other => true,
        }
    }
}

/// Extract a provider-native session id from an imported occurrence name.
///
/// The imported name is the opaque session label already stored with evidence.
/// Absolute paths are rejected by the caller before this adapter runs.
pub fn native_id_from_imported(provider: SessionProvider, imported: &str) -> Option<String> {
    let name = imported.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return None;
    }
    match provider {
        SessionProvider::ClaudeCode | SessionProvider::Cursor | SessionProvider::Gemini => {
            uuid_stem(name)
        }
        SessionProvider::Codex => codex_native_id(name),
        SessionProvider::Opencode => opencode_native_id(name),
        SessionProvider::Other => None,
    }
}

pub fn imported_session_token(agent: &str, session_name: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(agent.trim().as_bytes());
    hasher.update(b"\0");
    hasher.update(session_name.trim().as_bytes());
    format!("imp_{}", &hasher.finalize().to_hex()[..24])
}

fn uuid_stem(name: &str) -> Option<String> {
    let stem = name
        .strip_suffix(".jsonl")
        .or_else(|| name.strip_suffix(".json"))
        .or_else(|| name.strip_suffix(".txt"))
        .unwrap_or(name);
    looks_like_uuid(stem).then(|| stem.to_ascii_lowercase())
}

fn codex_native_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl").unwrap_or(name);
    if let Some(rest) = stem.strip_prefix("rollout-") {
        // rollout-YYYY-MM-DDTHH-MM-SS-<uuid>
        if let Some(uuid) = rest.rsplit_once('-').and_then(|(_, tail)| {
            if looks_like_uuid(tail) {
                Some(tail)
            } else {
                None
            }
        }) {
            return Some(uuid.to_ascii_lowercase());
        }
        // The UUID itself contains hyphens; take the last 36 chars when present.
        if rest.len() >= 36 {
            let tail = &rest[rest.len() - 36..];
            if looks_like_uuid(tail) {
                return Some(tail.to_ascii_lowercase());
            }
        }
    }
    uuid_stem(name)
}

fn opencode_native_id(name: &str) -> Option<String> {
    let token = name.split(':').next().unwrap_or(name).trim();
    if token.is_empty() || token.contains('/') {
        return None;
    }
    Some(token.to_string())
}

fn looks_like_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapters_extract_native_ids_without_guessing_from_paths() {
        assert_eq!(
            native_id_from_imported(
                SessionProvider::ClaudeCode,
                "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee.jsonl"
            )
            .as_deref(),
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
        assert_eq!(
            native_id_from_imported(
                SessionProvider::Codex,
                "rollout-2026-12-19T04-00-00-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee.jsonl"
            )
            .as_deref(),
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
        assert_eq!(
            native_id_from_imported(SessionProvider::Cursor, "session.jsonl"),
            None
        );
        assert_eq!(
            native_id_from_imported(SessionProvider::Opencode, "ses_123:part"),
            Some("ses_123".into())
        );
        assert_eq!(
            native_id_from_imported(SessionProvider::ClaudeCode, "/tmp/secret.jsonl"),
            None
        );
        assert_eq!(
            native_id_from_imported(SessionProvider::Other, "latest.jsonl"),
            None
        );
    }

    #[test]
    fn parallel_sessions_keep_distinct_native_ids() {
        let first = native_id_from_imported(
            SessionProvider::ClaudeCode,
            "11111111-1111-1111-1111-111111111111.jsonl",
        );
        let second = native_id_from_imported(
            SessionProvider::ClaudeCode,
            "22222222-2222-2222-2222-222222222222.jsonl",
        );
        assert_ne!(first, second);
        assert_ne!(
            imported_session_token("claude", "11111111-1111-1111-1111-111111111111.jsonl"),
            imported_session_token("claude", "22222222-2222-2222-2222-222222222222.jsonl")
        );
    }
}
