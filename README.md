# tracedb-stage1

Stage 1 proof-of-thesis implementation and benchmark of a simple, serverless **Columnar Waveform Store** (`Vortex` + `DuckDB 2.0 LTS`) aligned with `slang` RTL metadata on authentic 4-state `PicoRV32` traces (`iverilog`).

## Architecture (`v2_dt_u32`)
- **RTL Metadata:** `slang --ast-json-source-info --ast-json-detailed-types` -> `signals.vortex` (`module_id`, `signal_id`, `bit_width`, `rtl_file`, `rtl_line`)
- **Ingest CLI (`src/`):** Rust `tracedb-stage1` (`wellen` + `vortex 0.95` Compact `Pco`/`Zstd` + `arrow/parquet 60`) using zero-sort per-signal Epoch scatter with exact `T0 Snapshot` carry-forward
- **Storage Layout:** Flat 2-file-per-Epoch layout (`t0_snapshots/e=<k>.vortex`, `events/e=<k>.vortex`) with epoch-local `dt: UInt32 = (t - t_start) / tick_step` + `chunk_index.vortex` (`t_start`, `t_end`, `tick_step`, `has_x`, `has_z`, `first_x_time`)
- **4-State Encoding:** IEEE 1800 `(aval, bval)` dual-plane (`val_u64`/`xz_u64` for `<= 64b`, `val_bin`/`xz_bin` for `> 64b`)
- **Query Engine:** Embedded `DuckDB 2.0 LTS` (`INSTALL vortex; LOAD vortex;`)
- **Verification & Baselines:** 1,000-probe differential bit-exactness gate (588 off-grid timestamps) vs. `wellen` FST + 4-baseline benchmark (`Parquet Zstd+DELTA`, `SQLite`, `FST`, `VCD`)

## Headline Benchmark Results (`L_10M`: 10M Cycles, 233.7M Events)

See full analysis and `v1 -> v2` disk ablation in [benchmark_report.md](benchmark_report.md) and raw data in [benchmark_results.json](benchmark_results.json).

| Metric (`L_10M`, `233.7M` events) | **Vortex Compact (`e=50k`)** | **Vortex Compact (`e=100k`)** | **Parquet `Zstd`+`DELTA` (`e=10k`)** | **SQLite (`BTTF`-style)** | **Raw `FST` (`wellen` Rust)** |
|---|---:|---:|---:|---:|---:|
| **Bit-Exactness (`1,000` probes on `S`)** | **1,000 / 1,000** | **1,000 / 1,000** | **1,000 / 1,000** | — | Oracle |
| **Disk Size** | **368.9 MB** (`1.71×` FST) | **302.4 MB** (`1.40×` FST) | **298.7 MB** (`1.39×` FST) | `10.00 GB` (`46.4×` FST) | `215.6 MB` (`1.0×`) |
| **Ingest Wall Time** | `55.0 s` | `51.8 s` | `49.8 s` | `164.0 s` | `23.1 s` *(load per run)* |
| **Q1 Single-Signal `ASOF` (Warm)** | **3.0 ms** | **4.0 ms** | **3.0 ms** | `0.01 ms` | `0.001 ms` *(+23 s load)* |
| **Q2 Full-Module `ASOF` (Warm)** | **9.0 ms** | **15.0 ms** | **5.0 ms** | `2.08 ms` | `0.25 ms` *(+23 s load)* |
| **Q3 `first_X` Detection (Warm)** | **4.0 ms** | **5.0 ms** | **4.0 ms** | `14,093.5 ms` | `434.1 ms` *(+23 s load)* |
| **Q4 `mem_valid && !mem_ready` (`ASOF JOIN`)** | **5.0 ms** | **7.0 ms** | **3.0 ms** | `8.44 ms` | `14.67 ms` *(+23 s load)* |

## Large-Core Scaling (`VeeR EH1` CoreMark: `10,147` Signals, `1,288` Modules, `255.8M` Events)

See Section 7 of [benchmark_report.md](benchmark_report.md) and [veer_benchmark_results.json](veer_benchmark_results.json).

| Engine (`VeeR_500k`, `500k` cycles) | Disk Size | Ratio vs. `FST` | Cold Load | `Q1` Single `ASOF` (Warm) | `Q2` Module `ASOF` (`248` sigs) | `Q3` Full-Core `first_X` (`10k` sigs) | `Q4` AXI4 `ASOF JOIN` |
|---|---:|---:|---:|---:|---:|---:|---:|
| **Raw `FST` (`wellen` Rust)** | `162.1 MB` | `1.00×` | **`16.33 s`** | `0.0006 ms` *(+16.3 s)* | `0.09 ms` *(+16.3 s)* | **`2,776.8 ms`** *(+16.3 s)* | `0.44 ms` *(+16.3 s)* |
| **Vortex Compact (`e=10k`)** | `326.5 MB` | `2.01×` | **`0 s`** | **`4.0 ms`** | **`10.0 ms`** | **`1.0 ms`** | **`5.0 ms`** |
| **Vortex Compact (`e=50k`)** | **`271.5 MB`** | **`1.67×`** | **`0 s`** | **`8.0 ms`** | **`12.0 ms`** | **`1.0 ms`** | **`8.0 ms`** |
| **Parquet `Zstd`+`DELTA` (`e=10k`)** | **`185.4 MB`** | **`1.14×`** | **`0 s`** | `6.0 ms` | `24.0 ms` | `1.0 ms` | `6.0 ms` |
| **Parquet `Zstd`+`DELTA` (`e=50k`)** | **`167.7 MB`** | **`1.03×`** | **`0 s`** | `13.0 ms` | `18.0 ms` | `1.0 ms` | `13.0 ms` |

## AI Accelerator Scaling (`PULP RedMulE` FP16 GEMM: `46,738` Signals, `2,103` Modules, `326.6M` Events)

See Section 8–9 of [benchmark_report.md](benchmark_report.md) and [redmule_benchmark_results.json](redmule_benchmark_results.json).

| Engine (`RedMulE_50k`, `50k` cycles, 64 FP16 FMA PEs) | Disk Size | Ratio vs. `FST` | Cold Load | `Q1` Single `ASOF` (Warm) | `Q2` PE FMA `ASOF` (`~60` sigs) | `Q3` Full-NPU `first_X` (`46.7k` sigs) | `Q4` TCDM `ASOF JOIN` |
|---|---:|---:|---:|---:|---:|---:|---:|
| **Raw `FST` (`wellen` Rust)** | `433.9 MB` | `1.00×` | **`26.27 s`** | `0.0001 ms` *(+26.3 s)* | `0.02 ms` *(+26.3 s)* | **`2,892.6 ms`** *(+26.3 s)* | `0.02 ms` *(+26.3 s)* |
| **Vortex Compact (`e=2k`)** | **`504.2 MB`** | **`1.16×`** | **`0 s`** | **`5.0 ms`** | **`10.0 ms`** | **`1.0 ms`** | **`5.0 ms`** |
| **Vortex Compact (`e=5k`)** | **`489.3 MB`** | **`1.13×`** | **`0 s`** | **`8.0 ms`** | **`11.0 ms`** | **`1.0 ms`** | **`7.0 ms`** |
| **Parquet `Zstd`+`DELTA` (`e=2k`)** | `514.1 MB` | `1.18×` | **`0 s`** | `7.0 ms` | `11.0 ms` | `1.0 ms` | `6.0 ms` |
| **Parquet `Zstd`+`DELTA` (`e=5k`)** | `480.9 MB` | `1.11×` | **`0 s`** | `14.0 ms` | `17.0 ms` | `1.0 ms` | `12.0 ms` |

## Quick Start

### 1. Prerequisites
```bash
brew install duckdb icarus-verilog svlang
duckdb -c "INSTALL vortex; LOAD vortex;"
git clone https://github.com/YosysHQ/picorv32.git fixtures/picorv32
```

### 2. Generate `slang` AST & 4-State `PicoRV32` Traces
```bash
slang --top tb_bench --ast-json fixtures/picorv32_ast.json \
  --ast-json-source-info --ast-json-detailed-types \
  fixtures/picorv32/picorv32.v fixtures/tb_bench.v

mkdir -p traces
iverilog -g2012 -o traces/sim.vvp fixtures/picorv32/picorv32.v fixtures/tb_bench.v
vvp traces/sim.vvp -fst +CYCLES=100000   +X_FAULT_CYCLE=85000   +DUMP_FILE=traces/picorv32_s.fst
vvp traces/sim.vvp -fst +CYCLES=1000000  +X_FAULT_CYCLE=850000  +DUMP_FILE=traces/picorv32_m.fst
vvp traces/sim.vvp -fst +CYCLES=10000000 +X_FAULT_CYCLE=8500000 +DUMP_FILE=traces/picorv32_l.fst
```

### 3. Build, Test, Verify & Benchmark
```bash
cargo test
cargo build --release

# Ingest Workload S with Vortex Compact + epoch-local dt_u32 and verify 1,000 probes vs wellen FST
./target/release/tracedb-stage1 ingest \
  --waveform traces/picorv32_s.fst \
  --slang-json fixtures/picorv32_ast.json \
  --epoch-size 100000000 \
  --out-dir out/S_verify_vortex \
  --format vortex --compression compact
./target/release/tracedb-stage1 gen-probes \
  --waveform traces/picorv32_s.fst \
  --slang-json fixtures/picorv32_ast.json \
  --epoch-size 100000000 --num-probes 1000 --out-json out/probes_s.json
python3 scripts/verify_probes.py out/S_verify_vortex out/probes_s.json "$PWD"

# Run full benchmark + epoch_size sweep
python3 scripts/run_bench.py --skip-sqlite
```
