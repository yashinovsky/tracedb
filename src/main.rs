mod baselines;
mod bitvec4;
mod epoch_scatter;
mod slang_catalog;
mod vortex_io;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

use crate::baselines::parquet_io::ParquetOptions;
use crate::baselines::sqlite_io::export_sqlite;
use crate::baselines::wellen_oracle::{bench_wellen, generate_probes};
use crate::epoch_scatter::{OutputFormat, VortexCompression, run_ingest};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliFormat {
    Vortex,
    Parquet,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliCompression {
    Compact,
    Default,
}

#[derive(Parser)]
#[command(name = "tracedb-ingest", about = "Stage 1 columnar waveform store (Vortex + DuckDB 2.0)")]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Ingest an FST or VCD waveform into flat epoch-level Vortex (or Parquet control) files
    Ingest {
        #[arg(long)]
        waveform: PathBuf,
        #[arg(long)]
        slang_json: PathBuf,
        #[arg(long, default_value_t = 100_000)]
        epoch_size: u64,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, value_enum, default_value_t = CliFormat::Vortex)]
        format: CliFormat,
        #[arg(long, value_enum, default_value_t = CliCompression::Compact)]
        compression: CliCompression,
        /// Max rows per Parquet row group (control baseline tuning, e.g., 65536 or 8192)
        #[arg(long, default_value_t = 65_536)]
        parquet_row_group_rows: usize,
        /// Enable Parquet V2 PageIndex (ColumnIndex / OffsetIndex) statistics
        #[arg(long, default_value_t = false)]
        parquet_page_index: bool,
    },
    /// Export the BTTF-style normalized SQLite baseline database
    ExportSqlite {
        #[arg(long)]
        waveform: PathBuf,
        #[arg(long)]
        slang_json: PathBuf,
        #[arg(long)]
        out_db: PathBuf,
    },
    /// Generate N deterministic random ASOF ground-truth probes from wellen FST
    GenProbes {
        #[arg(long)]
        waveform: PathBuf,
        #[arg(long)]
        slang_json: PathBuf,
        #[arg(long, default_value_t = 100_000)]
        epoch_size: u64,
        #[arg(long, default_value_t = 1000)]
        num_probes: usize,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long)]
        out_json: PathBuf,
    },
    /// Run direct wellen FST/VCD baseline query benchmarks
    BenchWellen {
        #[arg(long)]
        waveform: PathBuf,
        #[arg(long)]
        slang_json: PathBuf,
        #[arg(long)]
        target_t: u64,
        #[arg(long, default_value_t = 0)]
        min_x_t: u64,
        #[arg(long)]
        q4_t_start: u64,
        #[arg(long)]
        q4_t_end: u64,
        #[arg(long, default_value = "reg_pc")]
        target_signal: String,
        #[arg(long, default_value = "mem_valid")]
        q4_valid: String,
        #[arg(long, default_value = "mem_ready")]
        q4_ready: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Ingest {
            waveform,
            slang_json,
            epoch_size,
            out_dir,
            format,
            compression,
            parquet_row_group_rows,
            parquet_page_index,
        } => {
            let fmt = match format {
                CliFormat::Vortex => OutputFormat::Vortex,
                CliFormat::Parquet => OutputFormat::Parquet,
            };
            let comp = match compression {
                CliCompression::Compact => VortexCompression::Compact,
                CliCompression::Default => VortexCompression::Default,
            };
            let pq_opts = ParquetOptions {
                max_row_group_rows: parquet_row_group_rows,
                enable_page_index: parquet_page_index,
            };
            let manifest = run_ingest(
                &waveform,
                &slang_json,
                epoch_size,
                &out_dir,
                fmt,
                comp,
                pq_opts,
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&manifest)?);
        }
        Command::ExportSqlite {
            waveform,
            slang_json,
            out_db,
        } => {
            let st = export_sqlite(&waveform, &slang_json, &out_db)?;
            println!(
                "SQLite wrote {} events ({} bytes) in {} ms",
                st.total_events, st.db_bytes, st.wall_ms
            );
        }
        Command::GenProbes {
            waveform,
            slang_json,
            epoch_size,
            num_probes,
            seed,
            out_json,
        } => {
            let n = generate_probes(&waveform, &slang_json, epoch_size, num_probes, seed, &out_json)?;
            println!("Wrote {n} probes to {}", out_json.display());
        }
        Command::BenchWellen {
            waveform,
            slang_json,
            target_t,
            min_x_t,
            q4_t_start,
            q4_t_end,
            target_signal,
            q4_valid,
            q4_ready,
        } => {
            let res = bench_wellen(
                &waveform,
                &slang_json,
                target_t,
                min_x_t,
                q4_t_start,
                q4_t_end,
                &target_signal,
                &q4_valid,
                &q4_ready,
            )?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
    }
    Ok(())
}
