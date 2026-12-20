//! `acu-daemon` binary entrypoint with clean `SIGINT`/`SIGTERM` handling.

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    acu_daemon::serve_forever().await
}
