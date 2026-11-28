use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use arrow::array::{
    BinaryArray, BooleanArray, StringArray, UInt16Array, UInt32Array, UInt64Array,
};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use vortex::arrow::ArrowSessionExt;
use vortex::compressor::BtrBlocksCompressorBuilder;
use vortex::file::{WriteOptionsSessionExt, WriteStrategyBuilder};
use vortex::layout::LayoutStrategy;
use vortex::session::VortexSession;

use crate::slang_catalog::SignalCatalog;

#[derive(Debug, Clone)]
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

pub fn signals_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("signal_id", DataType::UInt32, false),
        Field::new("module_id", DataType::UInt16, false),
        Field::new("module_path", DataType::Utf8, false),
        Field::new("signal_name", DataType::Utf8, false),
        Field::new("full_path", DataType::Utf8, false),
        Field::new("bit_width", DataType::UInt16, false),
        Field::new("is_wide", DataType::Boolean, false),
        Field::new("rtl_file", DataType::Utf8, true),
        Field::new("rtl_line", DataType::UInt32, true),
    ]))
}

pub fn chunk_index_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("module_id", DataType::UInt16, false),
        Field::new("epoch_id", DataType::UInt32, false),
        Field::new("t_start", DataType::UInt64, false),
        Field::new("t_end", DataType::UInt64, false),
        Field::new("tick_step", DataType::UInt64, false),
        Field::new("event_count", DataType::UInt64, false),
        Field::new("has_x", DataType::Boolean, false),
        Field::new("has_z", DataType::Boolean, false),
        Field::new("first_x_time", DataType::UInt64, true),
        Field::new("last_x_time", DataType::UInt64, true),
        Field::new("has_new_x", DataType::Boolean, false),
        Field::new("first_new_x_time", DataType::UInt64, true),
        Field::new("last_new_x_time", DataType::UInt64, true),
        Field::new("t0_path", DataType::Utf8, false),
        Field::new("events_path", DataType::Utf8, false),
    ]))
}

pub fn t0_snapshot_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("module_id", DataType::UInt16, false),
        Field::new("signal_id", DataType::UInt32, false),
        Field::new("t_snapshot", DataType::UInt64, false),
        Field::new("val_u64", DataType::UInt64, false),
        Field::new("xz_u64", DataType::UInt64, false),
        Field::new("val_bin", DataType::Binary, true),
        Field::new("xz_bin", DataType::Binary, true),
        Field::new("has_x_wide", DataType::Boolean, false),
    ]))
}

pub fn events_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("module_id", DataType::UInt16, false),
        Field::new("signal_id", DataType::UInt32, false),
        Field::new("dt", DataType::UInt32, false),
        Field::new("val_u64", DataType::UInt64, false),
        Field::new("xz_u64", DataType::UInt64, false),
        Field::new("val_bin", DataType::Binary, true),
        Field::new("xz_bin", DataType::Binary, true),
        Field::new("has_x_wide", DataType::Boolean, false),
    ]))
}

pub fn catalog_to_batch(catalog: &SignalCatalog) -> Result<RecordBatch> {
    let n = catalog.signals.len();
    let mut signal_id = Vec::with_capacity(n);
    let mut module_id = Vec::with_capacity(n);
    let mut module_path = Vec::with_capacity(n);
    let mut signal_name = Vec::with_capacity(n);
    let mut full_path = Vec::with_capacity(n);
    let mut bit_width = Vec::with_capacity(n);
    let mut is_wide = Vec::with_capacity(n);
    let mut rtl_file = Vec::with_capacity(n);
    let mut rtl_line = Vec::with_capacity(n);

    for s in &catalog.signals {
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
        let mut dt_vec = Vec::with_capacity(self.t.len());
        for t in self.t {
            let delta = t
                .checked_sub(t_start)
                .context("event timestamp before epoch t_start")?;
            debug_assert!(delta > 0, "events must have strictly dt > 0 (t_start belongs in t0_snapshots)");
            debug_assert_eq!(delta % tick_step, 0, "timestamp not divisible by tick_step");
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
