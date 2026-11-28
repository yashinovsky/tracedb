use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use vortex::VortexSessionDefault;
use vortex::session::VortexSession;
use wellen::{SignalValueRef, simple};

use crate::baselines::parquet_io::{ParquetOptions, write_parquet_batch};
use crate::bitvec4::BitVec4;
use crate::slang_catalog::{SignalCatalog, build_signal_catalog, parse_slang_ast_json};
use crate::vortex_io::{
    ChunkIndexRow, EventColumns, build_vortex_strategy, catalog_to_batch, chunk_index_to_batch,
    write_vortex_batch,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Vortex,
    Parquet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VortexCompression {
    Default,
    Compact,
}

impl VortexCompression {
    pub fn is_compact(self) -> bool {
        matches!(self, Self::Compact)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Compact => "compact",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Manifest {
    pub format: String,
    pub compression: String,
    pub schema_version: String,
    pub vortex_crate_version: String,
    pub source_waveform: String,
    pub slang_json: String,
    pub epoch_size: u64,
    pub total_time: u64,
    pub num_epochs: u32,
    pub total_events: u64,
    pub matched_signals: usize,
    pub unmatched_signals: usize,
    pub total_waveform_signals: usize,
    pub match_ratio: f64,
    pub ingest_wall_ms: u128,
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

pub fn compute_tick_step(t_start: u64, timestamps: &[u64]) -> u64 {
    let mut g = 0u64;
    for &t in timestamps {
        let d = t.saturating_sub(t_start);
        if d > 0 {
            g = if g == 0 { d } else { gcd_u64(g, d) };
            if g == 1 {
                return 1;
            }
        }
    }
    if g == 0 { 1 } else { g }
}

#[derive(Default)]
struct ModEpochStats {
    event_count: u64,
    has_x: bool,
    has_z: bool,
    first_x_time: Option<u64>,
    last_x_time: Option<u64>,
    has_new_x: bool,
    first_new_x_time: Option<u64>,
    last_new_x_time: Option<u64>,
}

impl ModEpochStats {
    #[inline]
    fn record_x_z(&mut self, t: u64, has_x: bool, has_z: bool, is_new_x: bool) {
        if has_x {
            self.has_x = true;
            self.first_x_time = Some(match self.first_x_time {
                Some(prev) => prev.min(t),
                None => t,
            });
            self.last_x_time = Some(match self.last_x_time {
                Some(prev) => prev.max(t),
                None => t,
            });
            if is_new_x {
                self.has_new_x = true;
                self.first_new_x_time = Some(match self.first_new_x_time {
                    Some(prev) => prev.min(t),
                    None => t,
                });
                self.last_new_x_time = Some(match self.last_new_x_time {
                    Some(prev) => prev.max(t),
                    None => t,
                });
            }
        }
        if has_z {
            self.has_z = true;
        }
    }
}

pub async fn run_ingest(
    waveform_path: &Path,
    slang_json_path: &Path,
    epoch_size: u64,
    out_dir: &Path,
    format: OutputFormat,
    compression: VortexCompression,
    parquet_opts: ParquetOptions,
) -> Result<Manifest> {
    let t0 = Instant::now();
    tokio::fs::create_dir_all(out_dir).await?;

    let slang_map = parse_slang_ast_json(slang_json_path)?;
    let mut wave = simple::read(waveform_path)
        .with_context(|| format!("reading waveform {}", waveform_path.display()))?;
    let catalog: SignalCatalog = build_signal_catalog(wave.hierarchy(), &slang_map);

    let all_refs: Vec<_> = catalog.signals.iter().map(|s| s.wellen_ref).collect();
    wave.load_signals_multi_threaded(&all_refs);

    let time_table = wave.time_table();
    let max_time = time_table.last().copied().unwrap_or(0);
    let num_epochs: u32 = ((max_time / epoch_size) + 1) as u32;

    let ext = match format {
        OutputFormat::Vortex => "vortex",
        OutputFormat::Parquet => "parquet",
    };
    let session = VortexSession::default();
    let vtx_strategy = build_vortex_strategy(&session, compression.is_compact());

    // Write signals catalog
    let sig_batch = catalog_to_batch(&catalog)?;
    let sig_path = out_dir.join(format!("signals.{ext}"));
    match format {
        OutputFormat::Vortex => {
            write_vortex_batch(&session, vtx_strategy.clone(), sig_batch, &sig_path).await?;
        }
        OutputFormat::Parquet => {
            write_parquet_batch(&sig_batch, &sig_path, parquet_opts)?;
        }
    }

    // Prepare rolling epoch batches to bound peak RAM on 10M-cycle traces
    let batch_window: u32 = 128;
    let mut chunk_index_rows: Vec<ChunkIndexRow> = Vec::new();
    let mut total_events: u64 = 0;

    // Pre-decode per-signal change streams cursor index across rolling epoch windows
    // Maintain current carry-forward state and cursor position per signal.
    struct SigCursor {
        curr: BitVec4,
        pos: usize,
        changes: Vec<(u64, BitVec4)>,
    }

    let mut cursors: Vec<SigCursor> = Vec::with_capacity(catalog.signals.len());
    for sig in &catalog.signals {
        let mut deduped: Vec<(u64, BitVec4)> = Vec::new();
        if let Some(wsig) = wave.get_signal(sig.wellen_ref) {
            for (t_idx, val_ref) in wsig.iter_changes() {
                let t = time_table[t_idx as usize];
                let bv = match val_ref {
                    SignalValueRef::BitVec(bvr) => BitVec4::from_wellen(bvr, sig.bit_width),
                    _ => continue,
                };
                // Collapse delta-cycle duplicates at the exact same timestamp (keep last).
                if let Some(last) = deduped.last_mut()
                    && last.0 == t
                {
                    last.1 = bv;
                } else {
                    deduped.push((t, bv));
                }
            }
        }
        cursors.push(SigCursor {
            curr: BitVec4::all_x(sig.bit_width),
            pos: 0,
            changes: deduped,
        });
    }

    // Process epochs in windows [win_start .. win_end)
    let mut win_start: u32 = 0;
    while win_start < num_epochs {
        let win_end = (win_start + batch_window).min(num_epochs);
        let win_len = (win_end - win_start) as usize;

        let mut t0_cols: Vec<EventColumns> = (0..win_len).map(|_| EventColumns::default()).collect();
        let mut ev_cols: Vec<EventColumns> = (0..win_len).map(|_| EventColumns::default()).collect();
        let mut stats: Vec<BTreeMap<u16, ModEpochStats>> =
            (0..win_len).map(|_| BTreeMap::new()).collect();

        // Iterate signals in (module_id ASC, signal_id ASC) order -> ZERO SORTING NEEDED!
        for (sig_idx, sig) in catalog.signals.iter().enumerate() {
            let cur = &mut cursors[sig_idx];
            for local_e in 0..win_len {
                let epoch_id = win_start + local_e as u32;
                let t_start = epoch_id as u64 * epoch_size;
                let t_end = t_start + epoch_size;

                let st = stats[local_e].entry(sig.module_id).or_default();

                // Advance any changes strictly before t_start (should already be consumed)
                while cur.pos < cur.changes.len() && cur.changes[cur.pos].0 < t_start {
                    cur.curr = cur.changes[cur.pos].1.clone();
                    cur.pos += 1;
                }

                // If there is a change exactly at t_start, fold it into the T0 snapshot and advance
                // `cur.pos` so `events` strictly contains `t_start < t < t_end` (`dt > 0`).
                let mut t0_new_x = false;
                if cur.pos < cur.changes.len() && cur.changes[cur.pos].0 == t_start {
                    let prev_has_x = cur.curr.has_x;
                    cur.curr = cur.changes[cur.pos].1.clone();
                    t0_new_x = !prev_has_x && cur.curr.has_x;
                    cur.pos += 1;
                }

                // Emit T0 snapshot at t_start (post-edge state at dt = 0)
                t0_cols[local_e].push(
                    sig.module_id,
                    sig.signal_id,
                    t_start,
                    cur.curr.val_u64,
                    cur.curr.xz_u64,
                    cur.curr.val_bin.clone(),
                    cur.curr.xz_bin.clone(),
                    sig.is_wide && cur.curr.has_x,
                );
                st.record_x_z(t_start, cur.curr.has_x, cur.curr.has_z, t0_new_x);

                // Emit all events strictly with t_start < t < t_end (dt > 0)
                while cur.pos < cur.changes.len() && cur.changes[cur.pos].0 < t_end {
                    let (t, ref bv) = cur.changes[cur.pos];
                    let is_new_x = !cur.curr.has_x && bv.has_x;
                    ev_cols[local_e].push(
                        sig.module_id,
                        sig.signal_id,
                        t,
                        bv.val_u64,
                        bv.xz_u64,
                        bv.val_bin.clone(),
                        bv.xz_bin.clone(),
                        sig.is_wide && bv.has_x,
                    );
                    st.event_count += 1;
                    st.record_x_z(t, bv.has_x, bv.has_z, is_new_x);
                    cur.curr = bv.clone();
                    cur.pos += 1;
                }
            }
        }

        // Flush this window's Epoch Files in Hive-partitioned directories (`e=<id>/0.<ext>`)
        for (local_e, (t0_c, ev_c)) in t0_cols.into_iter().zip(ev_cols.into_iter()).enumerate() {
            let epoch_id = win_start + local_e as u32;
            let t_start = epoch_id as u64 * epoch_size;
            let t_end = t_start + epoch_size;
            let t0_rel = format!("t0_snapshots/e={epoch_id}/0.{ext}");
            let ev_rel = format!("events/e={epoch_id}/0.{ext}");
            total_events += ev_c.len() as u64;
            let tick_step = compute_tick_step(t_start, &ev_c.t);

            let t0_batch = t0_c.into_t0_batch()?;
            let ev_batch = ev_c.into_events_batch(t_start, tick_step)?;

            let t0_full = out_dir.join(&t0_rel);
            let ev_full = out_dir.join(&ev_rel);
            match format {
                OutputFormat::Vortex => {
                    write_vortex_batch(&session, vtx_strategy.clone(), t0_batch, &t0_full).await?;
                    write_vortex_batch(&session, vtx_strategy.clone(), ev_batch, &ev_full).await?;
                }
                OutputFormat::Parquet => {
                    write_parquet_batch(&t0_batch, &t0_full, parquet_opts)?;
                    write_parquet_batch(&ev_batch, &ev_full, parquet_opts)?;
                }
            }

            for (module_id, st) in &stats[local_e] {
                chunk_index_rows.push(ChunkIndexRow {
                    module_id: *module_id,
                    epoch_id,
                    t_start,
                    t_end,
                    tick_step,
                    event_count: st.event_count,
                    has_x: st.has_x,
                    has_z: st.has_z,
                    first_x_time: st.first_x_time,
                    last_x_time: st.last_x_time,
                    has_new_x: st.has_new_x,
                    first_new_x_time: st.first_new_x_time,
                    last_new_x_time: st.last_new_x_time,
                    t0_path: t0_rel.clone(),
                    events_path: ev_rel.clone(),
                });
            }
        }

        win_start = win_end;
    }

    // Write chunk_index
    let idx_batch = chunk_index_to_batch(&chunk_index_rows)?;
    let idx_path = out_dir.join(format!("chunk_index.{ext}"));
    match format {
        OutputFormat::Vortex => {
            write_vortex_batch(&session, vtx_strategy, idx_batch, &idx_path).await?;
        }
        OutputFormat::Parquet => {
            write_parquet_batch(&idx_batch, &idx_path, parquet_opts)?;
        }
    }

    let manifest = Manifest {
        format: ext.to_string(),
        compression: match format {
            OutputFormat::Vortex => compression.as_str().to_string(),
            OutputFormat::Parquet => parquet_opts.label(),
        },
        schema_version: "v2.1_ieee1800_hive".to_string(),
        vortex_crate_version: "0.95.0".to_string(),
        source_waveform: waveform_path.display().to_string(),
        slang_json: slang_json_path.display().to_string(),
        epoch_size,
        total_time: max_time,
        num_epochs,
        total_events,
        matched_signals: catalog.matched_signals,
        unmatched_signals: catalog.unmatched_signals,
        total_waveform_signals: catalog.total_waveform_signals,
        match_ratio: catalog.match_ratio(),
        ingest_wall_ms: t0.elapsed().as_millis(),
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)?;
    tokio::fs::write(out_dir.join("manifest.json"), manifest_json).await?;

    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::compute_tick_step;

    #[test]
    fn test_compute_tick_step_cases() {
        // Synchronous 5,000 ps half-cycle clock
        assert_eq!(
            compute_tick_step(50_000_000_000, &[50_000_000_000, 50_000_005_000, 50_000_015_000]),
            5_000
        );
        // Multi-clock 5,000 ps & 3,000 ps -> GCD = 1,000 ps
        assert_eq!(compute_tick_step(10_000, &[13_000, 15_000, 20_000]), 1_000);
        // Gate-level SDF 1 ps jitter -> gracefully falls back to 1
        assert_eq!(compute_tick_step(10_000, &[15_000, 15_001, 20_000]), 1);
        // Empty or all at t_start -> 1
        assert_eq!(compute_tick_step(10_000, &[]), 1);
        assert_eq!(compute_tick_step(10_000, &[10_000, 10_000]), 1);
    }
}
