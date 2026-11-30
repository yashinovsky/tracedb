pub mod duckdb;
pub mod protocol;
pub mod sql;

use std::io::{self, BufRead, Write};

use anyhow::Result;
use serde_json::Value;

use crate::duckdb::DuckDbRunner;

/// Run the line-delimited JSON-RPC 2.0 MCP server over arbitrary reader/writer streams.
pub fn run_server_io<R: BufRead, W: Write>(
    runner: &DuckDbRunner,
    reader: R,
    mut writer: W,
) -> Result<()> {
    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => protocol::handle_request(runner, &req),
            Err(err) => Some(protocol::error_response(
                Value::Null,
                -32700,
                format!("Parse error: {err}"),
            )),
        };

        if let Some(resp) = response {
            let serialized = serde_json::to_string(&resp)?;
            writeln!(writer, "{serialized}")?;
            writer.flush()?;
        }
    }

    Ok(())
}

/// Run the zero-daemon MCP JSON-RPC 2.0 server over process stdio.
pub fn run_stdio_server(runner: DuckDbRunner) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_server_io(&runner, stdin.lock(), stdout.lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_run_server_io_roundtrip() {
        let runner = DuckDbRunner::new("duckdb", "/tmp/store");
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "not-valid-json\n",
        );
        let mut out = Vec::new();
        run_server_io(&runner, Cursor::new(input.as_bytes()), &mut out).unwrap();

        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);

        let r1: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(r1["id"], 1);
        assert_eq!(r1["result"], serde_json::json!({}));

        let r2: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(r2["error"]["code"], -32700);
    }
}
