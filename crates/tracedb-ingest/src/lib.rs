pub mod catalog;
pub mod ingest;
pub mod oracle;
pub mod wellen_conv;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use tracedb_core::conformance::generate_and_verify_conformance;
use tracedb_core::writer::VortexCompression;

use crate::ingest::run_ingest;
use crate::oracle::{bench_wellen, generate_probes};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliCompression {
    Compact,
    Default,
}

#[derive(Parser)]
#[command(
    name = "tracedb-ingest",
    about = "TraceDB columnar waveform ingestor, wellen oracle, and conformance CLI"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Ingest an FST or VCD waveform into flat epoch-level Vortex files
    Ingest {
        #[arg(long)]
        waveform: PathBuf,
        #[arg(long)]
        slang_json: PathBuf,
        #[arg(long, default_value_t = 100_000)]
        epoch_size: u64,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, value_enum, default_value_t = CliCompression::Compact)]
        compression: CliCompression,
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
    /// Generate and verify the TraceDB format conformance dataset
    Conformance {
        #[arg(long)]
        out_dir: PathBuf,
    },
}

pub async fn cli_main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Ingest {
            waveform,
            slang_json,
            epoch_size,
            out_dir,
            compression,
        } => {
            let comp = match compression {
                CliCompression::Compact => VortexCompression::Compact,
                CliCompression::Default => VortexCompression::Default,
            };
            let manifest = run_ingest(&waveform, &slang_json, epoch_size, &out_dir, comp).await?;
            println!("{}", serde_json::to_string_pretty(&manifest)?);
        }
        Command::GenProbes {
            waveform,
            slang_json,
            epoch_size,
            num_probes,
            seed,
            out_json,
        } => {
            let n = generate_probes(
                &waveform,
                &slang_json,
                epoch_size,
                num_probes,
                seed,
                &out_json,
            )?;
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
        Command::Conformance { out_dir } => {
            let report = generate_and_verify_conformance(&out_dir).await?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
    }
    Ok(())
}
