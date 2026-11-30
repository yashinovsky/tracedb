use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    tracedb_ingest::cli_main().await
}
