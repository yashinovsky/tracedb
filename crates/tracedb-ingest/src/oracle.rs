use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::Serialize;
use tracedb_core::bitvec4::BitVec4;
use tracedb_slang::parse_slang_ast_json;
use wellen::{SignalValueRef, TimeTableIdx, simple};

use crate::catalog::build_signal_catalog;
use crate::wellen_conv::bitvec4_from_wellen;

#[derive(Debug, Serialize)]
pub struct ProbeGroundTruth {
    pub signal_id: u32,
    pub module_id: u16,
    pub full_path: String,
    pub bit_width: u16,
    pub is_wide: bool,
    pub target_t: u64,
    pub epoch_id: u32,
    pub expected_val_u64: u64,
    pub expected_xz_u64: u64,
    pub expected_val_hex: Option<String>,
    pub expected_xz_hex: Option<String>,
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Evaluate exact ASOF value of `signal` at simulation timestamp `target_t` directly from `wellen`.
pub fn eval_wellen_asof(
    wave: &simple::Waveform,
    sig_ref: wellen::SignalRef,
    bit_width: u16,
    target_t: u64,
) -> BitVec4 {
    let tt = wave.time_table();
    let t_idx_opt = match tt.binary_search(&target_t) {
        Ok(i) => Some(i as TimeTableIdx),
        Err(0) => None,
        Err(i) => Some((i - 1) as TimeTableIdx),
    };
    let Some(t_idx) = t_idx_opt else {
        return BitVec4::all_x(bit_width);
    };
    let Some(wsig) = wave.get_signal(sig_ref) else {
        return BitVec4::all_x(bit_width);
    };
    let Some(offset) = wsig.get_offset(t_idx) else {
        return BitVec4::all_x(bit_width);
    };
    // Take the last delta-cycle element at that offset (matching our delta-cycle deduplication).
    let last_el = offset.elements.saturating_sub(1);
    match wsig.get_value_at(&offset, last_el) {
        SignalValueRef::BitVec(bvr) => bitvec4_from_wellen(bvr, bit_width),
        _ => BitVec4::all_x(bit_width),
    }
}

/// Generate `num_probes` adversarial + random ASOF probes directly from `wellen` on the source FST.
pub fn generate_probes(
    waveform_path: &Path,
    slang_json_path: &Path,
    epoch_size: u64,
    num_probes: usize,
    seed: u64,
    out_json: &Path,
) -> Result<usize> {
    let slang_map = parse_slang_ast_json(slang_json_path)?;
    let mut wave = simple::read(waveform_path)
        .with_context(|| format!("reading waveform {}", waveform_path.display()))?;
    let catalog = build_signal_catalog(wave.hierarchy(), &slang_map);
    if catalog.signals.is_empty() {
        bail!("catalog has 0 signals");
    }
    let all_refs: Vec<_> = catalog.signals.iter().map(|s| s.wellen_ref).collect();
    wave.load_signals_multi_threaded(&all_refs);

    let tt = wave.time_table();
    let max_t = tt.last().copied().unwrap_or(0);
    let num_epochs = (max_t / epoch_size) + 1;
    let mut rng = StdRng::seed_from_u64(seed);

    let mut probes = Vec::with_capacity(num_probes);
    let wide_indices: Vec<usize> = catalog
        .signals
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_wide)
        .map(|(i, _)| i)
        .collect();

    for i in 0..num_probes {
        let sig_idx = if i < 60 && !wide_indices.is_empty() {
            wide_indices[i % wide_indices.len()]
        } else {
            rng.random_range(0..catalog.signals.len())
        };
        let sig = &catalog.signals[sig_idx];

        let target_t = match i % 10 {
            0 => 0,                                                       // t = 0
            1 => max_t,                                                   // end of trace
            2 => (rng.random_range(0..num_epochs) * epoch_size).min(max_t), // exact epoch start
            3 => {
                let e = rng.random_range(1..=num_epochs.max(1));
                (e * epoch_size).saturating_sub(1).min(max_t)             // epoch_end - 1
            }
            4 => {
                // Exact transition timestamp from time_table
                tt[rng.random_range(0..tt.len())]
            }
            _ => rng.random_range(0..=max_t),                             // arbitrary mid-epoch
        };

        let bv = eval_wellen_asof(&wave, sig.wellen_ref, sig.bit_width, target_t);
        probes.push(ProbeGroundTruth {
            signal_id: sig.signal_id,
            module_id: sig.module_id,
            full_path: sig.full_path.clone(),
            bit_width: sig.bit_width,
            is_wide: sig.is_wide,
            target_t,
            epoch_id: (target_t / epoch_size) as u32,
            expected_val_u64: bv.val_u64,
            expected_xz_u64: bv.xz_u64,
            expected_val_hex: bv.val_bin.as_deref().map(to_hex),
            expected_xz_hex: bv.xz_bin.as_deref().map(to_hex),
        });
    }

    let json = serde_json::to_string_pretty(&probes)?;
    std::fs::write(out_json, json)?;
    Ok(probes.len())
}

#[derive(Debug, Serialize)]
pub struct WellenBenchResult {
    pub waveform: String,
    pub open_and_load_all_ms: f64,
    pub q1_asof_single_ms: f64,
    pub q2_asof_module_ms: f64,
    pub q3_first_x_ms: f64,
    pub q3_first_x_time: Option<u64>,
    pub q3_first_x_signal: Option<String>,
    pub q4_stall_intervals: u64,
    pub q4_stalled_ticks: u64,
    pub q4_stall_ms: f64,
}

/// Run direct `wellen` FST/VCD baseline timings (load, Q1, Q2, Q3 first_X, Q4 stall scan).
#[allow(clippy::too_many_arguments)]
pub fn bench_wellen(
    waveform_path: &Path,
    slang_json_path: &Path,
    target_t: u64,
    min_x_t: u64,
    q4_t_start: u64,
    q4_t_end: u64,
    target_signal_name: &str,
    q4_valid_name: &str,
    q4_ready_name: &str,
) -> Result<WellenBenchResult> {
    // Parse slang JSON outside wellen's load timer so FST/VCD isn't charged for AST JSON parsing.
    let slang_map = parse_slang_ast_json(slang_json_path)?;

    let t_open = Instant::now();
    let mut wave = simple::read(waveform_path)?;
    let catalog = build_signal_catalog(wave.hierarchy(), &slang_map);
    let all_refs: Vec<_> = catalog.signals.iter().map(|s| s.wellen_ref).collect();
    wave.load_signals_multi_threaded(&all_refs);
    let open_and_load_all_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    // Pick target signal and its owning module
    let target_sig = catalog
        .signals
        .iter()
        .find(|s| s.signal_name == target_signal_name || s.full_path == target_signal_name)
        .or_else(|| catalog.signals.first())
        .context("no signals in catalog")?;
    let target_mod = target_sig.module_id;

    // Q1: Single-signal ASOF (average over 20 runs)
    let t_q1 = Instant::now();
    for _ in 0..20 {
        let _ = std::hint::black_box(eval_wellen_asof(
            &wave,
            target_sig.wellen_ref,
            target_sig.bit_width,
            target_t,
        ));
    }
    let q1_asof_single_ms = (t_q1.elapsed().as_secs_f64() * 1000.0) / 20.0;

    // Q2: Full-module ASOF
    let mod_sigs: Vec<_> = catalog
        .signals
        .iter()
        .filter(|s| s.module_id == target_mod)
        .collect();
    let t_q2 = Instant::now();
    for _ in 0..5 {
        for s in &mod_sigs {
            let _ = std::hint::black_box(eval_wellen_asof(
                &wave,
                s.wellen_ref,
                s.bit_width,
                target_t,
            ));
        }
    }
    let q2_asof_module_ms = (t_q2.elapsed().as_secs_f64() * 1000.0) / 5.0;

    // Q3: Full-trace first_X scan (t >= min_x_t) across all signals
    let tt = wave.time_table();
    let t_q3 = Instant::now();
    let mut first_x: Option<(u64, String)> = None;
    for s in &catalog.signals {
        if let Some(wsig) = wave.get_signal(s.wellen_ref) {
            for (t_idx, val_ref) in wsig.iter_changes() {
                let t = tt[t_idx as usize];
                if t < min_x_t {
                    continue;
                }
                if let Some((best_t, _)) = first_x
                    && t >= best_t
                {
                    break;
                }
                if let SignalValueRef::BitVec(bvr) = val_ref {
                    let bv = bitvec4_from_wellen(bvr, s.bit_width);
                    if bv.has_x {
                        first_x = Some((t, s.full_path.clone()));
                        break;
                    }
                }
            }
        }
    }
    let q3_first_x_ms = t_q3.elapsed().as_secs_f64() * 1000.0;

    // Q4: Exact half-open [t, next_t) stalled intervals (valid==1 && xz==0 && ready==0 && xz==0)
    // across [q4_t_start, q4_t_end), incorporating carry-in state at q4_t_start and both valid & ready edges.
    let sig_valid = catalog
        .signals
        .iter()
        .find(|s| s.signal_name == q4_valid_name || s.full_path == q4_valid_name);
    let sig_ready = catalog
        .signals
        .iter()
        .find(|s| s.signal_name == q4_ready_name || s.full_path == q4_ready_name);
    let t_q4 = Instant::now();
    let mut stall_intervals = 0u64;
    let mut stalled_ticks = 0u64;
    if let (Some(sv), Some(sr)) = (sig_valid, sig_ready)
        && let (Some(wv), Some(wr)) = (wave.get_signal(sv.wellen_ref), wave.get_signal(sr.wellen_ref))
    {
        let mut grid: std::collections::BTreeMap<u64, (Option<BitVec4>, Option<BitVec4>)> =
            std::collections::BTreeMap::new();
        let v0 = eval_wellen_asof(&wave, sv.wellen_ref, sv.bit_width, q4_t_start);
        let r0 = eval_wellen_asof(&wave, sr.wellen_ref, sr.bit_width, q4_t_start);
        grid.insert(q4_t_start, (Some(v0), Some(r0)));

        for (t_idx, val_ref) in wv.iter_changes() {
            let t = tt[t_idx as usize];
            if t <= q4_t_start || t >= q4_t_end {
                continue;
            }
            if let SignalValueRef::BitVec(bvr) = val_ref {
                grid.entry(t).or_default().0 = Some(bitvec4_from_wellen(bvr, sv.bit_width));
            }
        }
        for (t_idx, val_ref) in wr.iter_changes() {
            let t = tt[t_idx as usize];
            if t <= q4_t_start || t >= q4_t_end {
                continue;
            }
            if let SignalValueRef::BitVec(bvr) = val_ref {
                grid.entry(t).or_default().1 = Some(bitvec4_from_wellen(bvr, sr.bit_width));
            }
        }

        let mut cur_v = BitVec4::all_x(sv.bit_width);
        let mut cur_r = BitVec4::all_x(sr.bit_width);
        let entries: Vec<_> = grid.into_iter().collect();
        for i in 0..entries.len() {
            let (t, (vo, ro)) = &entries[i];
            if let Some(v) = vo {
                cur_v = v.clone();
            }
            if let Some(r) = ro {
                cur_r = r.clone();
            }
            let next_t = if i + 1 < entries.len() {
                entries[i + 1].0
            } else {
                q4_t_end
            };
            if cur_v.xz_u64 == 0 && cur_v.val_u64 == 1 && cur_r.xz_u64 == 0 && cur_r.val_u64 == 0 {
                stall_intervals += 1;
                stalled_ticks += next_t.saturating_sub(*t);
            }
        }
    }
    let q4_stall_ms = t_q4.elapsed().as_secs_f64() * 1000.0;

    Ok(WellenBenchResult {
        waveform: waveform_path.display().to_string(),
        open_and_load_all_ms,
        q1_asof_single_ms,
        q2_asof_module_ms,
        q3_first_x_ms,
        q3_first_x_time: first_x.as_ref().map(|(t, _)| *t),
        q3_first_x_signal: first_x.map(|(_, s)| s),
        q4_stall_intervals: stall_intervals,
        q4_stalled_ticks: stalled_ticks,
        q4_stall_ms,
    })
}
