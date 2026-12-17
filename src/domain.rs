use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum, schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Episodic,
    Semantic,
    Procedural,
    Decision,
    Preference,
    Constraint,
}

impl Kind {
    pub fn infer(text: &str) -> Self {
        let t = text.to_lowercase();
        for (kind, clues) in [
            (
                Self::Constraint,
                &["must not", "do not ", "禁止", "不允许", "必须"][..],
            ),
            (Self::Preference, &["prefer ", "偏好", "习惯用"]),
            (
                Self::Decision,
                &["decided", "decision:", "决定", "采用", "迁移到"],
            ),
            (
                Self::Procedural,
                &["how to ", "cargo test", "go test", "步骤", "运行测试"],
            ),
        ] {
            if clues.iter().any(|s| t.contains(s)) {
                return kind;
            }
        }
        Self::Episodic
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub kind: Kind,
    pub content: String,
    /// Stable, single-valued property, e.g. build.toolchain
    pub topic: Option<String>,
    pub valid_until: Option<i64>,
    pub replaces: Option<i64>,
}

impl Proposal {
    pub(crate) fn validate(&self, now: i64) -> Result<()> {
        ensure!(
            !self.content.trim().is_empty() && self.content.len() <= 65536,
            "expected 1..65536 bytes"
        );
        ensure!(
            self.topic.as_ref().is_none_or(|s| !s.trim().is_empty()),
            "empty topic"
        );
        ensure!(self.valid_until.is_none_or(|t| t > now), "already expired");
        ensure!(!sensitive(&self.content), "possible secret");
        Ok(())
    }
}
pub(crate) fn sensitive(s: &str) -> bool {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Pending,
    Active,
    Superseded,
    Rejected,
    Revoked,
    Stale,
    Expired,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum Review {
    Approve,
    Reject,
    Revoke,
    Reopen,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: i64,
    pub kind: Kind,
    pub content: String,
    pub topic: Option<String>,
    pub state: State,
    pub observed_at: i64,
    pub valid_from: Option<i64>,
    pub valid_until: Option<i64>,
    pub replaces: Option<i64>,
    pub sources: usize,
}
impl Memory {
    pub(crate) fn context_line(&self) -> String {
        format!("[#{}] {}\n", self.id, self.content)
    }
    pub(crate) fn transition(&self, action: Review, current: Option<i64>) -> Result<State> {
        use State::*;
        match (self.state, action) {
            (Pending, Review::Approve) => {
                ensure!(
                    current == self.replaces,
                    "topic conflict or obsolete replacement, current={current:?}"
                );
                Ok(Active)
            }
            (Pending, Review::Reject) => Ok(Rejected),
            (Active, Review::Revoke) => Ok(Revoked),
            (Rejected | Revoked, Review::Reopen) => Ok(Pending),
            _ => anyhow::bail!("invalid review of {:?}", self.state),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Evidence {
    pub agent: String,
    pub path: String,
    pub position: String,
    pub role: String,
    pub event_time: Option<String>,
    pub hash: String,
    pub live: bool,
}
#[derive(Debug, Serialize)]
pub struct Explanation {
    pub memory: Memory,
    pub evidence: Vec<Evidence>,
    pub audit: Vec<(i64, String, String)>,
    pub successors: Vec<i64>,
    pub observations: Vec<i64>,
    pub current_topic_owner: Option<i64>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Context {
    pub text: String,
    pub selected: Vec<i64>,
    pub over_budget: Vec<i64>,
    pub bytes: usize,
}
impl Context {
    /// Project what would fit if the named pending hits were also eligible.
    /// Only the local reviewer can supply a trial set. This is not a review operation.
    #[cfg(feature = "web")]
    pub(crate) fn trial(active: &[Memory], mixed: &[Memory], ids: &[i64], budget: usize) -> Self {
        let mut simulation = Vec::new();
        for hit in mixed {
            if hit.state == State::Active || (hit.state == State::Pending && ids.contains(&hit.id))
            {
                let mut candidate = hit.clone();
                candidate.state = State::Active;
                simulation.push(candidate);
            }
        }
        // Active hits beyond the first mixed page still compete for the budget.
        simulation.extend(
            active
                .iter()
                .filter(|hit| !mixed.iter().any(|m| m.id == hit.id))
                .cloned(),
        );
        simulation.truncate(100);
        Self::assemble(&simulation, budget)
    }

    pub fn assemble(hits: &[Memory], budget: usize) -> Self {
        let mut text = String::new();
        let mut selected = vec![];
        let mut over_budget = vec![];
        for m in hits.iter().filter(|m| m.state == State::Active) {
            let line = m.context_line();
            if text.len() + line.len() > budget {
                over_budget.push(m.id);
                continue;
            }
            text.push_str(&line);
            selected.push(m.id);
        }
        Self {
            bytes: text.len(),
            text,
            selected,
            over_budget,
        }
    }
}

// FTS unicode61 treats unspaced Chinese as one token. Index each Han character
// separately and use a phrase on lookup so adjacent characters stay adjacent.
pub(crate) fn tokens(s: &str) -> String {
    let mut t = String::new();
    for c in s.chars() {
        if ('\u{3400}'..='\u{9fff}').contains(&c) {
            t.extend([' ', c, ' ']);
        } else if c.is_alphanumeric() {
            t.push(c);
        } else {
            t.push(' ');
        }
    }
    t
}
pub(crate) fn query(s: &str) -> Result<String> {
    let parts: Vec<_> = s
        .split_whitespace()
        .map(tokens)
        .filter(|s| !s.trim().is_empty())
        .take(32)
        .map(|s| format!("\"{s}\""))
        .collect();
    ensure!(!parts.is_empty(), "no searchable words");
    Ok(parts.join(" OR "))
}
