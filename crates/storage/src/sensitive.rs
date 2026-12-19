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
        "password=",
        "api_key=",
        "xoxb-",
    ]
    .iter()
    .any(|needle| s.contains(needle))
}
