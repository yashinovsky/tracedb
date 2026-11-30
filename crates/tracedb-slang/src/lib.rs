use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlangSignalInfo {
    pub module_path: String,
    pub signal_name: String,
    pub bit_width: u16,
    pub rtl_file: Option<String>,
    pub rtl_line: Option<u32>,
}

/// Parse `slang --ast-json-source-info --ast-json-detailed-types` from a JSON file on disk
/// into a map keyed by canonical `full_path`.
pub fn parse_slang_ast_json(path: &Path) -> Result<HashMap<String, SlangSignalInfo>> {
    let f = File::open(path).with_context(|| format!("opening slang JSON {}", path.display()))?;
    let root: Value =
        serde_json::from_reader(BufReader::new(f)).context("parsing slang AST JSON")?;
    Ok(parse_slang_ast_value(&root))
}

/// Parse an already-deserialized slang AST JSON `Value` into a map keyed by canonical `full_path`.
pub fn parse_slang_ast_value(root: &Value) -> HashMap<String, SlangSignalInfo> {
    // Pass 1: Index all InstanceBody objects by `addr` because slang deduplicates
    // identical parameterized module bodies as string refs like "4860068548232 rvdffs".
    let mut body_by_addr: HashMap<u64, &Value> = HashMap::new();
    collect_instance_bodies(root, &mut body_by_addr);

    // Pass 2: Walk hierarchy resolving both inline and deduplicated InstanceBody refs.
    let mut map = HashMap::new();
    if let Some(design) = root.get("design") {
        walk_slang_node(design, "", &body_by_addr, &mut map);
    } else {
        walk_slang_node(root, "", &body_by_addr, &mut map);
    }
    map
}

/// Normalize simulator waveform signal paths by stripping Verilator's `TOP.` prefix and
/// backslash escapes.
pub fn normalize_path(path: &str) -> String {
    let stripped = path.strip_prefix("TOP.").unwrap_or(path);
    stripped.replace('\\', "")
}

/// Resolve a normalized waveform signal path against the slang AST map:
/// 1. Exact match
/// 2. Strip trailing bit-select / unpacked-array suffix (`foo.[0]`, `foo[31:0]`)
/// 3. Walk up to 4 levels of parent segments for Verilator `--trace-structs` flattened fields
pub fn lookup_slang_signal<'a>(
    slang_map: &'a HashMap<String, SlangSignalInfo>,
    norm_full: &str,
) -> Option<&'a SlangSignalInfo> {
    slang_map
        .get(norm_full)
        .or_else(|| {
            norm_full
                .rsplit_once('[')
                .map(|(base, _)| base.trim_end_matches('.'))
                .and_then(|base| slang_map.get(base))
        })
        .or_else(|| {
            let mut cur = norm_full;
            for _ in 0..4 {
                let Some((parent, _)) = cur.rsplit_once('.') else {
                    break;
                };
                if let Some(hit) = slang_map.get(parent) {
                    return Some(hit);
                }
                cur = parent;
            }
            None
        })
}

fn collect_instance_bodies<'a>(node: &'a Value, bodies: &mut HashMap<u64, &'a Value>) {
    match node {
        Value::Object(obj) => {
            if obj.get("kind").and_then(|v| v.as_str()) == Some("InstanceBody")
                && let Some(addr) = obj.get("addr").and_then(|v| v.as_u64())
            {
                bodies.insert(addr, node);
            }
            for v in obj.values() {
                collect_instance_bodies(v, bodies);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_instance_bodies(item, bodies);
            }
        }
        _ => {}
    }
}

fn walk_slang_node(
    node: &Value,
    current_scope: &str,
    body_by_addr: &HashMap<u64, &Value>,
    out: &mut HashMap<String, SlangSignalInfo>,
) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");

    match kind {
        "Instance" => {
            let next_scope = if current_scope.is_empty() {
                name.to_string()
            } else if name.is_empty() {
                current_scope.to_string()
            } else {
                format!("{current_scope}.{name}")
            };
            if let Some(body) = obj.get("body") {
                if body.is_object() {
                    walk_slang_node(body, &next_scope, body_by_addr, out);
                } else if let Some(ref_str) = body.as_str()
                    && let Some(addr_str) = ref_str.split_whitespace().next()
                    && let Ok(addr) = addr_str.parse::<u64>()
                    && let Some(target_body) = body_by_addr.get(&addr)
                {
                    walk_slang_node(target_body, &next_scope, body_by_addr, out);
                }
            }
        }
        "GenerateBlockArray" => {
            let base_scope = if name.is_empty() {
                current_scope.to_string()
            } else if current_scope.is_empty() {
                name.to_string()
            } else {
                format!("{current_scope}.{name}")
            };
            if let Some(members) = obj.get("members").and_then(|v| v.as_array()) {
                let mut block_idx: usize = 0;
                for m in members {
                    if m.get("kind").and_then(|v| v.as_str()) == Some("GenerateBlock") {
                        if m.get("isUninstantiated").and_then(|v| v.as_bool()) == Some(true) {
                            continue;
                        }
                        let elem_scope = format!("{base_scope}[{block_idx}]");
                        block_idx += 1;
                        if let Some(sub) = m.get("members").and_then(|v| v.as_array()) {
                            for sm in sub {
                                walk_slang_node(sm, &elem_scope, body_by_addr, out);
                            }
                        }
                    }
                }
            }
        }
        "GenerateBlock" => {
            if obj.get("isUninstantiated").and_then(|v| v.as_bool()) == Some(true) {
                return;
            }
            let next_scope = if name.is_empty() {
                current_scope.to_string()
            } else if current_scope.is_empty() {
                name.to_string()
            } else {
                format!("{current_scope}.{name}")
            };
            if let Some(members) = obj.get("members").and_then(|v| v.as_array()) {
                for m in members {
                    walk_slang_node(m, &next_scope, body_by_addr, out);
                }
            }
        }
        "Variable" | "Net" => {
            if !name.is_empty() && !current_scope.is_empty() {
                let bit_width = obj.get("type").map(extract_bit_width).unwrap_or(1);
                if bit_width > 0 {
                    let full_path = format!("{current_scope}.{name}");
                    let rtl_file = obj
                        .get("source_file")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let rtl_line = obj
                        .get("source_line")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as u32);
                    out.entry(full_path).or_insert(SlangSignalInfo {
                        module_path: current_scope.to_string(),
                        signal_name: name.to_string(),
                        bit_width,
                        rtl_file,
                        rtl_line,
                    });
                }
            }
        }
        _ => {
            if let Some(members) = obj.get("members").and_then(|v| v.as_array()) {
                for m in members {
                    walk_slang_node(m, current_scope, body_by_addr, out);
                }
            }
        }
    }
}

fn extract_bit_width(ty: &Value) -> u16 {
    let Some(obj) = ty.as_object() else {
        return 1;
    };
    let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "ScalarType" => 1,
        "PackedArrayType" => {
            let elem = obj
                .get("elementType")
                .map(extract_bit_width)
                .unwrap_or(1) as u32;
            let range_len = obj
                .get("range")
                .and_then(|v| v.as_str())
                .and_then(parse_range_len)
                .unwrap_or(1);
            (elem.saturating_mul(range_len)).min(u16::MAX as u32) as u16
        }
        "PredefinedIntegerType" => {
            match obj.get("name").and_then(|v| v.as_str()).unwrap_or("") {
                "byte" => 8,
                "shortint" => 16,
                "longint" | "time" => 64,
                _ => 32,
            }
        }
        "FixedSizeUnpackedArrayType" => obj
            .get("elementType")
            .map(extract_bit_width)
            .unwrap_or(0),
        "StringType" | "FloatingType" => 0,
        _ => 1,
    }
}

fn parse_range_len(s: &str) -> Option<u32> {
    let trimmed = s.trim().trim_start_matches('[').trim_end_matches(']');
    let (a, b) = trimmed.split_once(':')?;
    let hi: i64 = a.trim().parse().ok()?;
    let lo: i64 = b.trim().parse().ok()?;
    Some((hi - lo).unsigned_abs() as u32 + 1)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn test_inline_and_deduplicated_instance_bodies() {
        let ast = json!({
            "design": {
                "kind": "Root",
                "members": [
                    {
                        "kind": "Instance",
                        "name": "top",
                        "body": {
                            "kind": "InstanceBody",
                            "addr": 100,
                            "members": [
                                {
                                    "kind": "Instance",
                                    "name": "u_ff0",
                                    "body": {
                                        "kind": "InstanceBody",
                                        "addr": 4860068548232u64,
                                        "members": [
                                            {
                                                "kind": "Variable",
                                                "name": "q",
                                                "source_file": "rtl/rvdffs.sv",
                                                "source_line": 24,
                                                "type": {
                                                    "kind": "PackedArrayType",
                                                    "range": "[31:0]",
                                                    "elementType": { "kind": "ScalarType" }
                                                }
                                            }
                                        ]
                                    }
                                },
                                {
                                    "kind": "Instance",
                                    "name": "u_ff1",
                                    "body": "4860068548232 rvdffs"
                                }
                            ]
                        }
                    }
                ]
            }
        });

        let map = parse_slang_ast_value(&ast);
        let q0 = map.get("top.u_ff0.q").expect("missing inline instance");
        assert_eq!(q0.module_path, "top.u_ff0");
        assert_eq!(q0.signal_name, "q");
        assert_eq!(q0.bit_width, 32);
        assert_eq!(q0.rtl_file.as_deref(), Some("rtl/rvdffs.sv"));
        assert_eq!(q0.rtl_line, Some(24));

        let q1 = map
            .get("top.u_ff1.q")
            .expect("missing deduplicated InstanceBody ref");
        assert_eq!(q1.module_path, "top.u_ff1");
        assert_eq!(q1.bit_width, 32);
        assert_eq!(q1.rtl_file.as_deref(), Some("rtl/rvdffs.sv"));
        assert_eq!(q1.rtl_line, Some(24));
    }

    #[test]
    fn test_generate_block_array_and_uninstantiated_skip() {
        let ast = json!({
            "kind": "Instance",
            "name": "top",
            "body": {
                "kind": "InstanceBody",
                "members": [
                    {
                        "kind": "GenerateBlockArray",
                        "name": "gen_lanes",
                        "members": [
                            {
                                "kind": "GenerateBlock",
                                "isUninstantiated": false,
                                "members": [
                                    { "kind": "Net", "name": "valid", "type": { "kind": "ScalarType" } }
                                ]
                            },
                            {
                                "kind": "GenerateBlock",
                                "isUninstantiated": true,
                                "members": [
                                    { "kind": "Net", "name": "dead_wire", "type": { "kind": "ScalarType" } }
                                ]
                            },
                            {
                                "kind": "GenerateBlock",
                                "members": [
                                    { "kind": "Net", "name": "valid", "type": { "kind": "ScalarType" } }
                                ]
                            }
                        ]
                    },
                    {
                        "kind": "GenerateBlock",
                        "name": "gen_disabled",
                        "isUninstantiated": true,
                        "members": [
                            { "kind": "Variable", "name": "ghost", "type": { "kind": "ScalarType" } }
                        ]
                    }
                ]
            }
        });

        let map = parse_slang_ast_value(&ast);
        assert!(map.contains_key("top.gen_lanes[0].valid"));
        assert!(map.contains_key("top.gen_lanes[1].valid"));
        assert!(!map.contains_key("top.gen_lanes[1].dead_wire"));
        assert!(!map.contains_key("top.gen_lanes[2].valid"));
        assert!(!map.contains_key("top.gen_disabled.ghost"));
    }

    #[test]
    fn test_packed_array_bit_widths() {
        let ast = json!({
            "kind": "Instance",
            "name": "top",
            "body": {
                "kind": "InstanceBody",
                "members": [
                    {
                        "kind": "Variable",
                        "name": "vec32",
                        "type": {
                            "kind": "PackedArrayType",
                            "range": "[31:0]",
                            "elementType": { "kind": "ScalarType" }
                        }
                    },
                    {
                        "kind": "Variable",
                        "name": "mat_4x8",
                        "type": {
                            "kind": "PackedArrayType",
                            "range": "[3:0]",
                            "elementType": {
                                "kind": "PackedArrayType",
                                "range": "[7:0]",
                                "elementType": { "kind": "ScalarType" }
                            }
                        }
                    },
                    {
                        "kind": "Variable",
                        "name": "msg",
                        "type": { "kind": "StringType" }
                    }
                ]
            }
        });

        let map = parse_slang_ast_value(&ast);
        assert_eq!(map.get("top.vec32").unwrap().bit_width, 32);
        assert_eq!(map.get("top.mat_4x8").unwrap().bit_width, 32);
        assert!(!map.contains_key("top.msg"));
    }

    #[test]
    fn test_normalize_path() {
        assert_eq!(normalize_path("TOP.ibex_top.u_core.pc"), "ibex_top.u_core.pc");
        assert_eq!(normalize_path("TOP.\\esc_mod .sig\\name"), "esc_mod .signame");
        assert_eq!(normalize_path("tb.dut.clk"), "tb.dut.clk");
    }

    #[test]
    fn test_lookup_slang_signal_fallbacks() {
        let mut map = HashMap::new();
        map.insert(
            "top.alu.req".to_string(),
            SlangSignalInfo {
                module_path: "top.alu".into(),
                signal_name: "req".into(),
                bit_width: 64,
                rtl_file: Some("rtl/alu.sv".into()),
                rtl_line: Some(12),
            },
        );
        map.insert(
            "top.alu.mem".to_string(),
            SlangSignalInfo {
                module_path: "top.alu".into(),
                signal_name: "mem".into(),
                bit_width: 32,
                rtl_file: Some("rtl/alu.sv".into()),
                rtl_line: Some(20),
            },
        );

        // Exact match
        assert_eq!(
            lookup_slang_signal(&map, "top.alu.req").unwrap().rtl_line,
            Some(12)
        );
        // Bit-select and unpacked-array suffix stripping
        assert_eq!(
            lookup_slang_signal(&map, "top.alu.mem[31:0]")
                .unwrap()
                .rtl_line,
            Some(20)
        );
        assert_eq!(
            lookup_slang_signal(&map, "top.alu.mem.[0]")
                .unwrap()
                .rtl_line,
            Some(20)
        );
        // Verilator --trace-structs parent walk (1..4 levels)
        assert_eq!(
            lookup_slang_signal(&map, "top.alu.req.hdr.addr.word.lsb")
                .unwrap()
                .rtl_line,
            Some(12)
        );
        // 5 levels deep exceeds the 4-level cap
        assert!(lookup_slang_signal(&map, "top.alu.req.a.b.c.d.e").is_none());
    }
}
