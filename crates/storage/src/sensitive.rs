pub const CREDENTIAL_KEYS: [&str; 2] = ["password", "api_key"];

/// Detect likely secrets before indexing, embedding, or returning source text.
pub fn sensitive(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    [
        "private key-----",
        "authorization: bearer ",
        "ghp_",
        "github_pat_",
        "sk-proj-",
        "akia",
        "xoxb-",
    ]
    .iter()
    .any(|needle| s.contains(needle))
        || CREDENTIAL_KEYS.iter().any(|key| {
            s.match_indices(key)
                .any(|(i, _)| s[i + key.len()..].starts_with('='))
        })
}
