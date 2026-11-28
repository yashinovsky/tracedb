use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result};
use arrow::record_batch::RecordBatch;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, Encoding, ZstdLevel};
use parquet::file::properties::{EnabledStatistics, WriterProperties, WriterVersion};
use parquet::schema::types::ColumnPath;

#[derive(Debug, Clone, Copy)]
pub struct ParquetOptions {
    pub max_row_group_rows: usize,
    pub enable_page_index: bool,
}

impl Default for ParquetOptions {
    fn default() -> Self {
        Self {
            max_row_group_rows: 65_536,
            enable_page_index: false,
        }
    }
}

impl ParquetOptions {
    pub fn label(self) -> String {
        if self.enable_page_index {
            format!("zstd_l3_delta_dt_rg{}_pageidx", self.max_row_group_rows)
        } else {
            format!("zstd_l3_delta_dt_rg{}", self.max_row_group_rows)
        }
    }
}

pub fn write_parquet_batch(
    batch: &RecordBatch,
    path: &Path,
    opts: ParquetOptions,
) -> Result<u64> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut builder = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::try_new(3)?))
        .set_max_row_group_row_count(Some(opts.max_row_group_rows));
    if opts.enable_page_index {
        builder = builder
            .set_writer_version(WriterVersion::PARQUET_2_0)
            .set_statistics_enabled(EnabledStatistics::Page);
    }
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
