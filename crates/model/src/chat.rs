use crate::Catalog;
use crate::client::{Client, loopback};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

/// One chat turn. Hosts assemble the messages; this crate only transports them.
#[derive(Clone, Debug, Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// Stateless local chat completion.
pub trait Chat {
    fn complete(&self, messages: &[ChatMessage], max_tokens: u32) -> Result<String>;
}

pub struct LlamaChat {
    client: Client,
    port: u16,
    key: Option<String>,
    model: String,
}

impl LlamaChat {
    pub fn connect(
        client: Client,
        port: u16,
        key: Option<String>,
        requested: &str,
    ) -> Result<Self> {
        let model = catalog(&client, port, key.as_deref(), requested)?;
        Ok(Self {
            client,
            port,
            key,
            model,
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }
}

#[derive(Deserialize)]
struct CatalogBody {
    data: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
}

pub fn catalog(client: &Client, port: u16, key: Option<&str>, requested: &str) -> Result<String> {
    let catalog: CatalogBody = client.get_json_auth(&loopback(port, "/v1/models"), key)?;
    let mut ids = catalog
        .data
        .into_iter()
        .map(|model| model.id)
        .filter(|id| !id.trim().is_empty());
    if requested.is_empty() {
        ids.next().context("没有可用模型")
    } else {
        ids.find(|id| id == requested).context("未找到指定模型")
    }
}

#[derive(Deserialize)]
struct Completion {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    finish_reason: String,
}

#[derive(Deserialize)]
struct Message {
    content: String,
}

impl Catalog for LlamaChat {
    fn model_id(&self, requested: &str) -> Result<String> {
        catalog(&self.client, self.port, self.key.as_deref(), requested)
    }
}

impl Chat for LlamaChat {
    fn complete(&self, messages: &[ChatMessage], max_tokens: u32) -> Result<String> {
        self.request(messages, max_tokens, None)
    }
}

impl LlamaChat {
    pub fn complete_json(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
        schema: serde_json::Value,
    ) -> Result<String> {
        self.request(
            messages,
            max_tokens,
            Some(serde_json::json!({"type":"json_object","schema":schema})),
        )
    }

    /// OpenAI-compatible structured output. Some loopback servers treat
    /// json_object as free-form JSON and ignore a sibling schema.
    pub fn complete_structured(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
        name: &str,
        schema: serde_json::Value,
    ) -> Result<String> {
        self.request(
            messages,
            max_tokens,
            Some(serde_json::json!({
                "type":"json_schema","json_schema":{"name":name,"strict":true,"schema":schema}
            })),
        )
    }

    fn request(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
        format: Option<serde_json::Value>,
    ) -> Result<String> {
        let mut payload = serde_json::json!({
            "model":self.model,
            "temperature":0,
            "seed":42,
            "max_tokens":max_tokens,
            "chat_template_kwargs":{"enable_thinking":false},
            "messages":messages,
        });
        if let Some(format) = format {
            payload["response_format"] = format;
        }
        let reply: Completion = self.client.post_json_auth(
            &loopback(self.port, "/v1/chat/completions"),
            payload,
            self.key.as_deref(),
            0,
        )?;
        let choice = reply
            .choices
            .into_iter()
            .next()
            .context("no local model reply")?;
        ensure!(choice.finish_reason == "stop", "model output incomplete");
        Ok(choice.message.content)
    }
}
