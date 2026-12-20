//! Stdio ACP stub used by harness integration tests.
use memora_harness::{StubHost, serve_stdio_blocking};
use std::sync::Arc;

fn main() -> anyhow::Result<()> {
    serve_stdio_blocking(Arc::new(StubHost::new(".")))
}
