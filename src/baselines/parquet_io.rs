use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result};
use arrow::record_batch::RecordBatch;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, Encoding, ZstdLevel};
use parquet::file::properties::WriterProperties;
use parquet::schema::types::ColumnPath;

pub fn write_parquet_batch(batch: &RecordBatch, path: &Path) -> Result<u64> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut builder = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::try_new(3)?))
        .set_max_row_group_row_count(Some(65_536));
    if batch.schema().index_of("dt").is_ok() {
        let dt_col = ColumnPath::from("dt");
        builder = builder
            .set_column_dictionary_enabled(dt_col.clone(), false)
            .set_column_encoding(dt_col, Encoding::DELTA_BINARY_PACKED);
    }
    let props = builder.build();
    let mut writer = ArrowWriter::try_new(file, batch.schema(), Some(props))?;
    writer.write(batch)?;
    writer.close()?;
    Ok(std::fs::metadata(path)?.len())
}
