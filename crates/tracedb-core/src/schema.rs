use std::sync::Arc;

use arrow::datatypes::{DataType, Field, Schema};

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

pub fn runs_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("run_id", DataType::Utf8, false),
        Field::new("git_sha", DataType::Utf8, false),
        Field::new("design_hash", DataType::Utf8, false),
        Field::new("test_name", DataType::Utf8, false),
        Field::new("seed_id", DataType::UInt64, false),
        Field::new("status", DataType::Utf8, false),
        Field::new("simulator", DataType::Utf8, false),
        Field::new("total_time", DataType::UInt64, false),
        Field::new("epoch_size", DataType::UInt64, false),
        Field::new("num_epochs", DataType::UInt32, false),
    ]))
}

pub fn coi_edges_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("dst_signal_id", DataType::UInt32, false),
        Field::new("src_signal_id", DataType::UInt32, false),
        Field::new("guard_signal_id", DataType::UInt32, true),
        Field::new("edge_kind", DataType::Utf8, false),
        Field::new("rtl_file", DataType::Utf8, true),
        Field::new("rtl_line", DataType::UInt32, true),
    ]))
}
