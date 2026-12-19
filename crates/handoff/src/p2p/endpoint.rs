use super::frame::{ONLINE_TIMEOUT, RPC_TIMEOUT};
use anyhow::{Context as _, Result, ensure};
use iroh::endpoint::{RelayMode, presets};
use iroh::{Endpoint, EndpointAddr, RelayUrl, SecretKey};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct EndpointOptions {
    pub secret_key: SecretKey,
    pub alpns: Vec<Vec<u8>>,
    /// When true, bind loopback and disable relay plus public discovery.
    pub offline: bool,
    /// Optional self-hosted relay used only when `offline` is false.
    pub relay_url: Option<String>,
}

impl EndpointOptions {
    pub fn offline(alpns: Vec<Vec<u8>>) -> Self {
        Self {
            secret_key: SecretKey::generate(),
            alpns,
            offline: true,
            relay_url: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EndpointDiagnostics {
    pub mode: String,
    pub endpoint_id: String,
    pub relay_urls: Vec<String>,
    pub ip_addrs: Vec<String>,
}

pub fn generate_secret_key() -> SecretKey {
    SecretKey::generate()
}

pub async fn bind_endpoint(options: EndpointOptions) -> Result<Endpoint> {
    ensure!(
        options.offline
            || options
                .relay_url
                .as_deref()
                .is_none_or(|url| !url.trim().is_empty()),
        "relay URL must not be empty"
    );
    ensure!(
        !(options.offline && options.relay_url.is_some()),
        "custom relay URLs require online mode; omit --offline"
    );
    let endpoint = if options.offline {
        bind_offline(options).await?
    } else {
        bind_online(options).await?
    };
    Ok(endpoint)
}

async fn bind_offline(options: EndpointOptions) -> Result<Endpoint> {
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(options.secret_key)
        .alpns(options.alpns)
        .relay_mode(RelayMode::Disabled)
        .clear_address_lookup()
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .map_err(|error| anyhow::anyhow!("bind loopback: {error}"))?
        .bind()
        .await
        .map_err(|error| anyhow::anyhow!("bind endpoint: {error}"))?;
    wait_for_direct_addr(&endpoint).await?;
    Ok(endpoint)
}

async fn bind_online(options: EndpointOptions) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::N0)
        .secret_key(options.secret_key)
        .alpns(options.alpns);
    if let Some(url) = options.relay_url.as_deref() {
        let relay: RelayUrl = url
            .parse()
            .with_context(|| format!("invalid relay URL: {url}"))?;
        builder = builder.relay_mode(RelayMode::custom([relay]));
    }
    let endpoint = builder
        .bind()
        .await
        .map_err(|error| anyhow::anyhow!("bind endpoint: {error}"))?;
    wait_until_online(&endpoint).await?;
    let addr = endpoint.addr();
    ensure!(
        addr.ip_addrs().next().is_some() || addr.relay_urls().next().is_some(),
        "online endpoint advertised neither relay URLs nor IP addresses"
    );
    Ok(endpoint)
}

pub async fn wait_until_online(endpoint: &Endpoint) -> Result<()> {
    tokio::time::timeout(ONLINE_TIMEOUT, endpoint.online())
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "timed out after {}s waiting for an iroh relay handshake. \
                 Check WAN/DNS access, firewall rules, or pass --relay-url for a self-hosted relay; \
                 use --offline only for loopback tests",
                ONLINE_TIMEOUT.as_secs()
            )
        })?;
    let addr = endpoint.addr();
    ensure!(
        addr.relay_urls().next().is_some(),
        "endpoint came online without advertising a relay URL; tickets would not be reachable across NAT"
    );
    Ok(())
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

pub fn diagnostics(endpoint: &Endpoint, offline: bool) -> EndpointDiagnostics {
    diagnostics_from_addr(&endpoint.addr(), offline)
}

pub fn diagnostics_from_addr(addr: &EndpointAddr, offline: bool) -> EndpointDiagnostics {
    EndpointDiagnostics {
        mode: if offline { "offline" } else { "online" }.into(),
        endpoint_id: super::ids::endpoint_id_hex(addr.id),
        relay_urls: addr.relay_urls().map(ToString::to_string).collect(),
        ip_addrs: addr
            .ip_addrs()
            .copied()
            .map(|addr: SocketAddr| addr.to_string())
            .collect(),
    }
}

pub async fn close_endpoint(endpoint: &Endpoint) {
    endpoint.close().await;
}

pub fn connect_timeout(offline: bool) -> Duration {
    if offline {
        RPC_TIMEOUT
    } else {
        super::frame::CONNECT_TIMEOUT
    }
}

pub async fn connect(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    alpn: &[u8],
    offline: bool,
) -> Result<iroh::endpoint::Connection> {
    ensure!(
        addr.ip_addrs().next().is_some() || addr.relay_urls().next().is_some(),
        "peer address has no dialable path"
    );
    tokio::time::timeout(connect_timeout(offline), endpoint.connect(addr, alpn))
        .await
        .context("connect timed out")?
        .map_err(|error| anyhow::anyhow!("connect failed: {error}"))
}
