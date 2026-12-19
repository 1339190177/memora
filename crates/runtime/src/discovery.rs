//! Explicit loopback-only inference. Run outside a database transaction.
use crate::MemoraService;
use anyhow::{Result, ensure};
use memora_knowledge::{inference, operations};
use memora_model::{ChatMessage, LlamaChat};
use serde_json::{Value, json};

impl MemoraService {
    pub fn knowledge_discover(
        &self,
        scope: &str,
        port: Option<u16>,
        model: &str,
        limit: usize,
        stage: bool,
        now: i64,
    ) -> Result<Value> {
        ensure!(!stage || port.is_some(), "staging requires a local model");
        ensure!((1..=32).contains(&limit), "expected 1 to 32 operations");
        self.refresh_knowledge_index()?;
        let store = self.knowledge()?;
        let ops = operations(&store, scope)?;
        let architecture = memora_knowledge::boundaries::analyze(&store, scope, &ops)?;
        let mut proposals = vec![];
        let mut failures = vec![];
        if let Some(port) = port {
            let chat = LlamaChat::connect(
                memora_model::client(120),
                port,
                memora_model::chat_key(port)?,
                model,
            )?;
            let mut ranked = ops
                .iter()
                .filter(|op| !op.candidates.is_empty())
                .collect::<Vec<_>>();
            // Same ranking for every project. Prefer combinations of signals.
            ranked.sort_by_key(|op| {
                std::cmp::Reverse((
                    op.facts
                        .iter()
                        .map(|f| &f.kind)
                        .collect::<std::collections::BTreeSet<_>>()
                        .len(),
                    op.candidates.len(),
                ))
            });
            for op in ranked.into_iter().take(limit) {
                let messages = [
                    ChatMessage {
                        role: "system".into(),
                        content: inference::INSTRUCTION.into(),
                    },
                    ChatMessage {
                        role: "user".into(),
                        content: inference::input(op)?,
                    },
                ];
                match chat
                    .complete_json(&messages, 512, inference::schema(op)?)
                    .and_then(|r| inference::parse(op, chat.model(), &r))
                {
                    Ok(batch) => proposals.push(batch),
                    Err(e) => {
                        failures.push(json!({"operation":op.operation,"error":e.to_string()}))
                    }
                }
            }
        }
        let staged = if stage {
            ensure!(!proposals.is_empty(), "no valid model responses");
            let count = inference::stage(&store, &ops, &proposals)?;
            memora_knowledge::build(&store, now)?;
            Some(count)
        } else {
            None
        };
        Ok(
            json!({"scope":scope,"architecture":architecture,"operations":ops,"model_suggestions":proposals,
            "model_errors":failures,"staged":staged}),
        )
    }
}
