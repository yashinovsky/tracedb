use std::sync::Arc;

use anyhow::Result;
use arrow::array::{BinaryArray, BooleanArray, UInt16Array, UInt32Array, UInt64Array};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use vortex::VortexSessionDefault;
use vortex::arrow::ArrowSessionExt;
use vortex::file::WriteOptionsSessionExt;
use vortex::session::VortexSession;

#[tokio::main]
async fn main() -> Result<()> {
    let out_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/Users/benny/experiments/eda/tracedb-stage1/out/hello.vortex".into());

    let schema = Arc::new(Schema::new(vec![
        Field::new("module_id", DataType::UInt16, false),
        Field::new("signal_id", DataType::UInt32, false),
        Field::new("t", DataType::UInt64, false),
        Field::new("val_u64", DataType::UInt64, false),
        Field::new("xz_u64", DataType::UInt64, false),
        Field::new("val_bin", DataType::Binary, true),
        Field::new("is_x", DataType::Boolean, false),
    ]));

    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(UInt16Array::from(vec![1u16, 1, 1])),
            Arc::new(UInt32Array::from(vec![10u32, 10, 42])),
            Arc::new(UInt64Array::from(vec![0u64, 100, 8_500_000])),
            Arc::new(UInt64Array::from(vec![0u64, 0xDEAD_BEEF, 0])),
            Arc::new(UInt64Array::from(vec![0u64, 0, 0xFFFF_FFFF])),
            Arc::new(BinaryArray::from(vec![
                None,
                None,
                Some(&[0xDEu8, 0xAD, 0xBE, 0xEF][..]),
            ])),
            Arc::new(BooleanArray::from(vec![false, false, true])),
        ],
    )?;

    let session = VortexSession::default();
    let arr = session.arrow().from_arrow_record_batch(batch, &schema)?;
    let mut file = tokio::fs::File::create(&out_path).await?;
    let summary = session
        .write_options()
        .write(&mut file, arr.to_array_stream())
        .await?;
    println!(
        "Wrote {} ({} rows, {} bytes)",
        out_path,
        summary.row_count(),
        summary.size()
    );
    Ok(())
}
