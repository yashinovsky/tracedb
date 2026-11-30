# Contributing to TraceDB

Thank you for your interest in contributing to **TraceDB**! We welcome contributions from across the hardware and systems ecosystem—whether you write Rust columnar engines, C++ simulator VPI/DPI bridges, SystemVerilog/RTL testbenches, SQL analytics, or AI/MCP debugging tools.

All on-disk format and query semantics are governed by the [TraceDB Open Format Specification (v0.1)](docs/SPEC-v0.1.md).

---

## Workspace Architecture

TraceDB is organized into four focused workspace crates:

| Crate | Focus | Ideal For Contributors Working On |
|---|---|---|
| `tracedb-core` | IEEE 1800 dual-plane 4-state `BitVec4`, Arrow/Vortex schemas (`v2.1_ieee1800_hive`), `tick_step` quantization, `Manifest`, and conformance invariants. | Rust systems engineers, columnar format / Vortex / Arrow / Iceberg developers. |
| `tracedb-slang` | `slang` AST JSON parsing (`InstanceBody` deduplication, `GenerateBlockArray` scopes), signal catalog alignment, and structural Cone-of-Influence (`coi_edges`) extraction. | C++ / `slang` compiler engineers, SystemVerilog & RTL frontend developers. |
| `tracedb-ingest` | Streaming FST/VCD (`wellen`) and live simulator (VPI/DPI) epoch-scatter ingestion into Hive/Iceberg Vortex Compact partitions. | Simulator integration (Verilator, Icarus, VCS/Xcelium VPI/DPI), async Rust I/O & compression tuning. |
| `tracedb-mcp` | Embedded DuckDB (`LOAD vortex;`) SQL runner and Model Context Protocol (MCP) server for `ASOF` snapshots, `has_new_x` fault triage, and handshake stall analysis. | Verification engineers, SQL query optimizers, and AI/agent tool builders. |

---

## Development Setup

### Prerequisites

- **Rust** (stable toolchain supporting Edition 2024)
- **DuckDB 2.0+** with the `vortex` extension (`INSTALL vortex; LOAD vortex;`) for SQL integration & verification tests
- **Optional EDA toolchain** (only needed for regenerating RTL fixtures and full end-to-end benchmarks): `slang`, `verilator`, `iverilog`, `sv2v`, `bender`. Run `./scripts/setup_env.sh` to install them automatically on macOS or Linux.

### Building & Testing

Run the full workspace test suite:

```bash
cargo test --workspace
```

Before opening a pull request, please verify formatting and lints:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
```

If your change touches 4-state encoding, epoch boundaries, pruning metadata, or SQL query logic, also run the bit-exact differential verification gate against `wellen` FST:

```bash
./scripts/verify_all.sh
```

---

## Specification & Conformance Changes

- Changes to on-disk schemas, bit-plane encoding, partition paths, or pruning invariants **must** update [`docs/SPEC-v0.1.md`](docs/SPEC-v0.1.md) in the same PR and include unit tests covering the corresponding golden conformance vectors (`TV-01` through `TV-10`).
- Zero bit-exactness regressions are permitted: every PR affecting data representation or query execution must pass `100%` parity against the reference waveform oracle.

---

## Branch Protection & Pull Request Policy

- **`main` is a protected branch:** Direct pushes, force pushes, and branch deletions on `main` are disabled.
- **Pull Requests only:** All changes must be submitted via a Pull Request targeting `main` from a feature branch or fork.
- **Required approval:** Every PR requires approval from the repository code owner (`@yashinovsky`, enforced via [`.github/CODEOWNERS`](.github/CODEOWNERS)). Stale approvals are automatically dismissed on new pushes.
- **Required CI checks:** All GitHub Actions CI checks (`cargo fmt`, `cargo clippy`, and `cargo test --workspace`) must pass before merge.

## Pull Request Guidelines

1. **Keep PRs focused:** One feature, bug fix, or spec refinement per pull request.
2. **Explain the "why":** Include motivation, affected crates, and benchmark or verification output where relevant.
3. **Add tests:** Every bug fix should include a regression test; new RTL/simulator edge cases (e.g., wide `>64b` buses, reset-straddling epochs, delta-cycle glitches, unreset `X` datapaths) make great golden test vectors.

---

## License

By contributing to TraceDB, you agree that your contributions will be licensed under the [Apache License 2.0](LICENSE).
