//! Loopback model ports persisted in the shared SQLite `local_models` row.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

fn default_rerank_port() -> u16 {
    crate::DEFAULT_RERANK_PORT
}

fn default_laya_port() -> u16 {
    crate::DEFAULT_LAYA_PORT
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub chat: u16,
    pub embedding: u16,
    #[serde(default = "default_rerank_port")]
    pub rerank: u16,
    #[serde(default = "default_laya_port")]
    pub laya: u16,
    pub model: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            chat: crate::DEFAULT_CHAT_PORT,
            embedding: crate::DEFAULT_EMBEDDING_PORT,
            rerank: crate::DEFAULT_RERANK_PORT,
            laya: crate::DEFAULT_LAYA_PORT,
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
            self.chat != 0 && self.embedding != 0 && self.rerank != 0 && self.laya != 0,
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

    /// Make a bounded, stateless selection on the configured loopback server.
    /// The response must contain exactly one valid one-based candidate index.
    pub fn choose(&self, instruction: &str, query: &str, documents: &[String]) -> Result<usize> {
        use serde_json::json;
        ensure!(
            (2..=16).contains(&documents.len()),
            "invalid selection size"
        );
        let key = chat_key(self.chat)?;
        let model = crate::catalog(&crate::client(2), self.chat, key.as_deref(), &self.model)?;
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
        let reply: serde_json::Value = crate::client(20).post_json_auth(
            &crate::loopback_url(self.chat, "/v1/chat/completions"),
            body,
            key.as_deref(),
            32 * 1024,
        )?;
        parse_choice(&reply, documents.len())
    }
}

/// Never send the host's credential to a port chosen by a browser or database.
pub fn chat_key(port: u16) -> Result<Option<String>> {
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

    fn settings_db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE local_models(id INTEGER PRIMARY KEY CHECK(id=1), settings TEXT NOT NULL);",
        )?;
        Ok(db)
    }

    #[test]
    fn settings_are_database_scoped_and_validate_before_writing() -> Result<()> {
        let db = settings_db()?;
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
        assert_eq!(Settings::read(&settings_db()?)?, Settings::default());
        Ok(())
    }

    #[test]
    fn settings_fill_rerank_and_laya_ports_for_legacy_rows() -> Result<()> {
        let db = settings_db()?;
        db.execute(
            "INSERT INTO local_models VALUES(1,?)",
            [r#"{"chat":18884,"embedding":18885,"model":""}"#],
        )?;
        let settings = Settings::read(&db)?;
        assert_eq!(settings.rerank, crate::DEFAULT_RERANK_PORT);
        assert_eq!(settings.laya, crate::DEFAULT_LAYA_PORT);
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
