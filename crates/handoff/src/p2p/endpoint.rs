use super::frame::RPC_TIMEOUT;
use anyhow::{Context as _, Result, ensure};
use iroh::endpoint::{RelayMode, presets};
use iroh::{Endpoint, EndpointAddr, SecretKey};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct EndpointOptions {
    pub secret_key: SecretKey,
    pub alpns: Vec<Vec<u8>>,
    /// When true, bind loopback and disable relay plus public discovery.
    pub offline: bool,
}

impl EndpointOptions {
    pub fn offline(alpns: Vec<Vec<u8>>) -> Self {
        Self {
            secret_key: SecretKey::generate(),
            alpns,
            offline: true,
        }
    }
}

pub fn generate_secret_key() -> SecretKey {
    SecretKey::generate()
}

pub async fn bind_endpoint(options: EndpointOptions) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(options.secret_key)
        .alpns(options.alpns);
    if options.offline {
        builder = builder
            .relay_mode(RelayMode::Disabled)
            .clear_address_lookup()
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .map_err(|error| anyhow::anyhow!("bind loopback: {error}"))?;
    }
    let endpoint = builder
        .bind()
        .await
        .map_err(|error| anyhow::anyhow!("bind endpoint: {error}"))?;
    if options.offline {
        wait_for_direct_addr(&endpoint).await?;
    }
    Ok(endpoint)
}

pub async fn wait_for_direct_addr(endpoint: &Endpoint) -> Result<EndpointAddr> {
    let deadline = tokio::time::Instant::now() + RPC_TIMEOUT;
    loop {
        let addr = endpoint.addr();
        if addr.ip_addrs().next().is_some() {
            return Ok(addr);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("endpoint has no direct loopback address");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub async fn close_endpoint(endpoint: &Endpoint) {
    endpoint.close().await;
}

pub async fn connect(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    alpn: &[u8],
) -> Result<iroh::endpoint::Connection> {
    ensure!(
        addr.ip_addrs().next().is_some() || addr.relay_urls().next().is_some(),
        "peer address has no dialable path"
    );
    tokio::time::timeout(RPC_TIMEOUT, endpoint.connect(addr, alpn))
        .await
        .context("connect timed out")?
        .map_err(|error| anyhow::anyhow!("connect failed: {error}"))
}
