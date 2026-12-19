//! Bind workbench model settings to the harness local-agent host.
use anyhow::Result;
use memora_harness::chat::LocalHost;
use memora_memory::models::Settings;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct MemoryHost {
    settings: Settings,
}

impl MemoryHost {
    pub(crate) fn from_settings(settings: Settings) -> Arc<dyn LocalHost> {
        Arc::new(Self { settings })
    }
}

impl LocalHost for MemoryHost {
    fn chat_port(&self) -> u16 {
        self.settings.chat
    }

    fn requested_model(&self) -> String {
        self.settings.model.clone()
    }

    fn resolve_model(&self) -> Result<String> {
        memora_memory::models::catalog(self.settings.chat, None, &self.settings.model)
    }

    fn stream_chat(
        &self,
        history: &mut Vec<serde_json::Value>,
        question: String,
        emit: &mut dyn FnMut(String) -> bool,
    ) -> Result<()> {
        memora_memory::reflection::chat(&self.settings, history, question, emit)
    }
}
