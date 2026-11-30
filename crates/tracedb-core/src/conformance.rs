use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use vortex::VortexSessionDefault;
use vortex::session::VortexSession;

use crate::bitvec4::BitVec4;
use crate::writer::{
    ChunkIndexRow, EventColumns, Manifest, ModEpochStats, SignalRecord, VortexCompression,
    build_vortex_strategy, chunk_index_to_batch, compute_tick_step, signals_to_batch,
    write_vortex_batch,
};
use crate::{SCHEMA_VERSION, SPEC_VERSION, VORTEX_CRATE_VERSION};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConformanceReport {
    pub store_dir: String,
    pub files_written: usize,
    pub epochs: u32,
    pub signals: usize,
    pub events: u64,
    pub checks_passed: usize,
}

/// Generate a synthetic Spec v0.1 golden TraceDB store covering all IEEE 1800 / v2.1 edge cases
/// and verify its on-disk files, manifest round-trip, and `chunk_index` pruning invariants.
pub async fn generate_and_verify_conformance(out_dir: &Path) -> Result<ConformanceReport> {
    let t_start_wall = Instant::now();
    tokio::fs::create_dir_all(out_dir)
        .await
        .with_context(|| format!("creating conformance dir {}", out_dir.display()))?;

    let epoch_size: u64 = 10_000;
    let num_epochs: u32 = 4;

    // 4 modules covering all Spec v0.1 edge cases, sorted by (module_id ASC, signal_id ASC):
    //   module 1 (`top`):       1b clk, 1b rst_n, 32b 4-state bus (0, 1, X, Z)
    //   module 2 (`top.alu`):   128b wide signal, 70b non-byte-aligned wide signal, 32b post-reset fault_sig
    //   module 3 (`top.sram`):  32b persistent unreset X register (has_x=true, has_new_x=false for all epochs)
    //   module 4 (`top.bus`):   1b valid, 1b ready handshake stall across epoch 0 -> epoch 1 boundary
    let signals: Vec<SignalRecord> = vec![
        SignalRecord {
            signal_id: 0,
            module_id: 1,
            module_path: "top".into(),
            signal_name: "bus32".into(),
            full_path: "top.bus32".into(),
            bit_width: 32,
            is_wide: false,
            rtl_file: Some("rtl/top.sv".into()),
            rtl_line: Some(18),
        },
        SignalRecord {
            signal_id: 1,
            module_id: 1,
            module_path: "top".into(),
            signal_name: "clk".into(),
            full_path: "top.clk".into(),
            bit_width: 1,
            is_wide: false,
            rtl_file: Some("rtl/top.sv".into()),
            rtl_line: Some(10),
        },
        SignalRecord {
            signal_id: 2,
            module_id: 1,
            module_path: "top".into(),
            signal_name: "rst_n".into(),
            full_path: "top.rst_n".into(),
            bit_width: 1,
            is_wide: false,
            rtl_file: Some("rtl/top.sv".into()),
            rtl_line: Some(11),
        },
        SignalRecord {
            signal_id: 3,
            module_id: 2,
            module_path: "top.alu".into(),
            signal_name: "fault_sig".into(),
            full_path: "top.alu.fault_sig".into(),
            bit_width: 32,
            is_wide: false,
            rtl_file: Some("rtl/alu.sv".into()),
            rtl_line: Some(42),
        },
        SignalRecord {
            signal_id: 4,
            module_id: 2,
            module_path: "top.alu".into(),
            signal_name: "tag70".into(),
            full_path: "top.alu.tag70".into(),
            bit_width: 70,
            is_wide: true,
            rtl_file: Some("rtl/alu.sv".into()),
            rtl_line: Some(25),
        },
        SignalRecord {
            signal_id: 5,
            module_id: 2,
            module_path: "top.alu".into(),
            signal_name: "wide128".into(),
            full_path: "top.alu.wide128".into(),
            bit_width: 128,
            is_wide: true,
            rtl_file: Some("rtl/alu.sv".into()),
            rtl_line: Some(20),
        },
        SignalRecord {
            signal_id: 6,
            module_id: 3,
            module_path: "top.sram".into(),
            signal_name: "uninit_reg".into(),
            full_path: "top.sram.uninit_reg".into(),
            bit_width: 32,
            is_wide: false,
            rtl_file: Some("rtl/sram.sv".into()),
            rtl_line: Some(15),
        },
        SignalRecord {
            signal_id: 7,
            module_id: 4,
            module_path: "top.bus".into(),
            signal_name: "ready".into(),
            full_path: "top.bus.ready".into(),
            bit_width: 1,
            is_wide: false,
            rtl_file: Some("rtl/bus.sv".into()),
            rtl_line: Some(9),
        },
        SignalRecord {
            signal_id: 8,
            module_id: 4,
            module_path: "top.bus".into(),
            signal_name: "valid".into(),
            full_path: "top.bus.valid".into(),
            bit_width: 1,
            is_wide: false,
            rtl_file: Some("rtl/bus.sv".into()),
            rtl_line: Some(8),
        },
    ];

    // Synthetic per-signal change timelines:
    // Epoch 0 [0, 10_000):     multi-clock GCD = 1_000 (events at 2_000, 3_000, 5_000, 6_000, 8_000)
    // Epoch 1 [10_000, 20_000): synchronous GCD = 5_000 (events at 15_000) + carry-in valid=1, ready=0 at t=10_000
    // Epoch 2 [20_000, 30_000): off-grid SDF timestamp 23_001 -> GCD = 1; post-reset non-X -> X fault at 23_001
    // Epoch 3 [30_000, 40_000): synchronous GCD = 2_000 (events at 32_000, 34_000, 36_000); fault cleared
    let mut changes: Vec<Vec<(u64, BitVec4)>> = vec![Vec::new(); signals.len()];

    // sig 0: top.bus32 (32b) — exercises 0, 1, Z, X in narrow 4-state
    changes[0] = vec![
        (0, BitVec4::zero(32)),
        // High-Z tri-state bus at t=2_000 (aval=0, bval=0xFFFF_FFFF)
        (2_000, BitVec4::from_u64_planes(32, 0, 0xFFFF_FFFF)),
        // Known value 0xCAFE_BABE at t=5_000
        (5_000, BitVec4::from_u64_planes(32, 0xCAFE_BABE, 0)),
        // Mixed 0/1/X/Z nibble at t=32_000 (bit3=Z, bit2=X, bit1=1, bit0=0)
        (32_000, BitVec4::from_u64_planes(32, 0b0110, 0b1100)),
    ];

    // sig 1: top.clk (1b) — multi-clock / grid edges
    changes[1] = vec![
        (0, BitVec4::zero(1)),
        (3_000, BitVec4::from_u64_planes(1, 1, 0)),
        (6_000, BitVec4::zero(1)),
        (15_000, BitVec4::from_u64_planes(1, 1, 0)),
        (25_000, BitVec4::zero(1)),
        (34_000, BitVec4::from_u64_planes(1, 1, 0)),
        (36_000, BitVec4::zero(1)),
    ];

    // sig 2: top.rst_n (1b) — deasserted at t=2_000
    changes[2] = vec![
        (0, BitVec4::zero(1)),
        (2_000, BitVec4::from_u64_planes(1, 1, 0)),
    ];

    // sig 3: top.alu.fault_sig (32b) — clean reset at t=0, newly injected non-X -> X at t=23_001 (epoch 2)
    let fault_t: u64 = 23_001;
    changes[3] = vec![
        (0, BitVec4::zero(32)),
        (5_000, BitVec4::from_u64_planes(32, 0x0000_0042, 0)),
        (15_000, BitVec4::from_u64_planes(32, 0x0000_0043, 0)),
        (
            fault_t,
            BitVec4::from_u64_planes(32, 0x0000_00FF, 0x0000_000F),
        ), // bits 0..3 become X!
        (32_000, BitVec4::zero(32)), // cleared in epoch 3
    ];

    // sig 4: top.alu.tag70 (70b non-byte-aligned) — 2-state then X on top valid bit 69 in epoch 2
    changes[4] = vec![
        (0, BitVec4::zero(70)),
        (
            5_000,
            BitVec4::from_vpi_words(70, &[0x1122_3344, 0x5566_7788, 0xFFFF_FF2A], &[0, 0, 0]),
        ),
        (
            25_000,
            BitVec4::from_vpi_words(
                70,
                &[0x1122_3344, 0x5566_7788, 0xFFFF_FF20],
                &[0, 0, 0xFFFF_FF20], // bit 69 = X, out-of-range bits 70..95 must be masked off
            ),
        ),
        (32_000, BitVec4::zero(70)),
    ];

    // sig 5: top.alu.wide128 (128b) — 2-state, then X in epoch 2, then Z in epoch 3
    changes[5] = vec![
        (0, BitVec4::zero(128)),
        (
            5_000,
            BitVec4::from_vpi_words(
                128,
                &[0xDEAD_BEEF, 0xCAFE_BABE, 0x0123_4567, 0x89AB_CDEF],
                &[0, 0, 0, 0],
            ),
        ),
        (
            25_000,
            BitVec4::from_vpi_words(
                128,
                &[0xFFFF_FFFF, 0, 0, 0x8000_0000],
                &[0x0000_0001, 0, 0, 0x8000_0000], // bits 0 and 127 = X
            ),
        ),
        (
            34_000,
            BitVec4::from_vpi_words(128, &[0, 0, 0, 0], &[0, 0, 0, 0x0000_000F]), // Z only, no X
        ),
    ];

    // sig 6: top.sram.uninit_reg (32b) — persistent unreset X across ALL epochs (no changes!)
    // Starts all_x(32) before t=0 and never transitions; has_x=true, has_new_x=false in every epoch.
    changes[6] = vec![];

    // sig 7: top.bus.ready (1b) — low at epoch 0->1 boundary, asserts at t=15_000
    changes[7] = vec![
        (0, BitVec4::zero(1)),
        (15_000, BitVec4::from_u64_planes(1, 1, 0)),
        (25_000, BitVec4::zero(1)),
    ];

    // sig 8: top.bus.valid (1b) — asserts at t=8_000 (stalls across t=10_000 boundary), clears at t=25_000
    changes[8] = vec![
        (0, BitVec4::zero(1)),
        (8_000, BitVec4::from_u64_planes(1, 1, 0)),
        (25_000, BitVec4::zero(1)),
    ];

    let max_time = changes
        .iter()
        .flat_map(|v| v.iter().map(|(t, _)| *t))
        .max()
        .unwrap_or(0);

    let session = VortexSession::default();
    let strategy = build_vortex_strategy(&session, VortexCompression::Compact.is_compact());
    let mut written_files = Vec::new();

    // Write signals.vortex
    let sig_batch = signals_to_batch(&signals)?;
    let sig_path = out_dir.join("signals.vortex");
    write_vortex_batch(&session, strategy.clone(), sig_batch, &sig_path).await?;
    written_files.push(sig_path);

    // Scatter events across epochs
    let mut cursors: Vec<(BitVec4, usize)> = signals
        .iter()
        .map(|s| (BitVec4::all_x(s.bit_width), 0usize))
        .collect();

    let mut chunk_index_rows: Vec<ChunkIndexRow> = Vec::new();
    let mut total_events: u64 = 0;

    // Capture verification snapshots directly from generated batches
    let mut e1_valid_t0: Option<(u64, u64)> = None;
    let mut e1_ready_t0: Option<(u64, u64)> = None;
    let mut saw_tag70_masked = false;
    let mut saw_wide128_has_x_wide = false;

    for epoch_id in 0..num_epochs {
        let t_start = epoch_id as u64 * epoch_size;
        let t_end = t_start + epoch_size;

        let mut t0_cols = EventColumns::default();
        let mut ev_cols = EventColumns::default();
        let mut stats: BTreeMap<u16, ModEpochStats> = BTreeMap::new();

        for (sig_idx, sig) in signals.iter().enumerate() {
            let (curr, pos) = &mut cursors[sig_idx];
            let sig_changes = &changes[sig_idx];
            let st = stats.entry(sig.module_id).or_default();

            while *pos < sig_changes.len() && sig_changes[*pos].0 < t_start {
                *curr = sig_changes[*pos].1.clone();
                *pos += 1;
            }

            let mut t0_new_x = false;
            if *pos < sig_changes.len() && sig_changes[*pos].0 == t_start {
                let prev_has_x = curr.has_x;
                *curr = sig_changes[*pos].1.clone();
                t0_new_x = !prev_has_x && curr.has_x;
                *pos += 1;
            }

            if epoch_id == 1 && sig.signal_id == 8 {
                e1_valid_t0 = Some((curr.val_u64, curr.xz_u64));
            }
            if epoch_id == 1 && sig.signal_id == 7 {
                e1_ready_t0 = Some((curr.val_u64, curr.xz_u64));
            }

            t0_cols.push(
                sig.module_id,
                sig.signal_id,
                t_start,
                curr.val_u64,
                curr.xz_u64,
                curr.val_bin.clone(),
                curr.xz_bin.clone(),
                sig.is_wide && curr.has_x,
            );
            st.record_x_z(t_start, curr.has_x, curr.has_z, t0_new_x);

            while *pos < sig_changes.len() && sig_changes[*pos].0 < t_end {
                let (t, ref bv) = sig_changes[*pos];
                let is_new_x = !curr.has_x && bv.has_x;

                if sig.signal_id == 4 && t == 25_000 {
                    let vb = bv.val_bin.as_ref().context("tag70 missing val_bin")?;
                    let xb = bv.xz_bin.as_ref().context("tag70 missing xz_bin")?;
                    ensure!(vb.len() == 9 && xb.len() == 9, "tag70 byte length != 9");
                    ensure!(
                        (vb[8] & !0x3F) == 0 && (xb[8] & !0x3F) == 0,
                        "tag70 top byte not masked to 70 bits"
                    );
                    saw_tag70_masked = true;
                }
                if sig.signal_id == 5 && t == 25_000 {
                    ensure!(
                        bv.val_u64 == 0 && bv.xz_u64 == 0,
                        "wide128 u64 lanes must be 0"
                    );
                    ensure!(sig.is_wide && bv.has_x, "wide128 must set has_x_wide=true");
                    saw_wide128_has_x_wide = true;
                }

                ev_cols.push(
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
                *curr = bv.clone();
                *pos += 1;
            }
        }

        let t0_rel = format!("t0_snapshots/e={epoch_id}/0.vortex");
        let ev_rel = format!("events/e={epoch_id}/0.vortex");
        total_events += ev_cols.len() as u64;
        let tick_step = compute_tick_step(t_start, &ev_cols.t);

        let t0_batch = t0_cols.into_t0_batch()?;
        let ev_batch = ev_cols.into_events_batch(t_start, tick_step)?;

        let t0_full = out_dir.join(&t0_rel);
        let ev_full = out_dir.join(&ev_rel);
        write_vortex_batch(&session, strategy.clone(), t0_batch, &t0_full).await?;
        write_vortex_batch(&session, strategy.clone(), ev_batch, &ev_full).await?;
        written_files.push(t0_full);
        written_files.push(ev_full);

        for (module_id, st) in &stats {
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

    // Write chunk_index.vortex
    let idx_batch = chunk_index_to_batch(&chunk_index_rows)?;
    let idx_path = out_dir.join("chunk_index.vortex");
    write_vortex_batch(&session, strategy, idx_batch, &idx_path).await?;
    written_files.push(idx_path);

    // Write manifest.json
    let manifest = Manifest {
        spec_version: SPEC_VERSION.to_string(),
        format: "vortex".to_string(),
        compression: VortexCompression::Compact.as_str().to_string(),
        schema_version: SCHEMA_VERSION.to_string(),
        vortex_crate_version: VORTEX_CRATE_VERSION.to_string(),
        source_waveform: "synthetic://conformance_v0_1".to_string(),
        slang_json: "synthetic://conformance_v0_1".to_string(),
        epoch_size,
        total_time: max_time,
        num_epochs,
        total_events,
        matched_signals: signals.len(),
        unmatched_signals: 0,
        total_waveform_signals: signals.len(),
        match_ratio: 1.0,
        ingest_wall_ms: t_start_wall.elapsed().as_millis(),
    };
    let manifest_path = out_dir.join("manifest.json");
    let manifest_json = serde_json::to_string_pretty(&manifest)?;
    tokio::fs::write(&manifest_path, &manifest_json).await?;
    written_files.push(manifest_path.clone());

    // --- Verification checks ---
    let mut checks_passed = 0usize;

    // 1. Verify all files exist and are non-empty
    for path in &written_files {
        let meta = tokio::fs::metadata(path)
            .await
            .with_context(|| format!("missing conformance file {}", path.display()))?;
        ensure!(
            meta.len() > 0,
            "conformance file {} is empty",
            path.display()
        );
    }
    checks_passed += 1;

    // 2. Verify manifest JSON round-trip
    let raw_manifest = tokio::fs::read_to_string(&manifest_path).await?;
    let parsed_manifest: Manifest =
        serde_json::from_str(&raw_manifest).context("round-tripping manifest.json")?;
    ensure!(parsed_manifest.spec_version == SPEC_VERSION);
    ensure!(parsed_manifest.schema_version == SCHEMA_VERSION);
    ensure!(parsed_manifest.vortex_crate_version == VORTEX_CRATE_VERSION);
    ensure!(parsed_manifest.compression == "compact");
    ensure!(parsed_manifest.num_epochs == num_epochs);
    ensure!(parsed_manifest.total_events == total_events);
    ensure!(parsed_manifest.total_waveform_signals == signals.len());
    checks_passed += 1;

    // 3. Verify wide 70b masking and wide 128b has_x_wide
    ensure!(saw_tag70_masked, "tag70 masking check did not execute");
    ensure!(
        saw_wide128_has_x_wide,
        "wide128 has_x_wide check did not execute"
    );
    checks_passed += 1;

    // 4. Verify handshake carry-in stall across epoch 0 -> epoch 1 boundary
    ensure!(
        e1_valid_t0 == Some((1, 0)) && e1_ready_t0 == Some((0, 0)),
        "expected epoch 1 t0 carry-in valid=1, ready=0; got valid={e1_valid_t0:?}, ready={e1_ready_t0:?}"
    );
    checks_passed += 1;

    // 5. Verify chunk_index pruning invariants
    let find_row = |mid: u16, eid: u32| -> Result<&ChunkIndexRow> {
        chunk_index_rows
            .iter()
            .find(|r| r.module_id == mid && r.epoch_id == eid)
            .with_context(|| format!("missing chunk_index row (module_id={mid}, epoch_id={eid})"))
    };

    // Persistent unreset X (module 3): has_x=true, has_new_x=false across all epochs
    for e in 0..num_epochs {
        let r = find_row(3, e)?;
        ensure!(
            r.has_x && !r.has_new_x && r.first_new_x_time.is_none(),
            "persistent X module 3 epoch {e} violated has_x/has_new_x invariant: {r:?}"
        );
    }
    checks_passed += 1;

    // Post-reset fault (module 2): no X in epochs 0..1, newly injected X at fault_t in epoch 2,
    // cleared in epoch 3 (has_x=true from carry-in at t=30_000, has_new_x=false, has_z=true from wide128)
    for e in 0..=1 {
        let r = find_row(2, e)?;
        ensure!(
            !r.has_x && !r.has_new_x,
            "module 2 epoch {e} should be X-free: {r:?}"
        );
    }
    let m2_e2 = find_row(2, 2)?;
    ensure!(
        m2_e2.has_x && m2_e2.has_new_x && m2_e2.first_new_x_time == Some(fault_t),
        "module 2 epoch 2 must record new X at {fault_t}: {m2_e2:?}"
    );
    let m2_e3 = find_row(2, 3)?;
    ensure!(
        m2_e3.has_x && !m2_e3.has_new_x && m2_e3.has_z,
        "module 2 epoch 3 should have carry-in X (not new X) and Z: {m2_e3:?}"
    );
    checks_passed += 1;

    // Narrow 4-state module 1: Z in epoch 0, X+Z in epoch 3
    let m1_e0 = find_row(1, 0)?;
    ensure!(
        m1_e0.has_z && !m1_e0.has_x,
        "module 1 epoch 0 should have Z only: {m1_e0:?}"
    );
    let m1_e3 = find_row(1, 3)?;
    ensure!(
        m1_e3.has_x && m1_e3.has_z && m1_e3.has_new_x,
        "module 1 epoch 3 should have new X and Z: {m1_e3:?}"
    );
    checks_passed += 1;

    // Multi-clock GCD tick_step & off-grid timestamp checks
    ensure!(
        find_row(1, 0)?.tick_step == 1_000,
        "epoch 0 GCD tick_step != 1_000"
    );
    ensure!(
        find_row(1, 1)?.tick_step == 5_000,
        "epoch 1 GCD tick_step != 5_000"
    );
    ensure!(
        find_row(1, 2)?.tick_step == 1,
        "epoch 2 off-grid tick_step != 1"
    );
    ensure!(
        find_row(1, 3)?.tick_step == 2_000,
        "epoch 3 GCD tick_step != 2_000"
    );
    checks_passed += 1;

    Ok(ConformanceReport {
        store_dir: out_dir.display().to_string(),
        files_written: written_files.len(),
        epochs: num_epochs,
        signals: signals.len(),
        events: total_events,
        checks_passed,
    })
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[tokio::test]
    async fn test_generate_and_verify_conformance_store() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "tracedb_conformance_test_{}_{}",
            std::process::id(),
            nonce
        ));

        let report = generate_and_verify_conformance(&dir)
            .await
            .expect("conformance generation and verification failed");

        assert_eq!(report.epochs, 4);
        assert_eq!(report.signals, 9);
        assert!(report.events > 0);
        // signals.vortex + chunk_index.vortex + manifest.json + 4*t0 + 4*events = 11 files
        assert_eq!(report.files_written, 11);
        assert_eq!(report.checks_passed, 8);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
