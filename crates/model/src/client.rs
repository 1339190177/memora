use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::Read;
use std::time::Duration;

/// Loopback HTTP client. Callers never construct a `ureq` agent.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
}

pub fn client(timeout: u64) -> Client {
    client_with_timeout(Duration::from_secs(timeout))
}

pub fn client_with_timeout(timeout: Duration) -> Client {
    Client {
        agent: ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(timeout))
            .build()
            .new_agent(),
    }
}

impl Client {
    pub fn get_json<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.get_json_auth(url, None)
    }

    pub fn get_json_auth<T: DeserializeOwned>(&self, url: &str, key: Option<&str>) -> Result<T> {
        let mut request = self.agent.get(url);
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let mut response = match request.call() {
            Err(ureq::Error::StatusCode(401 | 403)) => bail!("需要认证"),
            result => result.context("无法连接模型服务")?,
        };
        ensure!(response.status().is_success(), "模型服务响应异常");
        response
            .body_mut()
            .with_config()
            .limit(512 * 1024)
            .read_json()
            .context("模型目录格式不正确")
    }

    /// GET JSON, treating HTTP errors as a missing optional endpoint.
    pub fn get_json_optional<T: DeserializeOwned>(&self, url: &str) -> Result<Option<T>> {
        let mut response = match self.agent.get(url).call() {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(_)) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !response.status().is_success() {
            return Ok(None);
        }
        Ok(response.body_mut().read_json().ok())
    }

    pub fn get_json_timeout<T: DeserializeOwned>(&self, url: &str, timeout: Duration) -> Result<T> {
        let mut response = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call()?;
        Ok(response.body_mut().read_json()?)
    }

    pub fn post_json<T: DeserializeOwned>(&self, url: &str, body: impl Serialize) -> Result<T> {
        self.post_json_limited(url, body, None, None, 0)
    }

    pub fn post_json_auth<T: DeserializeOwned>(
        &self,
        url: &str,
        body: impl Serialize,
        key: Option<&str>,
        limit: u64,
    ) -> Result<T> {
        self.post_json_limited(url, body, key, None, limit)
    }

    pub fn post_json_header<T: DeserializeOwned>(
        &self,
        url: &str,
        body: impl Serialize,
        header: (&str, &str),
        limit: u64,
    ) -> Result<T> {
        self.post_json_limited(url, body, None, Some(header), limit)
    }

    fn post_json_limited<T: DeserializeOwned>(
        &self,
        url: &str,
        body: impl Serialize,
        key: Option<&str>,
        header: Option<(&str, &str)>,
        limit: u64,
    ) -> Result<T> {
        let mut request = self.agent.post(url);
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        if let Some((name, value)) = header {
            request = request.header(name, value);
        }
        let mut response = request.send_json(body)?;
        ensure!(
            response.status().is_success(),
            "model returned {}",
            response.status()
        );
        let body = response.body_mut();
        if limit > 0 {
            Ok(body.with_config().limit(limit).read_json()?)
        } else {
            Ok(body.read_json()?)
        }
    }

    pub fn post_stream(
        &self,
        url: &str,
        body: impl Serialize,
        key: Option<&str>,
    ) -> Result<Box<dyn Read + Send>> {
        let mut request = self.agent.post(url);
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let response = request.send_json(body)?;
        ensure!(response.status().is_success(), "model unavailable");
        Ok(Box::new(response.into_body().into_reader()))
    }
}

pub(crate) fn loopback(port: u16, path: &str) -> String {
    crate::loopback_url(port, path)
}
