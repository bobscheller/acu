use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::{Parser, ValueEnum};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Transport {
    Stdio,
    Http,
}

#[derive(Parser)]
#[command(name = "acu-mcp", about = "Antigravity Computer Use MCP server", version)]
struct Cli {
    /// Transport mode (`stdio` for local Antigravity, `http` for Streamable HTTP over Tailscale/LAN)
    #[arg(long, value_enum, default_value_t = Transport::Stdio)]
    transport: Transport,

    /// Bind address for `--transport http` (use 127.0.0.1:8787 behind `tailscale serve`)
    #[arg(long, default_value = "127.0.0.1:8787")]
    bind: String,

    /// Environment variable holding the Bearer token for `--transport http`
    #[arg(long = "token-env", default_value = "ACU_MCP_TOKEN")]
    token_env: String,

    /// Path to a file containing the Bearer token (overrides --token-env)
    #[arg(long = "token-file")]
    token_file: Option<PathBuf>,

    /// Comma-separated list of additional allowed browser Origin headers
    #[arg(long = "allowed-origins", default_value = "")]
    allowed_origins: String,
}

fn load_bearer_token(cli: &Cli) -> Result<Option<String>> {
    if let Some(path) = &cli.token_file {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("reading token file {}", path.display()))?;
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            bail!("Token file {} is empty.", path.display());
        }
        return Ok(Some(trimmed));
    }
    if let Ok(env_val) = std::env::var(&cli.token_env) {
        let trimmed = env_val.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed));
        }
    }
    Ok(None)
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let res = match cli.transport {
        Transport::Stdio => acu_mcp::run_stdio().await,
        Transport::Http => match (cli.bind.parse::<SocketAddr>(), load_bearer_token(&cli)) {
            (Ok(bind), Ok(token)) => {
                let allowed_origins = cli
                    .allowed_origins
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
                acu_mcp::http::run_http(acu_mcp::http::HttpServerConfig {
                    bind,
                    token,
                    allowed_origins,
                })
                .await
            }
            (Err(e), _) => Err(anyhow::anyhow!("Invalid --bind address {:?}: {e}", cli.bind)),
            (_, Err(e)) => Err(e),
        },
    };

    if let Err(err) = res {
        eprintln!("acu-mcp fatal error: {err}");
        std::process::exit(1);
    }
}
