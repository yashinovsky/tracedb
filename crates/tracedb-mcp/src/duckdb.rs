use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// Stateless runner that invokes the local `duckdb` CLI with `LOAD vortex;` and JSON output.
#[derive(Debug, Clone)]
pub struct DuckDbRunner {
    pub duckdb_bin: String,
    pub store_dir: PathBuf,
}

impl DuckDbRunner {
    pub fn new(duckdb_bin: impl Into<String>, store_dir: impl Into<PathBuf>) -> Self {
        Self {
            duckdb_bin: duckdb_bin.into(),
            store_dir: store_dir.into(),
        }
    }

    /// Execute a SQL query against DuckDB with the Vortex extension loaded and parse JSON output.
    pub fn query_json(&self, sql: &str) -> Result<Value> {
        let script = format!("LOAD vortex;\n{sql}");
        let output = Command::new(&self.duckdb_bin)
            .args(["-json", "-c", &script])
            .output()
            .with_context(|| format!("failed to spawn DuckDB binary '{}'", self.duckdb_bin))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr_trimmed = stderr.trim();
            if stderr_trimmed.is_empty() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                bail!(
                    "duckdb exited with status {}: {}",
                    output.status,
                    stdout.trim()
                );
            }
            bail!(
                "duckdb exited with status {}: {stderr_trimmed}",
                output.status
            );
        }

        let stdout =
            String::from_utf8(output.stdout).context("duckdb returned non-UTF-8 stdout")?;
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return Ok(serde_json::json!([]));
        }

        serde_json::from_str::<Value>(trimmed)
            .with_context(|| format!("failed to parse duckdb JSON output: {trimmed}"))
    }
}
