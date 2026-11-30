use std::collections::{BTreeMap, HashMap};

use tracedb_core::writer::SignalRecord;
use tracedb_slang::{SlangSignalInfo, lookup_slang_signal, normalize_path};
use wellen::{Hierarchy, ScopeRef, SignalEncoding, SignalRef, VarType};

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

impl CatalogSignal {
    pub fn to_signal_record(&self) -> SignalRecord {
        SignalRecord {
            signal_id: self.signal_id,
            module_id: self.module_id,
            module_path: self.module_path.clone(),
            signal_name: self.signal_name.clone(),
            full_path: self.full_path.clone(),
            bit_width: self.bit_width,
            is_wide: self.is_wide,
            rtl_file: self.rtl_file.clone(),
            rtl_line: self.rtl_line,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SignalCatalog {
    pub signals: Vec<CatalogSignal>,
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

    pub fn signal_records(&self) -> Vec<SignalRecord> {
        self.signals
            .iter()
            .map(CatalogSignal::to_signal_record)
            .collect()
    }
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

            let slang_hit = lookup_slang_signal(slang_map, &norm_full);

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
