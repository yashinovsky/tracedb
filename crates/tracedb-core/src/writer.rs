use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use arrow::array::{
    BinaryArray, BooleanArray, StringArray, UInt16Array, UInt32Array, UInt64Array,
};
use arrow::record_batch::RecordBatch;
use serde::{Deserialize, Serialize};
use vortex::arrow::ArrowSessionExt;
use vortex::compressor::BtrBlocksCompressorBuilder;
use vortex::file::{WriteOptionsSessionExt, WriteStrategyBuilder};
use vortex::layout::LayoutStrategy;
use vortex::session::VortexSession;

use crate::SPEC_VERSION;
use crate::schema::{chunk_index_schema, events_schema, signals_schema, t0_snapshot_schema};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalRecord {
    pub signal_id: u32,
    pub module_id: u16,
    pub module_path: String,
    pub signal_name: String,
    pub full_path: String,
    pub bit_width: u16,
    pub is_wide: bool,
    pub rtl_file: Option<String>,
    pub rtl_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkIndexRow {
    pub module_id: u16,
    pub epoch_id: u32,
    pub t_start: u64,
    pub t_end: u64,
    pub tick_step: u64,
    pub event_count: u64,
    pub has_x: bool,
    pub has_z: bool,
    pub first_x_time: Option<u64>,
    pub last_x_time: Option<u64>,
    pub has_new_x: bool,
    pub first_new_x_time: Option<u64>,
    pub last_new_x_time: Option<u64>,
    pub t0_path: String,
    pub events_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

fn default_spec_version() -> String {
    SPEC_VERSION.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default = "default_spec_version")]
    pub spec_version: String,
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

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ModEpochStats {
    pub event_count: u64,
    pub has_x: bool,
    pub has_z: bool,
    pub first_x_time: Option<u64>,
    pub last_x_time: Option<u64>,
    pub has_new_x: bool,
    pub first_new_x_time: Option<u64>,
    pub last_new_x_time: Option<u64>,
}

impl ModEpochStats {
    #[inline]
    pub fn record_x_z(&mut self, t: u64, has_x: bool, has_z: bool, is_new_x: bool) {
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

pub fn signals_to_batch(signals: &[SignalRecord]) -> Result<RecordBatch> {
    let n = signals.len();
    let mut signal_id = Vec::with_capacity(n);
    let mut module_id = Vec::with_capacity(n);
    let mut module_path = Vec::with_capacity(n);
    let mut signal_name = Vec::with_capacity(n);
    let mut full_path = Vec::with_capacity(n);
    let mut bit_width = Vec::with_capacity(n);
    let mut is_wide = Vec::with_capacity(n);
    let mut rtl_file = Vec::with_capacity(n);
    let mut rtl_line = Vec::with_capacity(n);

    for s in signals {
        signal_id.push(s.signal_id);
        module_id.push(s.module_id);
        module_path.push(s.module_path.as_str());
        signal_name.push(s.signal_name.as_str());
        full_path.push(s.full_path.as_str());
        bit_width.push(s.bit_width);
        is_wide.push(s.is_wide);
        rtl_file.push(s.rtl_file.as_deref());
        rtl_line.push(s.rtl_line);
    }

    Ok(RecordBatch::try_new(
        signals_schema(),
        vec![
            Arc::new(UInt32Array::from(signal_id)),
            Arc::new(UInt16Array::from(module_id)),
            Arc::new(StringArray::from(module_path)),
            Arc::new(StringArray::from(signal_name)),
            Arc::new(StringArray::from(full_path)),
            Arc::new(UInt16Array::from(bit_width)),
            Arc::new(BooleanArray::from(is_wide)),
            Arc::new(StringArray::from(rtl_file)),
            Arc::new(UInt32Array::from(rtl_line)),
        ],
    )?)
}

pub fn chunk_index_to_batch(rows: &[ChunkIndexRow]) -> Result<RecordBatch> {
    let n = rows.len();
    let mut module_id = Vec::with_capacity(n);
    let mut epoch_id = Vec::with_capacity(n);
    let mut t_start = Vec::with_capacity(n);
    let mut t_end = Vec::with_capacity(n);
    let mut tick_step = Vec::with_capacity(n);
    let mut event_count = Vec::with_capacity(n);
    let mut has_x = Vec::with_capacity(n);
    let mut has_z = Vec::with_capacity(n);
    let mut first_x_time = Vec::with_capacity(n);
    let mut last_x_time = Vec::with_capacity(n);
    let mut has_new_x = Vec::with_capacity(n);
    let mut first_new_x_time = Vec::with_capacity(n);
    let mut last_new_x_time = Vec::with_capacity(n);
    let mut t0_path = Vec::with_capacity(n);
    let mut events_path = Vec::with_capacity(n);

    for r in rows {
        module_id.push(r.module_id);
        epoch_id.push(r.epoch_id);
        t_start.push(r.t_start);
        t_end.push(r.t_end);
        tick_step.push(r.tick_step);
        event_count.push(r.event_count);
        has_x.push(r.has_x);
        has_z.push(r.has_z);
        first_x_time.push(r.first_x_time);
        last_x_time.push(r.last_x_time);
        has_new_x.push(r.has_new_x);
        first_new_x_time.push(r.first_new_x_time);
        last_new_x_time.push(r.last_new_x_time);
        t0_path.push(r.t0_path.as_str());
        events_path.push(r.events_path.as_str());
    }

    Ok(RecordBatch::try_new(
        chunk_index_schema(),
        vec![
            Arc::new(UInt16Array::from(module_id)),
            Arc::new(UInt32Array::from(epoch_id)),
            Arc::new(UInt64Array::from(t_start)),
            Arc::new(UInt64Array::from(t_end)),
            Arc::new(UInt64Array::from(tick_step)),
            Arc::new(UInt64Array::from(event_count)),
            Arc::new(BooleanArray::from(has_x)),
            Arc::new(BooleanArray::from(has_z)),
            Arc::new(UInt64Array::from(first_x_time)),
            Arc::new(UInt64Array::from(last_x_time)),
            Arc::new(BooleanArray::from(has_new_x)),
            Arc::new(UInt64Array::from(first_new_x_time)),
            Arc::new(UInt64Array::from(last_new_x_time)),
            Arc::new(StringArray::from(t0_path)),
            Arc::new(StringArray::from(events_path)),
        ],
    )?)
}

#[derive(Default)]
pub struct EventColumns {
    pub module_id: Vec<u16>,
    pub signal_id: Vec<u32>,
    pub t: Vec<u64>,
    pub val_u64: Vec<u64>,
    pub xz_u64: Vec<u64>,
    pub val_bin: Vec<Option<Vec<u8>>>,
    pub xz_bin: Vec<Option<Vec<u8>>>,
    pub has_x_wide: Vec<bool>,
}

impl EventColumns {
    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        module_id: u16,
        signal_id: u32,
        t: u64,
        val_u64: u64,
        xz_u64: u64,
        val_bin: Option<Vec<u8>>,
        xz_bin: Option<Vec<u8>>,
        has_x_wide: bool,
    ) {
        self.module_id.push(module_id);
        self.signal_id.push(signal_id);
        self.t.push(t);
        self.val_u64.push(val_u64);
        self.xz_u64.push(xz_u64);
        self.val_bin.push(val_bin);
        self.xz_bin.push(xz_bin);
        self.has_x_wide.push(has_x_wide);
    }

    pub fn len(&self) -> usize {
        self.t.len()
    }

    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }

    pub fn into_t0_batch(self) -> Result<RecordBatch> {
        let val_bin_refs: Vec<Option<&[u8]>> =
            self.val_bin.iter().map(|o| o.as_deref()).collect();
        let xz_bin_refs: Vec<Option<&[u8]>> = self.xz_bin.iter().map(|o| o.as_deref()).collect();
        Ok(RecordBatch::try_new(
            t0_snapshot_schema(),
            vec![
                Arc::new(UInt16Array::from(self.module_id)),
                Arc::new(UInt32Array::from(self.signal_id)),
                Arc::new(UInt64Array::from(self.t)),
                Arc::new(UInt64Array::from(self.val_u64)),
                Arc::new(UInt64Array::from(self.xz_u64)),
                Arc::new(BinaryArray::from(val_bin_refs)),
                Arc::new(BinaryArray::from(xz_bin_refs)),
                Arc::new(BooleanArray::from(self.has_x_wide)),
            ],
        )?)
    }

    /// Encode epoch-local timestamps as `dt: UInt32 = (t - t_start) / tick_step` (strictly `dt > 0`).
    pub fn into_events_batch(self, t_start: u64, tick_step: u64) -> Result<RecordBatch> {
        ensure!(tick_step > 0, "tick_step must be > 0");
        let mut dt_vec = Vec::with_capacity(self.t.len());
        for t in self.t {
            let delta = t
                .checked_sub(t_start)
                .context("event timestamp before epoch t_start")?;
            ensure!(
                delta > 0,
                "events must have strictly dt > 0 (t_start={t_start} belongs in t0_snapshots)"
            );
            ensure!(
                delta % tick_step == 0,
                "timestamp delta {delta} is not divisible by tick_step {tick_step}"
            );
            let q = delta / tick_step;
            let dt = u32::try_from(q).with_context(|| {
                format!(
                    "epoch delta {q} exceeds u32::MAX (t_start={t_start}, tick_step={tick_step}); use smaller epoch_size"
                )
            })?;
            dt_vec.push(dt);
        }
        let val_bin_refs: Vec<Option<&[u8]>> =
            self.val_bin.iter().map(|o| o.as_deref()).collect();
        let xz_bin_refs: Vec<Option<&[u8]>> = self.xz_bin.iter().map(|o| o.as_deref()).collect();
        Ok(RecordBatch::try_new(
            events_schema(),
            vec![
                Arc::new(UInt16Array::from(self.module_id)),
                Arc::new(UInt32Array::from(self.signal_id)),
                Arc::new(UInt32Array::from(dt_vec)),
                Arc::new(UInt64Array::from(self.val_u64)),
                Arc::new(UInt64Array::from(self.xz_u64)),
                Arc::new(BinaryArray::from(val_bin_refs)),
                Arc::new(BinaryArray::from(xz_bin_refs)),
                Arc::new(BooleanArray::from(self.has_x_wide)),
            ],
        )?)
    }
}

pub fn build_vortex_strategy(session: &VortexSession, compact: bool) -> Arc<dyn LayoutStrategy> {
    let mut btr = BtrBlocksCompressorBuilder::from_session(session);
    if compact {
        btr = btr.with_compact();
    }
    WriteStrategyBuilder::from_session(session)
        .with_btrblocks_builder(btr)
        .build()
}

pub async fn write_vortex_batch(
    session: &VortexSession,
    strategy: Arc<dyn LayoutStrategy>,
    batch: RecordBatch,
    path: &Path,
) -> Result<u64> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let schema = batch.schema();
    let arr = session
        .arrow()
        .from_arrow_record_batch(batch, schema.as_ref())
        .with_context(|| format!("converting Arrow batch for {}", path.display()))?;
    let mut file = tokio::fs::File::create(path)
        .await
        .with_context(|| format!("creating {}", path.display()))?;
    let summary = session
        .write_options()
        .with_strategy(strategy)
        .write(&mut file, arr.to_array_stream())
        .await
        .with_context(|| format!("writing Vortex file {}", path.display()))?;
    Ok(summary.size())
}

#[cfg(test)]
mod tests {
    use arrow::array::Array;

    use super::*;

    #[test]
    fn test_compute_tick_step_cases() {
        // Synchronous 5,000 ps half-cycle clock
        assert_eq!(
            compute_tick_step(
                50_000_000_000,
                &[50_000_000_000, 50_000_005_000, 50_000_015_000]
            ),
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

    #[test]
    fn test_mod_epoch_stats_has_x_vs_has_new_x() {
        let mut st = ModEpochStats::default();
        // Persistent carry-in X at t=1000 (not new X)
        st.record_x_z(1_000, true, false, false);
        assert!(st.has_x);
        assert!(!st.has_z);
        assert!(!st.has_new_x);
        assert_eq!(st.first_x_time, Some(1_000));
        assert_eq!(st.last_x_time, Some(1_000));
        assert_eq!(st.first_new_x_time, None);
        assert_eq!(st.last_new_x_time, None);

        // New X fault injected at t=3000, then another at t=2500 (out-of-order across signals)
        st.record_x_z(3_000, true, true, true);
        st.record_x_z(2_500, true, false, true);
        assert!(st.has_x && st.has_z && st.has_new_x);
        assert_eq!(st.first_x_time, Some(1_000));
        assert_eq!(st.last_x_time, Some(3_000));
        assert_eq!(st.first_new_x_time, Some(2_500));
        assert_eq!(st.last_new_x_time, Some(3_000));
    }

    #[test]
    fn test_event_columns_into_events_batch() {
        let mut cols = EventColumns::default();
        assert!(cols.is_empty());
        cols.push(1, 10, 12_000, 0xAA, 0, None, None, false);
        cols.push(
            2,
            20,
            15_000,
            0,
            0,
            Some(vec![0xFF; 16]),
            Some(vec![0xFF; 16]),
            true,
        );
        assert_eq!(cols.len(), 2);
        assert!(!cols.is_empty());

        let tick_step = compute_tick_step(10_000, &cols.t);
        assert_eq!(tick_step, 1_000);
        let batch = cols.into_events_batch(10_000, tick_step).unwrap();
        assert_eq!(batch.num_rows(), 2);

        let dt_col = batch
            .column(2)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();
        assert_eq!(dt_col.value(0), 2);
        assert_eq!(dt_col.value(1), 5);

        let wide_flag = batch
            .column(7)
            .as_any()
            .downcast_ref::<BooleanArray>()
            .unwrap();
        assert!(!wide_flag.value(0));
        assert!(wide_flag.value(1));

        // Reject dt == 0 in events batch
        let mut bad = EventColumns::default();
        bad.push(1, 0, 10_000, 0, 0, None, None, false);
        assert!(bad.into_events_batch(10_000, 1).is_err());
    }
}
