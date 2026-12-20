//! Bounded cross-platform JSON-RPC 2.0 client over UNIX domain sockets (and Windows Named Pipes).

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;

use crate::config::{get_socket_path, MAX_IPC_LINE_BYTES};

/// Read a single UTF-8 newline-terminated JSON-RPC frame bounded by `max_bytes`.
pub async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>> {
    let mut buf = Vec::new();
    let mut limited = reader.take((max_bytes + 1) as u64);
    let n = limited.read_until(b'\n', &mut buf).await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        anyhow::bail!("IPC line exceeded maximum length of {} bytes", max_bytes);
    }
    let s = String::from_utf8(buf).context("IPC frame was not valid UTF-8")?;
    Ok(Some(s))
}

#[cfg(unix)]
pub async fn send_ipc_request(
    method: &str,
    params: Option<Value>,
    socket_path: Option<&Path>,
    timeout_dur: Duration,
) -> Result<Value> {
    use tokio::net::UnixStream;

    let path = socket_path
        .map(Path::to_path_buf)
        .unwrap_or_else(get_socket_path);
    let stream = timeout(timeout_dur, UnixStream::connect(&path))
        .await
        .with_context(|| format!("timeout connecting to {}", path.display()))?
        .with_context(|| format!("connecting to {}", path.display()))?;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params.unwrap_or_else(|| json!({}))
    });
    let mut line = serde_json::to_vec(&payload)?;
    line.push(b'\n');
    timeout(timeout_dur, async {
        write_half.write_all(&line).await?;
        write_half.flush().await
    })
    .await
    .context("timeout writing IPC request")??;

    loop {
        let Some(resp_line) = timeout(
            timeout_dur,
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .with_context(|| format!("timeout waiting for response to {method}"))??
        else {
            anyhow::bail!("Daemon closed connection.");
        };
        let msg: Value = serde_json::from_str(resp_line.trim())
            .with_context(|| format!("invalid JSON-RPC response for {method}"))?;
        // Skip asynchronous notifications (e.g. hud.setState) until our RPC id arrives.
        if msg.get("id").and_then(Value::as_i64) != Some(1) {
            continue;
        }
        if let Some(err) = msg.get("error") {
            let emsg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("RPC error");
            anyhow::bail!("{emsg}");
        }
        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
    }
}

#[cfg(windows)]
pub async fn send_ipc_request(
    method: &str,
    params: Option<Value>,
    socket_path: Option<&Path>,
    timeout_dur: Duration,
) -> Result<Value> {
    use tokio::net::windows::named_pipe::ClientOptions;

    let path = socket_path
        .map(Path::to_path_buf)
        .unwrap_or_else(get_socket_path);
    let pipe_name = crate::config::normalize_windows_pipe_name(&path);
    let client = timeout(timeout_dur, async {
        ClientOptions::new().open(&pipe_name)
    })
    .await
    .context("timeout opening named pipe")?
    .with_context(|| format!("opening named pipe {pipe_name}"))?;
    let (read_half, mut write_half) = tokio::io::split(client);
    let mut reader = BufReader::new(read_half);

    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params.unwrap_or_else(|| json!({}))
    });
    let mut line = serde_json::to_vec(&payload)?;
    line.push(b'\n');
    write_half.write_all(&line).await?;
    write_half.flush().await?;

    loop {
        let Some(resp_line) = timeout(
            timeout_dur,
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .context("timeout reading named pipe response")??
        else {
            anyhow::bail!("Daemon closed connection.");
        };
        let msg: Value = serde_json::from_str(resp_line.trim())?;
        if msg.get("id").and_then(Value::as_i64) != Some(1) {
            continue;
        }
        if let Some(err) = msg.get("error") {
            let emsg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("RPC error");
            anyhow::bail!("{emsg}");
        }
        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
    }
}
