# TraceDB

> **Apache-2.0** open columnar 4-state RTL waveform specification & Rust workspace (`LF Vortex` + `Apache Arrow` + `DuckDB 2.0 LTS` + `slang 12.2` + `MCP`).

[![CI](https://github.com/yashinovsky/tracedb/actions/workflows/ci.yml/badge.svg)](https://github.com/yashinovsky/tracedb/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

---

## Why TraceDB? — The Problem We Are Solving

Hardware verification teams run thousands of nightly RTL simulation seeds that dump gigabytes to terabytes of waveform traces (`VCD`, `FST`, `FSDB`, `VWDB`, `QWAVE`). Yet **waveform formats were designed for one human dragging a GUI scrollbar — not for automated analytics, multi-seed regression triage, or AI verification agents**:

- **Opaque single-file binaries (`FST` / `VCD`):** Opening a 10k–47k signal `FST` file to answer one stateless question costs **`7.8–26.3 s`** of cold decompression, and finding the first post-reset `X` across a chip requires scanning every signal (`0.4–2.9 s` warm, up to `29 s` cold). You cannot run a single declarative SQL query across 500 regression seeds.
- **Commercial EDA lock-in (`FSDB` / `VWDB` / `QWAVE`):** Big-3 debug platforms offer proprietary analytics, but lock nightly traces behind closed binary formats and expensive per-seat licenses.
- **Row-oriented databases don't scale:** Converting traces into row-oriented `SQLite` explodes storage by **`~46×` vs. `FST`** and stalls on deep traces (`14+ s` for `first_X`).

### What TraceDB Solves

**TraceDB is the open `Parquet + Iceberg` layer for RTL simulation waveforms.** It stores full IEEE 1800 4-state (`0`, `1`, `X`, `Z`) signal histories in an open, serverless columnar table format backed by **LF Vortex Compact** and queried by embedded **DuckDB 2.0** and an agent-ready **MCP server**:

- **Near-`FST` disk footprint (`1.13×–1.67× FST` at 10k–46.7k signals)** via epoch-local `gcd`-quantized `dt: UInt32` timestamps, `T0` carry-in snapshots, and `Vortex Compact` (`Pco + Zstd + 8,192`-row `ZonedLayout`).
- **Sub-20 ms stateless cold SQL (`1–19 ms` vs. `7.8–29 s` raw `FST`)** using Vortex's zero-parse FlatBuffers footer and per-`(module, epoch)` zone pruning.
- **Native 4-state `X`-propagation pruning (`has_new_x`):** Distinguishes newly injected `non-X → X` transitions from static unreset datapath `X`s — pruning **`99.69%`** of chunks on an 8-core 4-state `CV32E40P` cluster (`8 ms` vs. `730 ms` warm / `8.5 s` cold `FST`).
- **Zero-copy IEEE 1800 ABI & RTL provenance:** Exact `(aval, bval)` match to `vpi_user.h` (`s_vpi_vecval`) / SV DPI (`svLogicVecVal`), joined with `slang 12.2` AST metadata (`rtl_file:rtl_line`, up to `98.96%` coverage).
- **Agent- & lakehouse-ready:** Exposes a zero-daemon `tracedb-mcp` server for AI coding/verification agents and a Hive / **Apache Iceberg**-ready partition layout for cross-seed regression lakes.

- **Specification:** [docs/SPEC-v0.1.md](docs/SPEC-v0.1.md) (normative RFC-2119 format & table spec for `v2.1_ieee1800_hive` + multi-run `Apache Iceberg` lakehouse extension)
- **License:** [LICENSE](LICENSE) (`Apache-2.0`)
- **Contributing:** [CONTRIBUTING.md](CONTRIBUTING.md)

---

## Open-Source Workspace Crates

| Crate | Dependencies | Purpose |
|---|---|---|
| [`crates/tracedb-core`](crates/tracedb-core) | `vortex`, `arrow`, `tokio` *(zero `wellen`)* | Pure IEEE 1800 `(aval, bval)` 4-state ABI (`BitVec4`, `from_vpi_words`), normative Arrow schemas (`signals`, `chunk_index`, `t0_snapshots`, `events`, `runs`, `coi_edges`), Vortex Compact writers, `compute_tick_step`, and Spec v0.1 golden conformance verifier |
| [`crates/tracedb-slang`](crates/tracedb-slang) | `serde_json`, `anyhow` *(zero `wellen`/`vortex`)* | Standalone `slang 12.2 --ast-json-source-info --ast-json-detailed-types` parser resolving deduplicated `InstanceBody` references, `GenerateBlockArray` scopes, packed widths, and `rtl_file:rtl_line` lookups |
| [`crates/tracedb-ingest`](crates/tracedb-ingest) | `tracedb-core`, `tracedb-slang`, `wellen`, `clap` | Offline `FST`/`VCD` → Vortex ingestor, `wellen` oracle/prober, golden conformance CLI (`tracedb-ingest`), and `hello_vortex` smoke binary |
| [`crates/tracedb-mcp`](crates/tracedb-mcp) | `serde_json`, `clap`, `anyhow` | Zero-daemon stdio JSON-RPC 2.0 **Model Context Protocol (MCP)** server backed by `DuckDB` + `Vortex` exposing `find_signals`, `first_new_x`, `asof_slice`, `handshake_stalls`, and read-only `query_sql` |

### Quickstart (Build, Test, Conformance & MCP)

```bash
# Build & test all 4 workspace crates
cargo test --workspace
cargo build --release --workspace

# Generate and verify the Spec v0.1 golden conformance trace store
./target/release/tracedb-ingest conformance --out-dir out/conformance

# Launch the stdio MCP server against any TraceDB store (for Claude, Antigravity, Cursor, Codex)
./target/release/tracedb-mcp --store out/conformance
```

---

## Architecture (`v2.1_ieee1800_hive`, Spec `v0.1.0`)

- **RTL Metadata (`tracedb-slang` + `tracedb-ingest`):** `slang 12.2 --ast-json-source-info --ast-json-detailed-types` resolves deduplicated `InstanceBody` references, `GenerateBlockArray` scopes, and nested packed structs, skipping compile-time `VarType::Parameter` constants and assigning per-scope `module_id`s (`0` signals in fallback `module_id = 0`) → `signals.vortex` (`module_id`, `signal_id`, `bit_width`, `rtl_file`, `rtl_line`).
- **True IEEE 1800 4-State ABI (`tracedb-core::bitvec4`):** Matches `vpi_user.h` (`s_vpi_vecval`) / SV DPI (`svLogicVecVal`) directly (`00=0`, `10=1`, `11=X`, `01=Z`) for zero-copy live simulator capture, with native `UInt64` columns for `<= 64b`, masked little-endian binary (`val_bin`/`xz_bin`) for `> 64b` (verified up to `2,048` bits), and a `has_x_wide` flag.
- **Hive-Partitioned Flat Epoch Layout (`tracedb-core::writer`):**
  - `t0_snapshots/e=<id>/0.vortex`: exact post-edge carry-forward state at `t_start` (`dt = 0`, `0.04%–0.44%` of disk).
  - `events/e=<id>/0.vortex`: strictly `dt > 0` (`dt: UInt32 = (t - t_start) / tick_step` via per-epoch `gcd`), sorted by `(module_id, signal_id, dt)` and compressed with **Vortex Compact** (`Pco` + `Zstd` + `8,192`-row `ZonedLayout`).
  - `chunk_index.vortex`: per-`(module_id, epoch_id)` pruning metadata (`t_start`, `t_end`, `tick_step`, `has_x`, `has_z`, `first_x_time`, `last_x_time`, `has_new_x`, `first_new_x_time`, `last_new_x_time`).
- **Query Engine (`queries/` + `tracedb-mcp`):** Embedded `DuckDB 2.0 LTS` (`LOAD vortex;`) — zero server daemon, zero commercial waveform licenses, `1–19 ms` cold/warm SQL including reset-straddling `Q3` (`has_new_x` skips persistent unreset datapath `X`s) and exact half-open `[dt, next_dt)` handshake stall spans (`Q4`).

---

## Benchmarked Silicon Targets

| Tier | Target RTL | Simulator | Signals / Scopes | `slang` Match | Stimulus & Trace Scale |
|---|---|---|---|---:|---|
| **1** | **`PicoRV32`** (`RV32IM`) | `iverilog 13.0` (**4-state**) | `329` / `4` | `86.0%` | Looping SRAM firmware, `mem_ready` stalls, `128b` bus, high-Z window, `X` fault @ 85% → **`10M` cyc (`233.7M` ev, `215.6 MB` FST)** |
| **2** | **`OpenHW CV32E40P` 8-Core** (`RV32IM`) | `sv2v` + `iverilog 13.0` (**4-state**) | `10,474` / `1,257` (`≤2,048b`) | `87.6%` | 8× cores running `MUL`/`DIVU`/`SW`/`LW`, OBI stalls, **unreset `64b` datapath holding static `X`**, `32b` high-Z bus, post-reset `32'hDEAD_XXXX` load fault propagating across 15 RTL modules → **`100k` cyc (`69.5M` 4-state ev, `44.9 MB` FST)** |
| **3** | **`CHIPS Alliance VeeR EH1`** (`RV32IMC`) | `Verilator 5.054` (2-state) | `10,147` / `3,230` (`≤164b`) | **`98.96%`** | Silicon-proven 9-stage dual-issue core running **CoreMark (`cmark.hex`)** across IFU/DEC/EXU/LSU & AXI4 → **`500k` cyc (`255.8M` ev, `162.1 MB` FST)** |
| **4** | **`PULP RedMulE` NPU** (`64` FP16 PEs) | `Verilator 5.054` (2-state) | `46,738` / `2,546` (`≤412b`) | **`98.34%`** | 8×8 FPNew FP16 FMA array + `288b` TCDM streamer executing 80 continuous `32×32×32` FP16 GEMMs → **`50k` cyc (`326.6M` ev, `433.9 MB` FST)** |

---

## Headline Results: Vortex Compact vs. Raw `FST` (`wellen`)

**Verification Gate:** **`4,000 / 4,000` bit-exact differential `ASOF` probes (0 mismatches)** — `1,000` per target against `wellen` FST (including `588` off-grid timestamps and `2,048b` wide buses), plus **100% exact Q3 & Q4 parity** against `wellen` FST across all 4 targets.

| Workload | Engine | Disk Size | vs. `FST` | Cold Load / Ingest | `Q1` Single `ASOF` (Cold/Warm) | `Q2` Module Dump (Cold/Warm) | `Q3` `first_X` / `first_new_x` (Cold/Warm) | `Q4` Handshake Stalls (Cold/Warm) |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| **`PicoRV32` `10M`** *(4-state, 233.7M ev)* | Raw `FST` | `215.6 MB` | `1.00×` | `23.1 s` *(per open)* | `23,061` / `0.001 ms` | `23,061` / `0.25 ms` | `23,495` / `434.1 ms` | `23,075` / `14.7 ms` |
| | **Vortex (`e=50k` / `100k`)** | **`368.9` / `302.4 MB`** | **`1.71×` / `1.40×`** | `55.0` / `51.8 s` *(once)* | **`15` / `3 ms`** | **`9` / `9 ms`** | **`7` / `4 ms`** *(109× warm)* | **`5` / `5 ms`** |
| **`CV32E40P` 8c `100k`** *(4-state, 69.5M ev)* | Raw `FST` | `44.9 MB` | `1.00×` | `7.78 s` *(per open)* | `7,784` / `0.001 ms` | `7,784` / `0.01 ms` | **`8,514` / `729.9 ms`** | `7,786` / `1.92 ms` |
| | **Vortex (`e=10k`)** | `156.2 MB` | `3.48×` | `14.8 s` *(once)* | **`7` / `5 ms`** | **`8` / `6 ms`** | **`8` / `8 ms`** *(91× warm)* | **`7` / `6 ms`** |
| | **Vortex (`e=50k`)** | **`122.4 MB`** | **`2.72×`** | `15.8 s` *(once)* | **`15` / `8 ms`** | **`15` / `11 ms`** | **`14` / `10 ms`** *(73× warm)* | **`10` / `9 ms`** |
| **`VeeR EH1` `500k`** *(2-state, 255.8M ev)* | Raw `FST` | `162.1 MB` | `1.00×` | `16.33 s` *(per open)* | `16,332` / `0.001 ms` | `16,332` / `0.09 ms` | **`19,109` / `2,776.8 ms`** | `16,332` / `0.44 ms` |
| | **Vortex (`e=50k`)** | **`270.2 MB`** | **`1.67×`** | `51.3 s` *(once)* | **`17` / `7 ms`** | **`14` / `11 ms`** | **`2` / `1 ms`** *(2-state prune)* | **`11` / `8 ms`** |
| **`PULP RedMulE` `50k`** *(2-state, 326.6M ev)* | Raw `FST` | `433.9 MB` | `1.00×` | `26.27 s` *(per open)* | `26,269` / `0.0001 ms` | `26,269` / `0.02 ms` | **`29,161` / `2,892.6 ms`** | `26,269` / `0.02 ms` |
| | **Vortex (`e=5k`)** | **`491.0 MB`** | **`1.13×`** | `110.5 s` *(once)* | **`19` / `7 ms`** | **`14` / `10 ms`** | **`2` / `1 ms`** *(2-state prune)* | **`11` / `7 ms`** |

- **Key 4-state `CV32E40P` findings:**
  - Even with an unreset `64b` datapath holding static `X` across 100% of epochs, `has_new_x` (`non-X → X`) pruned **`99.69%`** of chunks (`13,784 / 13,827`) and pinpointed the injected post-reset fault (`core[2].data_rdata` at `850.275 µs`) in **`8 ms`** vs. `730 ms` warm / `8.5 s` cold FST.
  - Real 4-state `X`-propagation across 15 modules did **not** bloat Vortex Compact: faulted Epoch `8` (`12 MB`) compressed slightly *smaller* than clean Epochs `1–7` (`13–16 MB`).
- Raw benchmark JSONs: [benchmark_results.json](benchmark_results.json), [cv32e40p_benchmark_results.json](cv32e40p_benchmark_results.json), [veer_benchmark_results.json](veer_benchmark_results.json), [redmule_benchmark_results.json](redmule_benchmark_results.json).

---

## Reproducing All Results (One Command)

Anyone cloning this repository on macOS (Homebrew) or Linux can reproduce all 4 hardware tiers end-to-end:

```bash
git clone https://github.com/yashinovsky/tracedb.git
cd tracedb

# Full reproduction: installs tools & DuckDB vortex extension, builds workspace binaries,
# clones RTL fixtures, generates traces & slang ASTs, verifies 4,000 probes,
# and runs all benchmark suites.
./scripts/reproduce_all.sh

# Or run a single target / faster mode:
./scripts/reproduce_all.sh cv32e40p --skip-setup
./scripts/reproduce_all.sh picorv32 --skip-setup --quick
./scripts/reproduce_all.sh veer --skip-setup --quick
./scripts/reproduce_all.sh redmule --skip-setup --quick
```

### Script Reference (`scripts/`)

| Script | Purpose |
|---|---|
| `scripts/setup_env.sh` | Installs `duckdb` (2.0+), `icarus-verilog`, `sv2v`, `svlang` (`slang`), `verilator`, `bender`, `lz4`, DuckDB `vortex` extension, builds workspace release binaries, and runs the Hello Vortex smoke test |
| `scripts/fetch_fixtures.sh [all\|picorv32\|cv32e40p\|veer\|redmule]` | Clones `YosysHQ/picorv32`, `openhwgroup/cv32e40p`, `chipsalliance/Cores-VeeR-EH1`, and `pulp-platform/redmule` (+ `bender checkout`) |
| `scripts/gen_traces_picorv32.sh [--quick]` | Elaborates `PicoRV32` with `slang` and runs 4-state `iverilog` (`100k` / `1M` / `10M` cycles) |
| `scripts/gen_traces_cv32e40p.sh [--quick]` | Converts `CV32E40P` via `sv2v`, elaborates original `.sv` with `slang`, and runs 8-core 4-state `iverilog` (`20k` / `100k` cycles) |
| `scripts/gen_traces_veer.sh [--quick]` | Runs `veer.config`, elaborates `VeeR EH1` with `slang`, builds Verilator FST/VCD, runs CoreMark (`100k` / `500k` cycles) |
| `scripts/gen_traces_redmule.sh [--quick]` | Generates Bender filelist, elaborates `RedMulE` with `slang`, builds Verilator FST/VCD, runs `32×32×32` FP16 GEMMs (`10k` / `50k` cycles) |
| `scripts/verify_all.sh [all\|picorv32\|cv32e40p\|veer\|redmule]` | Mandatory 1,000-probe bit-exactness verification gate per target (DuckDB `read_vortex()` vs. `wellen` FST oracle) |
| `scripts/run_bench.py` | `PicoRV32` benchmark (`Vortex Compact/Default` vs. `FST`/`VCD`) + `epoch_size` sweep |
| `scripts/run_bench_cv32e40p.py` | 4-state 8-core `CV32E40P` benchmark (`Vortex Compact` vs. 4-state `FST`, `has_new_x` pruning & OBI stall parity) |
| `scripts/run_bench_veer.py` | `VeeR EH1` CoreMark (`100k` + `500k`) benchmark (`Vortex` vs. `FST`/`VCD`) |
| `scripts/run_bench_redmule.py` | `PULP RedMulE` FP16 GEMM (`10k` + `50k`) benchmark (`Vortex` vs. `FST`/`VCD`) |
| `scripts/reproduce_all.sh` | Top-level orchestrator chaining setup, fixtures, traces, verification, and benchmarks |
