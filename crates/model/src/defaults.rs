//! Loopback defaults shared by settings, managed servers and local clients.

pub const LOOPBACK: &str = "127.0.0.1";
pub const DEFAULT_CHAT_PORT: u16 = 18884;
pub const DEFAULT_EMBEDDING_PORT: u16 = 18885;
pub const DEFAULT_RERANK_PORT: u16 = 18886;
pub const DEFAULT_LAYA_PORT: u16 = 18887;

pub fn loopback_url(port: u16, path: &str) -> String {
    format!("http://{LOOPBACK}:{port}{path}")
}
