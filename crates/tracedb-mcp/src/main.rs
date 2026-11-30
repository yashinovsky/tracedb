use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

use tracedb_mcp::duckdb::DuckDbRunner;

#[derive(Parser, Debug)]
#[command(
    name = "tracedb-mcp",
    version,
    about = "Model Context Protocol (MCP) stdio server for TraceDB + DuckDB"
)]
struct Cli {
    /// Path to the TraceDB store directory (containing signals.vortex and chunk_index.vortex)
    #[arg(long)]
    store: PathBuf,

    /// Path to the DuckDB CLI executable
    #[arg(long, default_value = "duckdb")]
    duckdb: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let runner = DuckDbRunner::new(cli.duckdb, cli.store);
    tracedb_mcp::run_stdio_server(runner)
}
