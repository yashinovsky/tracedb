use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::duckdb::DuckDbRunner;
use crate::sql;

pub const PROTOCOL_VERSION: &str = "2024-11-05";
pub const SERVER_NAME: &str = "tracedb-mcp";
pub const SERVER_VERSION: &str = "0.1.0";

fn ok_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

pub(crate) fn error_response(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "find_signals",
            "description": "Search the TraceDB signal catalog (signals.vortex) by hierarchical path substring, SQL ILIKE pattern, or regex, optionally filtered by RTL source file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Substring, SQL ILIKE pattern (containing '%'), or regular expression to match against signal full_path."
                    },
                    "rtl_file": {
                        "type": "string",
                        "description": "Optional RTL source filename substring or ILIKE pattern filter."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 10000,
                        "default": 50,
                        "description": "Maximum number of matching signals to return."
                    }
                },
                "required": ["pattern"]
            }
        },
        {
            "name": "first_new_x",
            "description": "Locate the earliest X propagation event (with exact RTL source file and line) at or after min_x_t using chunk_index metadata pruning. By default isolates newly injected non-X -> X transitions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "min_x_t": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "Minimum simulation timestamp to search from (e.g. after reset deassertion)."
                    },
                    "include_static_x": {
                        "type": "boolean",
                        "default": false,
                        "description": "When true, include static carried-over X states (has_x/last_x_time); when false, isolate newly injected X transitions (has_new_x/last_new_x_time)."
                    }
                }
            }
        },
        {
            "name": "asof_slice",
            "description": "Query the exact IEEE 1800 4-state ASOF value at timestamp target_t for either a single signal (when signal_id is provided) or an entire module (when signal_id is omitted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "module_id": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 65535,
                        "description": "Module ID from find_signals."
                    },
                    "target_t": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Target simulation timestamp for the ASOF snapshot."
                    },
                    "epoch_id": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional epoch ID covering target_t; resolved automatically from chunk_index.vortex if omitted."
                    },
                    "signal_id": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional signal ID for a single-signal ASOF lookup; omit for a full-module snapshot."
                    }
                },
                "required": ["module_id", "target_t"]
            }
        },
        {
            "name": "handshake_stalls",
            "description": "Measure valid/ready handshake stalls (valid = 1 AND ready = 0 with xz = 0) over exact half-open [dt, next_dt) spans in an epoch using DuckDB ASOF JOIN.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "module_id": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 65535,
                        "description": "Module ID containing the handshake signals."
                    },
                    "epoch_id": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Epoch ID to scan."
                    },
                    "valid_signal": {
                        "type": "string",
                        "description": "Signal name (within the module) of the valid handshake wire, e.g. 'mem_valid'."
                    },
                    "ready_signal": {
                        "type": "string",
                        "description": "Signal name (within the module) of the ready handshake wire, e.g. 'mem_ready'."
                    }
                },
                "required": ["module_id", "epoch_id", "valid_signal", "ready_signal"]
            }
        },
        {
            "name": "query_sql",
            "description": "Execute a read-only DuckDB SQL query (SELECT or WITH only) against the TraceDB Vortex store. Use {store} as a placeholder for the store directory path.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sql": {
                        "type": "string",
                        "description": "Read-only SELECT or WITH SQL query. Example: SELECT * FROM read_vortex('{store}/chunk_index.vortex') LIMIT 10"
                    }
                },
                "required": ["sql"]
            }
        }
    ])
}

/// Parse an unsigned 64-bit integer from a JSON value, accepting both JSON numbers and
/// stringified integers (DuckDB 2.0 `-json` serializes `UBIGINT` columns as strings).
fn parse_json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn require_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing or non-string required argument '{key}'"))
}

fn require_u64(args: &Value, key: &str) -> Result<u64> {
    args.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("missing or non-integer required argument '{key}'"))
}

fn require_u16(args: &Value, key: &str) -> Result<u16> {
    let v = require_u64(args, key)?;
    u16::try_from(v).map_err(|_| anyhow!("argument '{key}' out of u16 range: {v}"))
}

fn require_u32(args: &Value, key: &str) -> Result<u32> {
    let v = require_u64(args, key)?;
    u32::try_from(v).map_err(|_| anyhow!("argument '{key}' out of u32 range: {v}"))
}

fn optional_u32(args: &Value, key: &str) -> Result<Option<u32>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| anyhow!("argument '{key}' must be a non-negative integer"))?;
            let val = u32::try_from(n)
                .map_err(|_| anyhow!("argument '{key}' out of u32 range: {n}"))?;
            Ok(Some(val))
        }
    }
}

fn optional_u64(args: &Value, key: &str, default: u64) -> Result<u64> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| anyhow!("argument '{key}' must be a non-negative integer")),
    }
}

fn call_tool(runner: &DuckDbRunner, name: &str, args: &Value) -> Result<Value> {
    match name {
        "find_signals" => {
            let pattern = require_str(args, "pattern")?;
            let rtl_file = match args.get("rtl_file") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_str()
                        .ok_or_else(|| anyhow!("argument 'rtl_file' must be a string"))?,
                ),
            };
            let limit = optional_u32(args, "limit")?.unwrap_or(50).clamp(1, 10_000);
            let query = sql::build_find_signals_sql(&runner.store_dir, pattern, rtl_file, limit);
            runner.query_json(&query)
        }
        "first_new_x" => {
            let min_x_t = optional_u64(args, "min_x_t", 0)?;
            let include_static_x = match args.get("include_static_x") {
                None | Some(Value::Null) => false,
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| anyhow!("argument 'include_static_x' must be a boolean"))?,
            };
            let idx_query = sql::build_first_new_x_sql(&runner.store_dir, min_x_t, include_static_x);
            let idx_rows = runner.query_json(&idx_query)?;
            let Some(first_chunk) = idx_rows.as_array().and_then(|arr| arr.first()) else {
                return Ok(json!({
                    "found": false,
                    "min_x_t": min_x_t,
                    "include_static_x": include_static_x,
                }));
            };

            let module_id = u16::try_from(
                first_chunk
                    .get("module_id")
                    .and_then(parse_json_u64)
                    .ok_or_else(|| anyhow!("chunk_index row missing integer 'module_id'"))?,
            )?;
            let epoch_id = u32::try_from(
                first_chunk
                    .get("epoch_id")
                    .and_then(parse_json_u64)
                    .ok_or_else(|| anyhow!("chunk_index row missing integer 'epoch_id'"))?,
            )?;
            let t_start = first_chunk
                .get("t_start")
                .and_then(parse_json_u64)
                .ok_or_else(|| anyhow!("chunk_index row missing integer 't_start'"))?;
            let tick_step = first_chunk
                .get("tick_step")
                .and_then(parse_json_u64)
                .ok_or_else(|| anyhow!("chunk_index row missing integer 'tick_step'"))?;

            let detail_query = sql::build_first_x_in_epoch_sql(
                &runner.store_dir,
                module_id,
                epoch_id,
                t_start,
                tick_step,
                min_x_t,
            );
            let detail_rows = runner.query_json(&detail_query)?;
            let first_x = detail_rows.as_array().and_then(|arr| arr.first()).cloned();

            Ok(json!({
                "found": first_x.is_some(),
                "chunk": first_chunk,
                "first_x": first_x,
            }))
        }
        "asof_slice" => {
            let module_id = require_u16(args, "module_id")?;
            let target_t = require_u64(args, "target_t")?;
            let signal_id = optional_u32(args, "signal_id")?;
            let epoch_id = match optional_u32(args, "epoch_id")? {
                Some(ep) => ep,
                None => {
                    let lookup_sql = sql::build_epoch_lookup_sql(&runner.store_dir, target_t);
                    let rows = runner.query_json(&lookup_sql)?;
                    let row = rows
                        .as_array()
                        .and_then(|arr| arr.first())
                        .ok_or_else(|| anyhow!("no epoch in chunk_index covers target_t={target_t}"))?;
                    let ep = row
                        .get("epoch_id")
                        .and_then(parse_json_u64)
                        .ok_or_else(|| anyhow!("epoch lookup row missing integer 'epoch_id'"))?;
                    u32::try_from(ep)?
                }
            };
            let query = sql::build_asof_slice_sql(
                &runner.store_dir,
                module_id,
                epoch_id,
                target_t,
                signal_id,
            );
            runner.query_json(&query)
        }
        "handshake_stalls" => {
            let module_id = require_u16(args, "module_id")?;
            let epoch_id = require_u32(args, "epoch_id")?;
            let valid_signal = require_str(args, "valid_signal")?;
            let ready_signal = require_str(args, "ready_signal")?;
            let query = sql::build_handshake_stalls_sql(
                &runner.store_dir,
                module_id,
                epoch_id,
                valid_signal,
                ready_signal,
            );
            runner.query_json(&query)
        }
        "query_sql" => {
            let raw_sql = require_str(args, "sql")?;
            sql::validate_readonly_sql(raw_sql)?;
            let store = sql::escaped_store_path(&runner.store_dir);
            let expanded = raw_sql.replace("{store}", &store);
            sql::validate_readonly_sql(&expanded)?;
            runner.query_json(&expanded)
        }
        other => bail!("unknown tool: {other}"),
    }
}

/// Dispatch a single MCP JSON-RPC 2.0 request.
///
/// Returns `None` for notifications (requests without a response, such as `notifications/initialized`).
pub fn handle_request(runner: &DuckDbRunner, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid Request: missing string 'method'",
        ));
    };

    match method {
        "initialize" => {
            let resp_id = id.unwrap_or(Value::Null);
            Some(ok_response(
                resp_id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "version": SERVER_VERSION
                    }
                }),
            ))
        }
        "notifications/initialized" => None,
        m if m.starts_with("notifications/") && id.is_none() => None,
        "ping" => {
            let resp_id = id.unwrap_or(Value::Null);
            Some(ok_response(resp_id, json!({})))
        }
        "tools/list" => {
            let resp_id = id.unwrap_or(Value::Null);
            Some(ok_response(
                resp_id,
                json!({
                    "tools": tool_definitions()
                }),
            ))
        }
        "tools/call" => {
            let resp_id = id.unwrap_or(Value::Null);
            let Some(params) = req.get("params") else {
                return Some(error_response(
                    resp_id,
                    -32602,
                    "Invalid params: missing 'params' object",
                ));
            };
            let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                return Some(error_response(
                    resp_id,
                    -32602,
                    "Invalid params: missing tool 'name'",
                ));
            };
            let default_args = json!({});
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => &default_args,
                Some(v) => v,
            };

            let result = match call_tool(runner, tool_name, arguments) {
                Ok(data) => {
                    let text = serde_json::to_string_pretty(&data)
                        .unwrap_or_else(|_| data.to_string());
                    json!({
                        "content": [
                            {
                                "type": "text",
                                "text": text
                            }
                        ],
                        "isError": false
                    })
                }
                Err(err) => json!({
                    "content": [
                        {
                            "type": "text",
                            "text": format!("Error: {err:#}")
                        }
                    ],
                    "isError": true
                }),
            };

            Some(ok_response(resp_id, result))
        }
        unknown => {
            let resp_id = id.unwrap_or(Value::Null);
            Some(error_response(
                resp_id,
                -32601,
                format!("Method not found: {unknown}"),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_runner() -> DuckDbRunner {
        DuckDbRunner::new("duckdb", "/tmp/nonexistent-store")
    }

    #[test]
    fn test_initialize() {
        let runner = test_runner();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        });
        let resp = handle_request(&runner, &req).expect("initialize returns a response");
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(resp["result"]["serverInfo"]["name"], "tracedb-mcp");
        assert_eq!(resp["result"]["serverInfo"]["version"], "0.1.0");
        assert_eq!(resp["result"]["capabilities"], json!({ "tools": {} }));
    }

    #[test]
    fn test_notifications_initialized_returns_none() {
        let runner = test_runner();
        let req = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        assert!(handle_request(&runner, &req).is_none());
    }

    #[test]
    fn test_ping() {
        let runner = test_runner();
        let req = json!({
            "jsonrpc": "2.0",
            "id": "p-1",
            "method": "ping"
        });
        let resp = handle_request(&runner, &req).expect("ping returns a response");
        assert_eq!(resp["id"], "p-1");
        assert_eq!(resp["result"], json!({}));
    }

    #[test]
    fn test_tools_list() {
        let runner = test_runner();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        });
        let resp = handle_request(&runner, &req).expect("tools/list returns a response");
        let tools = resp["result"]["tools"]
            .as_array()
            .expect("tools should be an array");
        assert_eq!(tools.len(), 5);
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "find_signals",
                "first_new_x",
                "asof_slice",
                "handshake_stalls",
                "query_sql"
            ]
        );
    }

    #[test]
    fn test_unknown_method_returns_32601() {
        let runner = test_runner();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "resources/list"
        });
        let resp = handle_request(&runner, &req).expect("unknown method returns error");
        assert_eq!(resp["id"], 9);
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[test]
    fn test_query_sql_rejects_write_statement() {
        let runner = test_runner();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 42,
            "method": "tools/call",
            "params": {
                "name": "query_sql",
                "arguments": {
                    "sql": "DROP TABLE signals"
                }
            }
        });
        let resp = handle_request(&runner, &req).expect("tools/call returns a response");
        assert_eq!(resp["id"], 42);
        assert_eq!(resp["result"]["isError"], true);
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert!(text.contains("disallowed") || text.contains("DROP"));

        let chained = json!({
            "jsonrpc": "2.0",
            "id": 43,
            "method": "tools/call",
            "params": {
                "name": "query_sql",
                "arguments": {
                    "sql": "SELECT 1; DELETE FROM signals"
                }
            }
        });
        let resp2 = handle_request(&runner, &chained).expect("tools/call returns a response");
        assert_eq!(resp2["result"]["isError"], true);
    }

    #[test]
    fn test_parse_json_u64_number_and_duckdb_string() {
        assert_eq!(parse_json_u64(&json!(42)), Some(42));
        assert_eq!(parse_json_u64(&json!("200000")), Some(200_000));
        assert_eq!(parse_json_u64(&json!("not_a_num")), None);
        assert_eq!(parse_json_u64(&json!(null)), None);
    }
}
