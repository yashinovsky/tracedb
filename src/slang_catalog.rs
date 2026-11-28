use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;
use wellen::{Hierarchy, ScopeRef, SignalEncoding, SignalRef, VarType};

#[derive(Debug, Clone)]
pub struct SlangSignalInfo {
    pub module_path: String,
    #[allow(dead_code)]
    pub signal_name: String,
    #[allow(dead_code)]
    pub bit_width: u16,
    pub rtl_file: Option<String>,
    pub rtl_line: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct CatalogSignal {
    pub signal_id: u32,
    pub module_id: u16,
    pub module_path: String,
    pub signal_name: String,
    pub full_path: String,
    pub bit_width: u16,
    pub is_wide: bool,
    pub rtl_file: Option<String>,
    pub rtl_line: Option<u32>,
    pub wellen_ref: SignalRef,
}

#[derive(Debug, Clone)]
pub struct SignalCatalog {
    pub signals: Vec<CatalogSignal>,
    #[allow(dead_code)]
    pub module_paths: BTreeMap<u16, String>,
    pub matched_signals: usize,
    pub unmatched_signals: usize,
    pub total_waveform_signals: usize,
}

impl SignalCatalog {
    pub fn match_ratio(&self) -> f64 {
        if self.total_waveform_signals == 0 {
            1.0
        } else {
            self.matched_signals as f64 / self.total_waveform_signals as f64
        }
    }
}

/// Parse `slang --ast-json-source-info --ast-json-detailed-types` into a map keyed by `full_path`.
pub fn parse_slang_ast_json(path: &Path) -> Result<HashMap<String, SlangSignalInfo>> {
    let f = File::open(path).with_context(|| format!("opening slang JSON {}", path.display()))?;
    let root: Value =
        serde_json::from_reader(BufReader::new(f)).context("parsing slang AST JSON")?;

    // Pass 1: Index all InstanceBody objects by `addr` because slang deduplicates
    // identical parameterized module bodies as string refs like "4860068548232 rvdffs".
    let mut body_by_addr: HashMap<u64, &Value> = HashMap::new();
    collect_instance_bodies(&root, &mut body_by_addr);

    // Pass 2: Walk hierarchy resolving both inline and deduplicated InstanceBody refs.
    let mut map = HashMap::new();
    if let Some(design) = root.get("design") {
        walk_slang_node(design, "", &body_by_addr, &mut map);
    } else {
        walk_slang_node(&root, "", &body_by_addr, &mut map);
    }
    Ok(map)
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

fn normalize_path(path: &str) -> String {
    let stripped = path.strip_prefix("TOP.").unwrap_or(path);
    stripped.replace('\\', "")
}

/// Align `wellen::Hierarchy` variables with `slang` AST metadata.
/// Produces one canonical row per unique `wellen::SignalRef`, sorted by `(module_id, full_path)`.
pub fn build_signal_catalog(
    hierarchy: &Hierarchy,
    slang_map: &HashMap<String, SlangSignalInfo>,
) -> SignalCatalog {
    struct RawEntry {
        module_path: String,
        signal_name: String,
        full_path: String,
        bit_width: u16,
        rtl_file: Option<String>,
        rtl_line: Option<u32>,
        wellen_ref: SignalRef,
        matched: bool,
        depth: usize,
    }

    let mut by_ref: HashMap<SignalRef, RawEntry> = HashMap::new();

    fn visit_scope(
        hierarchy: &Hierarchy,
        scope_ref: ScopeRef,
        parent_path: &str,
        slang_map: &HashMap<String, SlangSignalInfo>,
        by_ref: &mut HashMap<SignalRef, RawEntry>,
    ) {
        let scope = &hierarchy[scope_ref];
        let scope_name = scope.name(hierarchy);
        let cur_path = if parent_path.is_empty() {
            scope_name.to_string()
        } else if scope_name.is_empty() {
            parent_path.to_string()
        } else {
            format!("{parent_path}.{scope_name}")
        };

        for var_ref in scope.vars(hierarchy) {
            let var = &hierarchy[var_ref];
            // Skip compile-time HDL parameters/localparams (e.g., iverilog FST constants).
            if matches!(var.var_type(), VarType::Parameter) {
                continue;
            }
            let bit_width = match var.signal_encoding(hierarchy) {
                SignalEncoding::BitVector(n) if n > 0 => n.min(u16::MAX as u32) as u16,
                _ => continue,
            };
            let var_name = var.name(hierarchy).to_string();
            let raw_full = if cur_path.is_empty() {
                var_name.clone()
            } else {
                format!("{cur_path}.{var_name}")
            };
            let norm_full = normalize_path(&raw_full);
            let norm_mod = normalize_path(&cur_path);
            let depth = norm_full.matches('.').count();

            let slang_hit = slang_map
                .get(&norm_full)
                .or_else(|| {
                    // Strip trailing bit-select / unpacked-array suffix like "foo.[0]" or "foo[31:0]"
                    norm_full
                        .rsplit_once('[')
                        .map(|(base, _)| base.trim_end_matches('.'))
                        .and_then(|base| slang_map.get(base))
                })
                .or_else(|| {
                    // Walk up nested Verilator --trace-structs fields (e.g. "a.b.c.field" -> "a")
                    let mut cur = norm_full.as_str();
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
                });

            let (matched, mod_path, sig_name, rtl_file, rtl_line) = match slang_hit {
                Some(info) => {
                    let unique_name = norm_full
                        .strip_prefix(&format!("{}.", info.module_path))
                        .unwrap_or(&var_name)
                        .to_string();
                    (
                        true,
                        info.module_path.clone(),
                        unique_name,
                        info.rtl_file.clone(),
                        info.rtl_line,
                    )
                }
                None => (false, norm_mod, var_name, None, None),
            };

            let sref = var.signal_ref();
            let candidate = RawEntry {
                module_path: mod_path,
                signal_name: sig_name,
                full_path: norm_full,
                bit_width,
                rtl_file,
                rtl_line,
                wellen_ref: sref,
                matched,
                depth,
            };

            // If multiple hierarchy aliases share one SignalRef, prefer matched & deeper RTL instance.
            let replace = match by_ref.get(&sref) {
                None => true,
                Some(prev) => {
                    (candidate.matched && !prev.matched)
                        || (candidate.matched == prev.matched && candidate.depth > prev.depth)
                }
            };
            if replace {
                by_ref.insert(sref, candidate);
            }
        }

        for child in scope.scopes(hierarchy) {
            visit_scope(hierarchy, child, &cur_path, slang_map, by_ref);
        }
    }

    for top_scope in hierarchy.scopes() {
        visit_scope(hierarchy, top_scope, "", slang_map, &mut by_ref);
    }

    // Assign module_ids by unique hierarchy scope (`module_path`), preserving module-level
    // zone pruning even for unmatched Verilator shim/interface wires instead of lumping them
    // into a single `module_id = 0` bucket. (`matched` / `rtl_file` / `rtl_line` still reflect
    // strict `slang` AST coverage.)
    let mut mod_set: BTreeMap<String, u16> = BTreeMap::new();
    for entry in by_ref.values() {
        if !entry.module_path.is_empty() {
            mod_set.entry(entry.module_path.clone()).or_insert(0);
        }
    }
    let mut module_paths: BTreeMap<u16, String> = BTreeMap::new();
    module_paths.insert(0, "__root__".to_string());
    for (idx, (mpath, mid)) in mod_set.iter_mut().enumerate() {
        let id = (idx + 1) as u16;
        *mid = id;
        module_paths.insert(id, mpath.clone());
    }

    let mut entries: Vec<(u16, RawEntry)> = by_ref
        .into_values()
        .map(|e| {
            let mid = *mod_set.get(&e.module_path).unwrap_or(&0);
            (mid, e)
        })
        .collect();

    entries.sort_by(|(m1, a), (m2, b)| m1.cmp(m2).then_with(|| a.full_path.cmp(&b.full_path)));

    let mut matched_signals = 0usize;
    let mut unmatched_signals = 0usize;
    let mut signals = Vec::with_capacity(entries.len());

    for (idx, (module_id, e)) in entries.into_iter().enumerate() {
        if e.matched {
            matched_signals += 1;
        } else {
            unmatched_signals += 1;
        }
        signals.push(CatalogSignal {
            signal_id: idx as u32,
            module_id,
            module_path: e.module_path,
            signal_name: e.signal_name,
            full_path: e.full_path,
            bit_width: e.bit_width,
            is_wide: e.bit_width > 64,
            rtl_file: e.rtl_file,
            rtl_line: e.rtl_line,
            wellen_ref: e.wellen_ref,
        });
    }

    let total_waveform_signals = signals.len();
    SignalCatalog {
        signals,
        module_paths,
        matched_signals,
        unmatched_signals,
        total_waveform_signals,
    }
}
