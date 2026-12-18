//! Loopback services shared by the workbench, native chat and retrieval.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub chat: u16,
    pub embedding: u16,
    pub model: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            chat: 18884,
            embedding: 18885,
            model: String::new(),
        }
    }
}

impl Settings {
    pub fn read(db: &Connection) -> Result<Self> {
        let raw: Option<String> = db
            .query_row("SELECT settings FROM local_models WHERE id=1", [], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(raw
            .map(|v| serde_json::from_str(&v))
            .transpose()?
            .unwrap_or_default())
    }

    pub fn save(&self, db: &Connection) -> Result<()> {
        ensure!(
            self.chat != 0 && self.embedding != 0,
            "端口范围为 1 到 65535"
        );
        ensure!(
            self.model.len() <= 512 && !self.model.contains(char::is_control),
            "请检查模型 ID"
        );
        db.execute(
            "INSERT OR REPLACE INTO local_models VALUES(1,?)",
            [serde_json::to_string(self)?],
        )?;
        Ok(())
    }
}

// Never send the host's credential to a port chosen by a browser or database.
pub(crate) fn key(port: u16) -> Result<Option<String>> {
    let Some(path) = std::env::var_os("MEMORA_CHAT_KEY_FILE") else {
        return Ok(None);
    };
    if std::env::var("MEMORA_CHAT_KEY_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        != Some(port)
    {
        return Ok(None);
    }
    let key = std::fs::read_to_string(path).context("无法读取本机模型密钥文件")?;
    let key = key.trim();
    ensure!(
        !key.is_empty() && !key.contains(char::is_control),
        "请检查本机模型密钥文件"
    );
    Ok(Some(key.to_owned()))
}

#[derive(Deserialize)]
struct Catalog {
    data: Vec<Model>,
}
#[derive(Deserialize)]
struct Model {
    id: String,
}

pub fn catalog(port: u16, key: Option<&str>, requested: &str) -> Result<String> {
    let agent = crate::embedding::client(2);
    let mut request = agent.get(format!("http://127.0.0.1:{port}/v1/models"));
    if let Some(key) = key {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    let mut response = match request.call() {
        Err(ureq::Error::StatusCode(401 | 403)) => anyhow::bail!("需要认证"),
        result => result.context("无法连接模型服务")?,
    };
    ensure!(response.status().is_success(), "模型服务响应异常");
    let catalog: Catalog = response
        .body_mut()
        .with_config()
        .limit(512 * 1024)
        .read_json()
        .context("模型目录格式不正确")?;
    let mut ids = catalog
        .data
        .into_iter()
        .map(|m| m.id)
        .filter(|id| !id.trim().is_empty());
    if requested.is_empty() {
        ids.next().context("没有可用模型")
    } else {
        ids.find(|id| id == requested).context("未找到指定模型")
    }
}

pub fn status(settings: &Settings) -> serde_json::Value {
    use serde_json::json;
    fn describe(result: Result<String>) -> serde_json::Value {
        match result {
            Ok(id) => json!({"model":id}),
            Err(err) => json!({"error":err.to_string()}),
        }
    }
    std::thread::scope(|scope| {
        let embedding = scope.spawn(|| catalog(settings.embedding, None, crate::embedding::MODEL));
        let chat = key(settings.chat)
            .and_then(|key| catalog(settings.chat, key.as_deref(), &settings.model));
        json!({"settings":settings,"chat":describe(chat),"embedding":describe(embedding.join().unwrap())})
    })
}

impl Settings {
    /// Make a bounded, stateless selection on the configured loopback server.
    /// The response must contain exactly one valid one-based candidate index.
    pub fn choose(&self, instruction: &str, query: &str, documents: &[String]) -> Result<usize> {
        use serde_json::json;
        ensure!(
            (2..=16).contains(&documents.len()),
            "invalid selection size"
        );
        let key = key(self.chat)?;
        let model = catalog(self.chat, key.as_deref(), &self.model)?;
        let candidates = documents
            .iter()
            .enumerate()
            .map(|(i, text)| json!({"id":i+1,"text":text}))
            .collect::<Vec<_>>();
        let body = json!({"model":model,"temperature":0,"seed":42,"max_tokens":32,
            "chat_template_kwargs":{"enable_thinking":false},
            "messages":[{"role":"system","content":instruction},
                        {"role":"user","content":json!({"query":query,"candidates":candidates}).to_string()}],
            "response_format":{"type":"json_schema","json_schema":{"name":"selection","strict":true,
                "schema":{"type":"object","additionalProperties":false,"required":["id"],
                    "properties":{"id":{"type":"integer","enum":(1..=documents.len()).collect::<Vec<_>>()}}}}}});
        let agent = crate::embedding::client(20);
        let mut request = agent.post(format!(
            "http://127.0.0.1:{}/v1/chat/completions",
            self.chat
        ));
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let mut response = request.send_json(body)?;
        ensure!(response.status().is_success(), "selection failed");
        let reply: serde_json::Value = response
            .body_mut()
            .with_config()
            .limit(32 * 1024)
            .read_json()?;
        parse_choice(&reply, documents.len())
    }
}

fn parse_choice(reply: &serde_json::Value, n: usize) -> Result<usize> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Selection {
        id: usize,
    }
    let choice = &reply["choices"][0];
    ensure!(choice["finish_reason"] == "stop", "incomplete selection");
    let body = choice["message"]["content"]
        .as_str()
        .context("missing selection")?;
    let selection: Selection = serde_json::from_str(body)?;
    ensure!((1..=n).contains(&selection.id), "invalid selection");
    Ok(selection.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_are_database_scoped_and_validate_before_writing() -> Result<()> {
        let db = crate::MemoryStore::database(":memory:")?;
        assert_eq!(Settings::read(&db)?, Settings::default());
        let mut config = Settings {
            chat: 8000,
            model: "fixture".into(),
            ..Settings::default()
        };
        config.save(&db)?;
        assert_eq!(Settings::read(&db)?, config);
        config.chat = 0;
        assert!(config.save(&db).is_err());
        assert_eq!(Settings::read(&db)?.chat, 8000);
        assert_eq!(
            Settings::read(&crate::MemoryStore::database(":memory:")?)?,
            Settings::default()
        );
        Ok(())
    }

    #[test]
    fn selection_accepts_only_a_single_valid_id() {
        let reply = |body: &str, stop: &str| serde_json::json!({"choices":[{"message":{"content":body},"finish_reason":stop}]});
        assert_eq!(parse_choice(&reply(r#"{"id":2}"#, "stop"), 2).unwrap(), 2);
        for invalid in [
            r#"{"id":0}"#,
            r#"{"id":3}"#,
            r#"{"id":1,"file":"other"}"#,
            r#"{"id":"1"}"#,
            "1",
            "not JSON",
        ] {
            assert!(parse_choice(&reply(invalid, "stop"), 2).is_err());
        }
        assert!(parse_choice(&reply(r#"{"id":1}"#, "length"), 2).is_err());
        assert!(parse_choice(&serde_json::json!({}), 2).is_err());
    }
}
