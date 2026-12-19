use memora_memory::{Memory, State};
use serde::Serialize;
#[derive(Debug, Clone, Serialize)]
pub struct Context {
    pub text: String,
    pub selected: Vec<i64>,
    pub over_budget: Vec<i64>,
    pub bytes: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drift: Vec<serde_json::Value>,
}
impl Context {
    /// Project what would fit if the named pending hits were also eligible.
    /// Only the local reviewer can supply a trial set. This is not a review operation.
    pub(crate) fn trial(
        active: &[Memory],
        mixed: &[Memory],
        ids: &[i64],
        budget: usize,
        limit: Option<usize>,
    ) -> Self {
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
        Self::bounded(&simulation, budget, limit)
    }

    pub fn assemble(hits: &[Memory], budget: usize) -> Self {
        Self::bounded(hits, budget, None)
    }
    pub(crate) fn bounded(hits: &[Memory], budget: usize, limit: Option<usize>) -> Self {
        let mut text = String::new();
        let mut selected = vec![];
        let mut over_budget = vec![];
        for m in hits.iter().filter(|m| m.state == State::Active) {
            if limit == Some(selected.len()) {
                break;
            }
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
            drift: Vec::new(),
        }
    }
}
