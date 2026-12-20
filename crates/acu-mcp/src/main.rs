#[tokio::main]
async fn main() {
    if let Err(err) = acu_mcp::run_stdio().await {
        eprintln!("acu-mcp fatal error: {err}");
        std::process::exit(1);
    }
}
