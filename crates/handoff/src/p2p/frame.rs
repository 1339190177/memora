use anyhow::{Context as _, Result, ensure};
use iroh::endpoint::{RecvStream, SendStream};

pub const MAX_FRAME_BYTES: usize = 1_048_576;
pub const MAX_ENVELOPE_BYTES: usize = 524_288;
pub const MAX_SYNC_EVENTS: usize = 256;
pub const MAX_SYNC_BYTES: usize = 1_048_576;
pub const RPC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
pub const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub const ONLINE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
pub const ONLINE_RPC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);
pub const MAX_AUTH_FAILURES: u32 = 5;

pub fn rpc_timeout(offline: bool) -> std::time::Duration {
    if offline {
        RPC_TIMEOUT
    } else {
        ONLINE_RPC_TIMEOUT
    }
}

pub async fn write_frame(send: &mut SendStream, bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_FRAME_BYTES,
        "outgoing frame exceeds {MAX_FRAME_BYTES} bytes"
    );
    let len = u32::try_from(bytes.len()).context("frame length overflow")?;
    send.write_all(&len.to_be_bytes())
        .await
        .map_err(|error| anyhow::anyhow!("write frame length: {error}"))?;
    send.write_all(bytes)
        .await
        .map_err(|error| anyhow::anyhow!("write frame body: {error}"))?;
    Ok(())
}

pub async fn read_frame(recv: &mut RecvStream, max_bytes: usize) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|error| anyhow::anyhow!("read frame length: {error}"))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    ensure!(len > 0, "empty frame");
    ensure!(
        len <= max_bytes && len <= MAX_FRAME_BYTES,
        "incoming frame exceeds limit"
    );
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body)
        .await
        .map_err(|error| anyhow::anyhow!("read frame body: {error}"))?;
    Ok(body)
}

pub async fn write_json<T: serde::Serialize>(send: &mut SendStream, value: &T) -> Result<()> {
    write_frame(send, &serde_json::to_vec(value)?).await
}

/// Finish a send stream and wait until the peer has acknowledged the flushed bytes.
pub async fn finish_and_flush(send: &mut SendStream, timeout: std::time::Duration) -> Result<()> {
    send.finish()
        .map_err(|error| anyhow::anyhow!("finish: {error}"))?;
    let _ = tokio::time::timeout(timeout, send.stopped()).await;
    Ok(())
}

/// Keep the connection alive until the peer has read a rejection reply.
pub async fn finish_rejection(
    connection: &iroh::endpoint::Connection,
    send: &mut SendStream,
    timeout: std::time::Duration,
) -> Result<()> {
    finish_and_flush(send, timeout).await?;
    let _ = tokio::time::timeout(timeout, connection.closed()).await;
    Ok(())
}

pub async fn read_json<T: serde::de::DeserializeOwned>(
    recv: &mut RecvStream,
    max_bytes: usize,
) -> Result<T> {
    let bytes = read_frame(recv, max_bytes).await?;
    serde_json::from_slice(&bytes).context("frame is not valid JSON")
}
