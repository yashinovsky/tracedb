# tracedb-stage1

Stage 1 proof-of-thesis implementation of a simple, serverless **Columnar Waveform Store** (`Vortex` + `DuckDB 2.0 LTS`) aligned with `slang` RTL metadata and benchmarked on authentic 4-state `PicoRV32` traces (`iverilog`).

## Architecture
- **Metadata:** `slang --ast-json` → `signals.vortex` (`module_id`, `signal_id`, `bit_width`, `rtl_file`, `rtl_line`)
- **Ingest:** Rust `tracedb-ingest` (`wellen` + `vortex`) using zero-sort per-signal Epoch scatter
- **Storage:** Flat 2-file-per-Epoch `.vortex` layout (`t0_snapshots/e=<k>.vortex`, `events/e=<k>.vortex`) + `chunk_index.vortex` (`has_x`, `has_z`, `first_x_time`)
- **4-State Encoding:** IEEE 1800 `(aval, bval)` dual-plane (`val_u64`/`xz_u64` for `<= 64b`, `val_bin`/`xz_bin` for `> 64b`)
- **Query Engine:** Embedded `DuckDB 2.0 LTS` (`INSTALL vortex; LOAD vortex;`)
- **Verification & Baselines:** 1,000-probe bit-exactness gate vs. `wellen` FST + 4-baseline benchmark (`FST`, `VCD`, `SQLite`, `Parquet`)
