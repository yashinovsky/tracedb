# TraceDB Open Format Specification — Version 0.1.0

| Field | Value |
|---|---|
| **Specification Version** | `0.1.0` |
| **On-Disk Schema Identifier** | `v2.1_ieee1800_hive` |
| **Status** | Draft Standard (Reference Implementation Verified) |
| **License** | Apache License 2.0 ([`LICENSE`](../LICENSE)) |
| **Foundational Stack** | LF Vortex (`.vortex`) · Apache Arrow · Apache Iceberg |

---

## 1. Status, Goals & Scope

TraceDB is an open, columnar RTL waveform lakehouse format designed to replace opaque, stream-oriented waveform dumps (`VCD`, `FST`, `FSDB`) for modern hardware verification, regression analytics, and AI-assisted RTL debugging.

### 1.1 Design Goals

1. **Bit-Exact IEEE 1800 4-State Semantics:** Preserve full 4-state (`0`, `1`, `X`, `Z`) fidelity across arbitrary signal widths (from `1`-bit scalars to multi-kilobit buses) using a representation directly compatible with simulator VPI/DPI memory layouts.
2. **Serverless Sub-20 ms Random Access:** Enable embedded analytical SQL engines (such as DuckDB via `LOAD vortex;`) and AI/MCP agents to execute single-signal `ASOF` probes, full-module snapshots, post-reset `X`-fault searches, and protocol stall scans in milliseconds without loading entire traces into RAM.
3. **Deterministic, Sort-Free Streaming Ingestion:** Partition simulation time into bounded epochs so writers can stream arbitrarily long multi-million-cycle traces within bounded memory while emitting physically sorted columnar files.
4. **Metadata-Pruned Fault & Anomaly Triage:** Maintain compact per-`(module_id, epoch_id)` zone summaries—including `non-X → X` transition tracking (`has_new_x`)—to prune clean and static-`X` epochs before reading event payloads.
5. **Seamless Single-Run to Multi-Run Lakehouse Scaling:** Support both self-contained single-run directories and multi-run Apache Iceberg regression lakehouses with deduplicated RTL metadata and static Cone-of-Influence (`coi_edges`) graphs.

### 1.2 Conformance Language (RFC 2119)

The key words **MUST**, **MUST NOT**, **REQUIRED**, **SHALL**, **SHALL NOT**, **SHOULD**, **SHOULD NOT**, **RECOMMENDED**, **MAY**, and **OPTIONAL** in this document are to be interpreted as described in [RFC 2119](https://datatracker.ietf.org/doc/html/rfc2119).

---

## 2. IEEE 1800 Dual-Plane 4-State Encoding

TraceDB encodes every RTL bit-vector value using two parallel bit-planes: a **value plane** (`aval` / `val`) and a **control / unknown-mask plane** (`bval` / `xz`).

### 2.1 Normative 2-Bit Truth Table

For every bit index $i \in [0, \text{bit\_width} - 1]$ (where bit $0$ is the least-significant bit, LSB):

| `val` (`aval`) | `xz` (`bval`) | `(aval, bval)` | Logic State | Description |
|:---:|:---:|:---:|:---:|---|
| `0` | `0` | `00` | **`0`** | Logic zero (2-state) |
| `1` | `0` | `10` | **`1`** | Logic one (2-state) |
| `1` | `1` | `11` | **`X`** | Unknown / contention (4-state) |
| `0` | `1` | `01` | **`Z`** | High-impedance / floating (4-state) |

All writers and readers **MUST** enforce this exact truth table. The following bitwise identities hold across both narrow and wide planes:

- **2-state check:** `xz == 0`
- **Bitwise `X` mask:** `x_mask = xz & val` (signal contains at least one `'X'` iff `(xz & val) != 0`)
- **Bitwise `Z` mask:** `z_mask = xz & ~val` (signal contains at least one `'Z'` iff `(xz & ~val) != 0`)
- **Exact 2-state literal match (`== K`):** `xz == 0 AND val == K`

### 2.2 Narrow (`<= 64` Bits) vs. Wide (`> 64` Bits) Physical Split

To maximize SIMD throughput and Vortex numeric compression (`Pco`/bit-packing) for standard scalar and word-sized RTL signals while supporting arbitrary-width buses (verified up to `2,048+` bits), every value row carries both narrow and wide columns:

| Signal Width | `is_wide` | `val_u64` / `xz_u64` | `val_bin` / `xz_bin` | `has_x_wide` |
|---|---|---|---|---|
| `1 <= bit_width <= 64` | `false` | Active masked LSB-first `UInt64` planes | **MUST** be `NULL` | **MUST** be `false` |
| `bit_width > 64` | `true` | **MUST** be `0` | Active masked little-endian `Binary` planes | `true` iff any bit is `'X'` |

#### Unused High-Bit Zero-Masking Invariant

- **Narrow signals (`bit_width <= 64`):** Bits `[bit_width .. 63]` of both `val_u64` and `xz_u64` **MUST** be `0`. Specifically, writers **MUST** mask both words with:
  - `0` if `bit_width == 0`
  - `(1u64 << bit_width) - 1` if `1 <= bit_width < 64`
  - `u64::MAX` (`0xFFFF_FFFF_FFFF_FFFF`) if `bit_width == 64`
- **Wide signals (`bit_width > 64`):** Both `val_bin` and `xz_bin` **MUST** be non-null byte slices of exact length:
  $$\text{nbytes} = \left\lceil \frac{\text{bit\_width}}{8} \right\rceil = \left\lfloor \frac{\text{bit\_width} + 7}{8} \right\rfloor$$
  Bytes are ordered **little-endian**: byte `0` holds bits `[0..7]`, and bit $i$ is stored at byte `i / 8`, bit position `i % 8`. The unused upper bits of the final byte `buf[nbytes - 1]` **MUST** be zero-masked with:
  ```text
  top_byte_mask(width) = 0xFF                if width % 8 == 0
                       = (1 << (width % 8)) - 1  otherwise
  ```
  *Example:* For a `70`-bit all-`'X'` signal, `nbytes = 9`, bytes `0..=7` are `0xFF`, and byte `8` is `0x3F` (`0b0011_1111`) in both `val_bin` and `xz_bin`.
- **`has_x_wide` invariant:** `has_x_wide` **MUST** be `true` if and only if `bit_width > 64` AND there exists at least one byte index $b \in [0, \text{nbytes}-1]$ such that `(val_bin[b] & xz_bin[b]) != 0`. This allows SQL queries to detect `'X'` states on arbitrarily wide buses without scanning or unpacking binary buffers.

### 2.3 Canonical 9-State (IEEE 1164 / VCD / FST) Mapping

When ingesting 9-state waveforms (e.g., VHDL `std_logic`, `FST`, `wellen::Bit`), writers **MUST** project 9-state symbols onto the 4-state plane as follows:

| Source Symbol | `wellen::Bit` Code | Mapped 4-State | `val` (`aval`) | `xz` (`bval`) |
|---|:---:|:---:|:---:|:---:|
| `'0'` (forcing 0), `'L'` / `'l'` (weak 0) | `0`, `7` | **`0`** | `0` | `0` |
| `'1'` (forcing 1), `'H'` / `'h'` (weak 1) | `1`, `4` | **`1`** | `1` | `0` |
| `'Z'` / `'z'` (high-impedance) | `3` | **`Z`** | `0` | `1` |
| `'X'`/`'x'`, `'U'`/`'u'`, `'W'`/`'w'`, `'-'` | `2`, `5`, `6`, `8` | **`X`** | `1` | `1` |

### 2.4 Initial Uninitialized State (`all_x`)

Before any waveform value change occurs for a signal at or prior to `t = 0`, its initial carry-forward state **MUST** be all-`'X'` (`val = mask`, `xz = mask`, `has_x = (bit_width > 0)`, `has_z = false`), honoring the high-bit zero-masking invariant.

### 2.5 Zero-Copy Simulator ABI Compatibility (`vpi_user.h` & SV DPI)

TraceDB's `(val, xz)` truth table (`00=0, 10=1, 11=X, 01=Z`) is intentionally identical to the IEEE 1800 standard C structures exposed by all major RTL simulators (Verilator, VCS, Xcelium, Questa, Icarus Verilog):

```c
/* IEEE 1800-2023 vpi_user.h */
typedef struct t_vpi_vecval {
    PLI_INT32 aval; /* maps directly to val_u64 / val_bin */
    PLI_INT32 bval; /* maps directly to xz_u64  / xz_bin  */
} s_vpi_vecval;

/* IEEE 1800-2023 svdpi.h */
typedef struct t_vpi_vecval svLogicVecVal; /* uint32_t aval, bval; */
```

Because IEEE 1800 stores multi-word `svLogicVecVal` arrays in 32-bit little-endian word order:
- Signals with `bit_width <= 32` copy directly via `val_u64 = vec[0].aval & mask; xz_u64 = vec[0].bval & mask;`.
- Signals with `33 <= bit_width <= 64` combine two 32-bit words with two shifts (`(u64(vec[1].aval) << 32) | vec[0].aval`).
- Signals with `bit_width > 64` de-interleave `aval` and `bval` 32-bit words directly into little-endian `val_bin` and `xz_bin` byte slices (truncating/masking to `ceil(bit_width / 8)` bytes) with **zero per-bit transcoding**.

---

## 3. Directory Layout & Hive / Iceberg Partitioning

### 3.1 Single-Run Layout (`v2.1_ieee1800_hive`)

A self-contained single-run TraceDB store **MUST** use the following Hive-partitioned directory layout:

```text
<store_dir>/
├── manifest.json                 # Run metadata & schema identifier
├── signals.vortex                # Signal catalog (module_id, signal_id, RTL source info)
├── chunk_index.vortex            # Per-(module_id, epoch_id) pruning & timing index
├── t0_snapshots/
│   ├── e=0/0.vortex              # Carry-in post-edge state at t_start for epoch 0
│   ├── e=1/0.vortex              # Carry-in post-edge state at t_start for epoch 1
│   └── e=<epoch_id>/0.vortex     # One file per epoch_id in [0 .. num_epochs - 1]
└── events/
    ├── e=0/0.vortex              # Value changes with t_start < t < t_end (dt > 0)
    ├── e=1/0.vortex
    └── e=<epoch_id>/0.vortex
```

#### Directory & Path Rules

- Partition directories **MUST** use unpadded base-10 Hive key-value syntax `e=<epoch_id>` (e.g., `e=0`, `e=42`), where `<epoch_id>` matches `chunk_index.epoch_id`.
- Relative paths recorded in `chunk_index.t0_path` and `chunk_index.events_path` **MUST** use forward slashes (`/`) relative to `<store_dir>` (e.g., `t0_snapshots/e=0/0.vortex` and `events/e=0/0.vortex`).
- For every `epoch_id ∈ [0, num_epochs - 1]`, both `t0_snapshots/e=<epoch_id>/0.vortex` and `events/e=<epoch_id>/0.vortex` **MUST** exist (even if `events` contains zero rows for a completely quiet epoch).

#### Normative `manifest.json` Schema

`<store_dir>/manifest.json` **MUST** be a UTF-8 JSON object containing at minimum the following fields:

| Field | JSON Type | Normative Requirement |
|---|---|---|
| `format` | `string` | **MUST** be `"vortex"` |
| `compression` | `string` | `"compact"` (RECOMMENDED) or `"default"` |
| `schema_version` | `string` | **MUST** be `"v2.1_ieee1800_hive"` for this specification |
| `vortex_crate_version` | `string` | SemVer string of the Vortex writer library (e.g., `"0.95.0"`) |
| `source_waveform` | `string` | Path or URI of the source waveform or live simulator target |
| `slang_json` | `string` | Path or URI of the elaborated RTL AST JSON (empty string if none) |
| `epoch_size` | `uint64` | Fixed simulation tick span per epoch (`> 0`) |
| `total_time` | `uint64` | Maximum simulation timestamp present in the trace |
| `num_epochs` | `uint32` | **MUST** equal `floor(total_time / epoch_size) + 1` |
| `total_events` | `uint64` | Total number of event rows emitted across all `events/e=*/0.vortex` files |
| `matched_signals` | `uint64` | Count of catalog signals matched to RTL AST metadata |
| `unmatched_signals` | `uint64` | Count of catalog signals without RTL AST source metadata |
| `total_waveform_signals` | `uint64` | **MUST** equal `matched_signals + unmatched_signals` and `COUNT(*)` of `signals.vortex` |
| `match_ratio` | `number` | `matched_signals / total_waveform_signals` (`1.0` if `0` signals) |
| `ingest_wall_ms` | `uint64` | Optional/informational wall-clock ingest latency in milliseconds |

### 3.2 Multi-Run Lakehouse Extension (Apache Iceberg / Hive)

To support regression farms containing thousands of simulation runs across shared RTL commits without duplicating static design metadata, v0.1 defines an OPTIONAL multi-run lakehouse layout compatible with Apache Iceberg:

```text
<lakehouse_root>/
├── metadata/                                 # Apache Iceberg table metadata & manifests (OPTIONAL)
├── runs.vortex                               # Global run registry (run_id, design_hash, status, ...)
├── signals/
│   └── design_hash=<H>/
│       ├── signals.vortex                    # Deduplicated RTL signal catalog for design <H>
│       └── coi_edges.vortex                  # Static structural Cone-of-Influence graph for design <H>
├── chunk_index/
│   └── run_id=<R>/0.vortex                   # Per-run pruning index (or Iceberg-managed table)
├── t0_snapshots/
│   └── run_id=<R>/e=<K>/0.vortex             # Partitioned by (run_id, epoch_id)
└── events/
    └── run_id=<R>/e=<K>/0.vortex             # Partitioned by (run_id, epoch_id)
```

#### Lakehouse Partitioning Rules

- **`design_hash=<H>`:** A lowercase hexadecimal cryptographic digest (RECOMMENDED: 64-char SHA-256 or BLAKE3) uniquely identifying the elaborated RTL design hierarchy and signal numbering. Multiple runs sharing the same RTL build **SHOULD** share one `signals/design_hash=<H>/` directory.
- **`run_id=<R>/e=<K>/0.vortex`:** Event and snapshot partitions **MUST** place `run_id` as the outer partition key and `e=<epoch_id>` as the inner partition key, mapping directly onto an Apache Iceberg partition spec `PARTITIONED BY (identity(run_id), identity(epoch_id))`.
- **Iceberg Catalog Integration:** When managed by Apache Iceberg, writers **MAY** register `.vortex` files directly as Iceberg data files and mirror `chunk_index` columns (`module_id`, `epoch_id`, `t_start`, `t_end`, `has_x`, `has_new_x`) into Iceberg manifest statistics for atomic multi-writer commits, snapshot time-travel, and object-store (`S3`/`GCS`) predicate pushdown.

---

## 4. Normative Arrow / Vortex Table Schemas

All `.vortex` files **MUST** conform to the exact Apache Arrow logical column names, types, nullability, and physical sort orders specified below.

### 4.1 `signals` (`signals.vortex`)

**Physical Sort Order:** `(module_id ASC, full_path ASC)` — which is strictly equivalent to `signal_id ASC` because `signal_id` is assigned densely from `0` to `N - 1` after sorting.

| Column | Arrow Type | Nullable | Semantics |
|---|---|:---:|---|
| `signal_id` | `UInt32` | No | Dense zero-based canonical identifier (`0 .. N-1`), unique per design. |
| `module_id` | `UInt16` | No | Dense hierarchy scope ID (`1 .. M`; `0` reserved for root/empty scope). |
| `module_path` | `Utf8` | No | Normalized hierarchical instance scope path (e.g., `tb.dut.u_exu`). |
| `signal_name` | `Utf8` | No | Signal name relative to `module_path` (unique within `module_id`). |
| `full_path` | `Utf8` | No | Normalized full hierarchical path (`<module_path>.<signal_name>`). |
| `bit_width` | `UInt16` | No | Bit width (`1 .. 65535`). |
| `is_wide` | `Boolean` | No | **MUST** equal `bit_width > 64`. |
| `rtl_file` | `Utf8` | Yes | Source RTL filename from elaborated AST (`NULL` if unmatched). |
| `rtl_line` | `UInt32` | Yes | 1-based source RTL declaration line (`NULL` if unmatched). |

### 4.2 `chunk_index` (`chunk_index.vortex`)

**Physical Sort Order:** `(epoch_id ASC, module_id ASC)`. Contains exactly one row per `(module_id, epoch_id)` pair present in the signal catalog.

| Column | Arrow Type | Nullable | Semantics |
|---|---|:---:|---|
| `module_id` | `UInt16` | No | Hierarchy scope ID matching `signals.module_id`. |
| `epoch_id` | `UInt32` | No | Zero-based epoch number (`0 .. num_epochs - 1`). |
| `t_start` | `UInt64` | No | Inclusive epoch start tick: `epoch_id * epoch_size`. |
| `t_end` | `UInt64` | No | Exclusive epoch end tick: `t_start + epoch_size`. |
| `tick_step` | `UInt64` | No | Per-epoch GCD quantization step (`>= 1`). Identical across all `module_id` rows of the same `epoch_id`. |
| `event_count` | `UInt64` | No | Count of `events` rows (`dt > 0`) for this `(module_id, epoch_id)`. |
| `has_x` | `Boolean` | No | `true` iff any signal in `(module_id, epoch_id)` holds `'X'` at `t_start` or any event in `(t_start, t_end)`. |
| `has_z` | `Boolean` | No | `true` iff any signal in `(module_id, epoch_id)` holds `'Z'` at `t_start` or any event in `(t_start, t_end)`. |
| `first_x_time` | `UInt64` | Yes | Earliest timestamp $t \in [t_{\text{start}}, t_{\text{end}})$ with an `'X'` observation (`NULL` iff `has_x == false`). |
| `last_x_time` | `UInt64` | Yes | Latest timestamp $t \in [t_{\text{start}}, t_{\text{end}})$ with an `'X'` observation (`NULL` iff `has_x == false`). |
| `has_new_x` | `Boolean` | No | `true` iff any signal transitions `non-X -> X` at `t_start` or in `(t_start, t_end)`. |
| `first_new_x_time` | `UInt64` | Yes | Earliest `non-X -> X` transition timestamp in $[t_{\text{start}}, t_{\text{end}})$ (`NULL` iff `has_new_x == false`). |
| `last_new_x_time` | `UInt64` | Yes | Latest `non-X -> X` transition timestamp in $[t_{\text{start}}, t_{\text{end}})$ (`NULL` iff `has_new_x == false`). |
| `t0_path` | `Utf8` | No | Relative path to the epoch's snapshot file (`t0_snapshots/e=<epoch_id>/0.vortex`). |
| `events_path` | `Utf8` | No | Relative path to the epoch's events file (`events/e=<epoch_id>/0.vortex`). |

### 4.3 `t0_snapshots` (`t0_snapshots/e=<epoch_id>/0.vortex`)

**Physical Sort Order:** `(module_id ASC, signal_id ASC)`. Contains **exactly one row per signal** in `signals.vortex`, capturing the exact settled state at `t_start` (`dt = 0`).

| Column | Arrow Type | Nullable | Semantics |
|---|---|:---:|---|
| `module_id` | `UInt16` | No | Hierarchy scope ID. |
| `signal_id` | `UInt32` | No | Canonical signal ID. |
| `t_snapshot` | `UInt64` | No | **MUST** equal `t_start` of this epoch. |
| `val_u64` | `UInt64` | No | Masked `aval` plane (`<= 64b`); `0` if `is_wide`. |
| `xz_u64` | `UInt64` | No | Masked `bval` plane (`<= 64b`); `0` if `is_wide`. |
| `val_bin` | `Binary` | Yes | Masked little-endian `aval` bytes (`> 64b`); `NULL` if `!is_wide`. |
| `xz_bin` | `Binary` | Yes | Masked little-endian `bval` bytes (`> 64b`); `NULL` if `!is_wide`. |
| `has_x_wide` | `Boolean` | No | `true` iff `is_wide` and `(val_bin & xz_bin) != 0`. |

### 4.4 `events` (`events/e=<epoch_id>/0.vortex`)

**Physical Sort Order:** `(module_id ASC, signal_id ASC, dt ASC)`. Strictly unique on `(signal_id, dt)`.

| Column | Arrow Type | Nullable | Semantics |
|---|---|:---:|---|
| `module_id` | `UInt16` | No | Hierarchy scope ID. |
| `signal_id` | `UInt32` | No | Canonical signal ID. |
| `dt` | `UInt32` | No | Quantized epoch-local timestamp `(t - t_start) / tick_step`. **MUST** satisfy `dt >= 1`. |
| `val_u64` | `UInt64` | No | Masked `aval` plane (`<= 64b`); `0` if `is_wide`. |
| `xz_u64` | `UInt64` | No | Masked `bval` plane (`<= 64b`); `0` if `is_wide`. |
| `val_bin` | `Binary` | Yes | Masked little-endian `aval` bytes (`> 64b`); `NULL` if `!is_wide`. |
| `xz_bin` | `Binary` | Yes | Masked little-endian `bval` bytes (`> 64b`); `NULL` if `!is_wide`. |
| `has_x_wide` | `Boolean` | No | `true` iff `is_wide` and `(val_bin & xz_bin) != 0`. |

### 4.5 Lakehouse Extension: `runs` (`runs.vortex`)

**Physical Sort Order:** `(design_hash ASC, run_id ASC)`. Registers individual simulation runs in a multi-run lakehouse.

| Column | Arrow Type | Nullable | Semantics |
|---|---|:---:|---|
| `run_id` | `Utf8` | No | Globally unique run identifier (e.g., UUIDv7 or CI job slug). |
| `design_hash` | `Utf8` | No | Content hash linking to `signals/design_hash=<H>/`. |
| `test_name` | `Utf8` | No | Verification test / firmware name. |
| `seed` | `UInt64` | Yes | Simulator RNG seed (`NULL` if deterministic/unseeded). |
| `simulator` | `Utf8` | No | Simulator identifier (e.g., `verilator`, `iverilog`, `vcs`, `xcelium`). |
| `timescale_fs` | `UInt64` | No | Simulation time unit precision in femtoseconds (`1000` = `1 ps`). |
| `epoch_size` | `UInt64` | No | Fixed epoch tick span used for this run. |
| `total_time` | `UInt64` | No | Maximum timestamp in the run. |
| `num_epochs` | `UInt32` | No | `floor(total_time / epoch_size) + 1`. |
| `total_events` | `UInt64` | No | Total event rows across all epochs of this run. |
| `status` | `Utf8` | No | Outcome string (`pass`, `fail`, `timeout`, `error`). |
| `fail_time` | `UInt64` | Yes | First failure/assertion timestamp (`NULL` if passing). |
| `git_commit` | `Utf8` | Yes | Source repository commit SHA (`NULL` if unavailable). |
| `created_at_utc` | `Timestamp(Microsecond, Some("UTC"))` | No | UTC ingestion timestamp. |
| `schema_version` | `Utf8` | No | **MUST** be `"v2.1_ieee1800_hive"`. |

### 4.6 Lakehouse Extension: `coi_edges` (`signals/design_hash=<H>/coi_edges.vortex`)

**Physical Sort Order:** `(dst_signal_id ASC, src_signal_id ASC)`. Encodes the static RTL structural Cone-of-Influence (COI) graph extracted from the elaborated AST (`slang`), enabling automated backward root-cause slicing from an observed fault (`dst_signal_id`) to its driving signals (`src_signal_id`).

| Column | Arrow Type | Nullable | Semantics |
|---|---|:---:|---|
| `src_signal_id` | `UInt32` | No | Driving signal (`signals.signal_id`). |
| `dst_signal_id` | `UInt32` | No | Driven / load signal (`signals.signal_id`). |
| `src_module_id` | `UInt16` | No | Scope ID of `src_signal_id`. |
| `dst_module_id` | `UInt16` | No | Scope ID of `dst_signal_id`. |
| `edge_kind` | `UInt8` | No | `0` = combinational, `1` = sequential (register/FF), `2` = clock, `3` = reset, `4` = port alias. |
| `delay_cycles` | `UInt16` | No | `0` for combinational/alias edges; `>= 1` for sequential edges. |
| `rtl_file` | `Utf8` | Yes | Source file of the assignment or port connection. |
| `rtl_line` | `UInt32` | Yes | 1-based source line of the assignment or port connection. |

---

## 5. Epoch Boundary, Delta-Cycle & Timestamp Quantization Invariants

### 5.1 Epoch Time Intervals

Given a run-wide `epoch_size > 0` and maximum trace timestamp `total_time`:

- `num_epochs = floor(total_time / epoch_size) + 1`
- For each `epoch_id ∈ [0, num_epochs - 1]`:
  - `t_start = epoch_id * epoch_size`
  - `t_end = t_start + epoch_size`
- Epoch `epoch_id` owns the half-open time interval $[t_{\text{start}}, t_{\text{end}})$.

### 5.2 Delta-Cycle Last-Write-Wins Collapse

RTL simulators frequently emit multiple zero-delay (delta-cycle) value updates for the same signal at an identical simulation timestamp `t` (for example, blocking/non-blocking assignments or combinational glitch resolution).

- Writers **MUST** collapse consecutive changes for the same `(signal_id, t)` into a single settled value using **last-write-wins** semantics before computing epoch statistics or writing rows.
- Consequently, within any `events/e=<epoch_id>/0.vortex` file, `(signal_id, dt)` **MUST** be strictly unique, and `dt` values for a given `signal_id` **MUST** be strictly increasing (`dt[k] < dt[k+1]`).

### 5.3 Boundary Folding (`t == t_start` → `t0_snapshots`)

For every signal and every epoch `e` with interval $[t_{\text{start}}, t_{\text{end}})$:

1. The signal's carry-forward state `curr` **MUST** reflect all changes strictly prior to `t_start` (or `all_x(bit_width)` if no change occurred before `t_start`).
2. If the signal has a change at exact timestamp `t == t_start`, the writer **MUST** fold that change into `curr` (updating `t0_new_x = !prev.has_x && curr.has_x`) and emit `curr` as the `t0_snapshots` row (`t_snapshot = t_start`, logical `dt = 0`).
3. The writer **MUST NOT** emit a row at `t == t_start` into `events/e=<epoch_id>/0.vortex`.
4. The `events` file **MUST** contain strictly those changes with $t_{\text{start}} < t < t_{\text{end}}$ (equivalently `dt >= 1`).

**Rationale:** Reserving `dt = 0` exclusively for `t0_snapshots` guarantees (a) zero tie-breaking ambiguity when unioning `t0_snapshots` (`0::UINTEGER`) with `events`, (b) complete carry-in state for every signal at every epoch boundary even across quiet epochs, and (c) self-contained single-epoch `ASOF` evaluation without scanning prior epochs.

### 5.4 Per-Epoch `tick_step` GCD Quantization

To halve timestamp column width from `UInt64` to `UInt32` and maximize `Pco`/delta compression without losing picosecond or femtosecond precision:

- For each epoch `e`, the writer **MUST** compute:
  $$\text{tick\_step}(e) = \gcd\bigl(\{\, t - t_{\text{start}} \mid t \in \text{events}(e) \,\}\bigr)$$
  If `events(e)` is empty (or contains no positive deltas), `tick_step(e)` **MUST** be `1`.
- Every event timestamp `t` in epoch `e` is encoded as:
  $$\text{dt} = \frac{t - t_{\text{start}}}{\text{tick\_step}(e)} \in [1, 2^{32}-1]$$
- If `(t - t_start) / tick_step > u32::MAX`, the writer **MUST** return an error rather than silently truncating; callers **SHOULD** select a smaller `epoch_size`.
- Exact lossless timestamp reconstruction is:
  $$t = t_{\text{start}} + \text{dt} \times \text{tick\_step}(e)$$

*Behavior across simulation styles:*
- Synchronous 5,000 ps half-cycle clock → `tick_step = 5000`, `dt ∈ {1, 2, 3, ...}`.
- Multi-clock (5,000 ps & 3,000 ps) → `tick_step = 1000`.
- Gate-level SDF with 1 ps jitter → `tick_step = 1` (exact fallback, zero precision loss).

### 5.5 `module_id` Assignment & Physical Sort Order

1. **Exclusion of Non-Signal Entries:** Compile-time HDL parameters/localparams (`VarType::Parameter`) and non-bitvector variables (zero-width, strings, floating-point reals) **SHOULD** be omitted from `signals.vortex`.
2. **Path Normalization:** Hierarchical paths **SHOULD** strip any leading Verilator `TOP.` wrapper prefix and remove Verilog escaped-identifier backslashes (`\`).
3. **Alias Deduplication:** When multiple hierarchy paths alias the same underlying waveform `SignalRef`, writers **MUST** emit one canonical row, preferring RTL-AST-matched paths and deeper instance paths.
4. **Scope-Preserving `module_id` Assignment:** All unique non-empty `module_path` strings (whether or not matched to `slang` AST metadata) **MUST** be sorted lexicographically and assigned dense `module_id` values `1 .. M`. `module_id = 0` (`__root__`) is reserved exclusively for signals with an empty `module_path`. Unmatched simulator/shim wires with valid scopes **MUST NOT** be collapsed into `module_id = 0`, preserving fine-grained module pruning.
5. **Sort-Free Emission:** Assigning `signal_id = 0 .. N-1` in `(module_id ASC, full_path ASC)` order and iterating signals in `signal_id` order while streaming chronological changes per epoch naturally emits:
   - `t0_snapshots` sorted by `(module_id ASC, signal_id ASC)`
   - `events` sorted by `(module_id ASC, signal_id ASC, dt ASC)`
   with zero post-ingest sorting.

---

## 6. Zone Pruning & `has_new_x` Transition Semantics

TraceDB provides two nested levels of metadata pruning:

1. **Coarse-Grain Index Pruning (`chunk_index.vortex`):** Eliminates entire `(module_id, epoch_id)` pairs—and entire epoch files—before touching any event payload.
2. **Fine-Grain Columnar Zone Pruning (`ZonedLayout`):** Inside an opened `0.vortex` file, Vortex `8,192`-row min/max zone maps skip all row groups whose `(module_id, signal_id, dt)` bounds cannot satisfy the query predicate.

### 6.1 `has_x` vs. `has_new_x` Normative Definitions

For each `(module_id, epoch_id)` row in `chunk_index.vortex`, writers **MUST** track both **state presence** (`has_x`) and **fault onset transitions** (`has_new_x`):

| Metric | Updated When | Timestamp Bounds |
|---|---|---|
| `has_x`, `first_x_time`, `last_x_time` | Any signal in `module_id` has `has_x == true` at `t_start` (in `t0_snapshots`) OR at any event `t ∈ (t_start, t_end)`. | `min(t)` / `max(t)` over all `'X'`-bearing observations (`NULL` if `!has_x`). |
| `has_new_x`, `first_new_x_time`, `last_new_x_time` | Any signal in `module_id` undergoes a **`non-X → X` transition** (`!prev.has_x && curr.has_x`) at `t == t_start` (folded into `t0_snapshots` relative to state `< t_start`) OR at any event `t ∈ (t_start, t_end)` (relative to its immediately preceding state). | `min(t)` / `max(t)` over all `non-X → X` transitions (`NULL` if `!has_new_x`). |
| `has_z` | Any signal in `module_id` has `has_z == true` at `t_start` OR at any event `t ∈ (t_start, t_end)`. | Boolean presence flag. |

#### Edge-Case Semantics

- **Time `t = 0` initialization:** Because every signal initializes to `all_x` (`prev.has_x = true`), an unreset signal holding `'X'` from `t = 0` sets `has_x = true` (`first_x_time = 0`) and `has_new_x = false`.
- **Granularity in v0.1:** `is_new_x` is defined at **signal granularity** (`!prev.has_x && curr.has_x`). A transition from a partially-`'X'` value to another partially-`'X'` value on the same signal updates `last_x_time` but does **not** set `has_new_x`.

### 6.2 Solving Reset-Straddling & Unreset Datapath Noise

1. **Reset-Straddling Epochs:** In real RTL simulations, reset often deasserts at `MIN_X_T` strictly inside an epoch ($t_{\text{start}} < \text{MIN\_X\_T} < t_{\text{end}}$). Because pre-reset registers hold `'X'` at $t_{\text{start}}$, `first_x_time` equals $t_{\text{start}} < \text{MIN\_X\_T}$. A naive filter `first_x_time >= MIN_X_T` **MUST NOT** be used, as it would falsely prune the reset-straddling epoch and miss a post-reset fault in the same epoch. Compliant readers **MUST** prune with `last_x_time >= MIN_X_T` (or `last_new_x_time >= MIN_X_T`).
2. **Unreset Datapath Static `X`s:** Authentic 4-state RTL designs (such as register files, SRAM arrays, or unreset pipeline payload registers) legitimately hold static `'X'` values across 100% of epochs. Filtering solely on `has_x = true` cannot skip those epochs. Filtering on `has_new_x = true AND last_new_x_time >= MIN_X_T` ignores static carried-over `'X'` states completely (pruning `> 99.6%` of chunks on 8-core 4-state `CV32E40P`) and isolates newly injected post-reset `'X'` faults directly.

---

## 7. Vortex Physical Encoding Profile

TraceDB uses [LF Vortex](https://vortex.dev) (`.vortex`) as its physical columnar file format.

### 7.1 Recommended Profile: Vortex Compact

Compliant writers **SHOULD** write all `.vortex` files using the **Vortex Compact** layout strategy:

```rust
let btr = BtrBlocksCompressorBuilder::from_session(&session).with_compact();
let strategy = WriteStrategyBuilder::from_session(&session)
    .with_btrblocks_builder(btr)
    .build();
```

This profile combines:
- **`BtrBlocks` Compact Cascaded Compression:** Uses **Pco** (Pcodec) for numeric columns (`signal_id`, `dt`, `val_u64`, `xz_u64`) and **Zstd** for variable-width binary/string columns (`val_bin`, `xz_bin`, `full_path`) alongside Constant, Run-End, Dictionary, Frame-of-Reference, and BitPacking encodings.
- **`8,192`-Row `ZonedLayout`:** Automatically indexes min/max statistics every `8,192` rows, enabling predicate pushdown on sorted `(module_id, signal_id, dt)` keys without decompressing non-matching modules or signals.
- **FlatBuffers Zero-Parse Footer:** Allows readers (such as DuckDB `read_vortex()`) to open epoch files and read column zone maps in a single footer I/O with sub-millisecond cold startup.

### 7.2 Why Compact Is Recommended Over Default

| Aspect | Vortex Default | Vortex Compact (**RECOMMENDED**) |
|---|---|---|
| Primary codecs | Lightweight SIMD BitPack / FOR / ALP | `Pco` + `Zstd` + BtrBlocks cascade |
| On-disk size vs. raw `FST` | Typically `2.5×–4.5×` | `1.13×–2.72×` across 4 silicon targets |
| Cold query I/O | Larger byte reads per zoned stripe | Minimal disk reads; `1–19 ms` cold/warm SQL |
| 4-state `X`-fault behavior | Moderate bloat on dual-plane bursts | Faulted epochs compress tightly (often smaller than high-entropy data epochs) |

Writers **MAY** support `"default"` compression for transient scratch stores where write CPU is prioritized over storage density, and **MUST** record the chosen profile in `manifest.json` (`"compression": "compact" | "default"`).

---

## 8. Reference Query Semantics

All compliant query engines **MUST** adhere to the following exact semantics. Reference implementations are shown in DuckDB 2.0+ SQL (`LOAD vortex;`).

### 8.1 Q1: Exact 4-State Single-Signal `ASOF` Lookup (Including Off-Grid `TARGET_T`)

Given `TARGET_T ∈ [0, total_time]`, select `EPOCH_ID = floor(TARGET_T / epoch_size)`.

Because every event in epoch `EPOCH_ID` has timestamp $t = t_{\text{start}} + \text{dt} \times \text{tick\_step}$, the condition $t \le \text{TARGET\_T}$ is mathematically equivalent to:
$$\text{dt} \le \left\lfloor \frac{\text{TARGET\_T} - t_{\text{start}}}{\text{tick\_step}} \right\rfloor$$
This holds **bit-for-bit even when `TARGET_T` is off-grid** (not divisible by `tick_step`).

```sql
LOAD vortex;
WITH meta AS MATERIALIZED (
  SELECT t_start, tick_step,
         ((TARGET_T::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE epoch_id = EPOCH_ID
  LIMIT 1
),
candidates AS (
  SELECT 0::UINTEGER AS dt, val_u64, xz_u64, val_bin, xz_bin
  FROM read_vortex('STORE_DIR/t0_snapshots/e=EPOCH_ID/0.vortex')
  WHERE module_id = TARGET_MOD AND signal_id = TARGET_SIG
  UNION ALL
  SELECT e.dt, e.val_u64, e.xz_u64, e.val_bin, e.xz_bin
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID/0.vortex') e, meta m
  WHERE e.module_id = TARGET_MOD
    AND e.signal_id = TARGET_SIG
    AND e.dt <= m.target_dt
)
SELECT (m.t_start + c.dt::UBIGINT * m.tick_step) AS last_change_t,
       c.val_u64, c.xz_u64, c.val_bin, c.xz_bin
FROM candidates c, meta m
ORDER BY c.dt DESC
LIMIT 1;
```

### 8.2 Q2: Full-Module 4-State `arg_max` Snapshot

Reconstructs the simultaneous 4-state vector of every signal in `TARGET_MOD` at `TARGET_T` in a single zoned scan (`arg_max(val_bin, dt)` and `arg_max(xz_bin, dt)` are added identically when projecting wide signals):

```sql
LOAD vortex;
WITH meta AS MATERIALIZED (
  SELECT t_start, tick_step,
         ((TARGET_T::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE epoch_id = EPOCH_ID
  LIMIT 1
),
combined AS (
  SELECT signal_id, 0::UINTEGER AS dt, val_u64, xz_u64
  FROM read_vortex('STORE_DIR/t0_snapshots/e=EPOCH_ID/0.vortex')
  WHERE module_id = TARGET_MOD
  UNION ALL
  SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID/0.vortex') e, meta m
  WHERE e.module_id = TARGET_MOD
    AND e.dt <= m.target_dt
)
SELECT s.signal_name,
       arg_max(c.val_u64, c.dt) AS val_u64,
       arg_max(c.xz_u64, c.dt)  AS xz_u64,
       (m.t_start + max(c.dt)::UBIGINT * m.tick_step) AS last_change_t
FROM combined c
JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
CROSS JOIN meta m
GROUP BY s.signal_name, m.t_start, m.tick_step
ORDER BY s.signal_name;
```

### 8.3 Q3: Reset-Straddling-Safe `first_X` / `first_new_x` Detection

To find the earliest `'X'` at or after `MIN_X_T`:
- Prune `chunk_index` on `has_x = true AND last_x_time >= MIN_X_T` (or `has_new_x = true AND last_new_x_time >= MIN_X_T` to skip unreset static-`'X'` datapaths).
- Convert `MIN_X_T` to the smallest valid epoch-local `min_dt` using **ceiling** division:
  $$\text{min\_dt} = \begin{cases} 0 & \text{if } \text{MIN\_X\_T} \le t_{\text{start}} \\ \left\lceil \dfrac{\text{MIN\_X\_T} - t_{\text{start}}}{\text{tick\_step}} \right\rceil & \text{otherwise} \end{cases}$$
- Include `t0_snapshots` only when `t_start >= MIN_X_T`.
- Match true IEEE 1800 `'X'` via `(xz_u64 & val_u64) <> 0 OR has_x_wide` (excluding `'Z'`, where `xz=1, val=0`).

> **Multi-Module Reset-Straddling Note:** If multiple modules in the earliest surviving `epoch_id` have `last_x_time >= MIN_X_T` and `first_x_time < MIN_X_T` (reset-straddling), a globally exact reader **MUST** consider all surviving `module_id`s in that earliest `epoch_id` before taking `ORDER BY dt ASC LIMIT 1` (since a module with a later pre-reset `first_x_time` could have an earlier post-reset `'X'`).

```sql
LOAD vortex;
WITH hit AS MATERIALIZED (
  SELECT module_id, epoch_id, t_start, tick_step,
         CASE
           WHEN MIN_X_T::UBIGINT <= t_start THEN 0::UINTEGER
           ELSE ((MIN_X_T::UBIGINT - t_start + tick_step - 1) // tick_step)::UINTEGER
         END AS min_dt
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE has_x = true AND last_x_time >= MIN_X_T::UBIGINT
  -- For unreset datapaths, use: WHERE has_new_x = true AND last_new_x_time >= MIN_X_T::UBIGINT
  ORDER BY epoch_id ASC, first_x_time ASC
  LIMIT 1
),
x_rows AS (
  SELECT t0.module_id, t0.signal_id, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64, t0.has_x_wide
  FROM read_vortex('STORE_DIR/t0_snapshots/e=X_EPOCH/0.vortex') t0
  JOIN hit h ON t0.module_id = h.module_id AND h.t_start >= MIN_X_T::UBIGINT
  WHERE (t0.xz_u64 & t0.val_u64) <> 0 OR t0.has_x_wide
  UNION ALL
  SELECT e.module_id, e.signal_id, e.dt, e.val_u64, e.xz_u64, e.has_x_wide
  FROM read_vortex('STORE_DIR/events/e=X_EPOCH/0.vortex') e
  JOIN hit h ON e.module_id = h.module_id AND e.dt >= h.min_dt
  WHERE (e.xz_u64 & e.val_u64) <> 0 OR e.has_x_wide
)
SELECT s.full_path, s.rtl_file, s.rtl_line,
       (h.t_start + x.dt::UBIGINT * h.tick_step) AS t,
       x.val_u64, x.xz_u64
FROM x_rows x
CROSS JOIN hit h
JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
ORDER BY x.dt ASC
LIMIT 1;
```

### 8.4 Q4: Exact Half-Open `[dt, next_dt)` Handshake Stall Intervals

Measures stalls (`valid == 1 AND ready == 0`, both strictly 2-state with `xz == 0`) over half-open intervals `[dt, next_dt)` within an epoch:

1. **Carry-In Completeness:** Unions `t0_snapshots` (`dt = 0`) with `events` for **both** `valid` and `ready` signals so stalls carried across an epoch boundary are counted accurately.
2. **Joint Edge Grid:** Builds `grid = SELECT DISTINCT dt FROM raw` over **both** signals, catching streaming `ready`-drop stalls where `valid` stays continuously asserted while `ready` deasserts.
3. **Half-Open Spans:** Pairs each `dt` with `next_dt = LEAD(dt, 1, epoch_dt_end)` and uses `ASOF JOIN` (`sp.dt >= v.dt`, `sp.dt >= r.dt`) to evaluate the exact constant state across `[dt, next_dt)`. *(Note: If `epoch_size` is not evenly divisible by `tick_step`, compute the final interval duration in absolute ticks `t_end - (t_start + dt * tick_step)` rather than `(epoch_dt_end - dt) * tick_step`.)*

```sql
LOAD vortex;
WITH meta AS MATERIALIZED (
  SELECT t_start, t_end, tick_step,
         ((t_end - t_start) // tick_step)::UINTEGER AS epoch_dt_end
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE epoch_id = EPOCH_ID
  LIMIT 1
),
raw AS MATERIALIZED (
  SELECT s.signal_name, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64
  FROM read_vortex('STORE_DIR/t0_snapshots/e=EPOCH_ID/0.vortex') t0
  JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
  WHERE t0.module_id = TARGET_MOD AND s.signal_name IN ('mem_valid', 'mem_ready')
  UNION ALL
  SELECT s.signal_name, e.dt, e.val_u64, e.xz_u64
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID/0.vortex') e
  JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
  WHERE e.module_id = TARGET_MOD AND s.signal_name IN ('mem_valid', 'mem_ready')
),
grid AS (SELECT DISTINCT dt FROM raw),
spans AS (
  SELECT g.dt, LEAD(g.dt, 1, m.epoch_dt_end) OVER (ORDER BY g.dt) AS next_dt
  FROM grid g CROSS JOIN meta m
),
v AS (SELECT dt, val_u64 AS valid_val, xz_u64 AS valid_xz FROM raw WHERE signal_name = 'mem_valid'),
r AS (SELECT dt, val_u64 AS ready_val, xz_u64 AS ready_xz FROM raw WHERE signal_name = 'mem_ready')
SELECT count(*) AS stall_intervals,
       COALESCE(SUM((sp.next_dt - sp.dt)::UBIGINT * m.tick_step), 0) AS stalled_ticks
FROM spans sp
ASOF JOIN v ON sp.dt >= v.dt
ASOF JOIN r ON sp.dt >= r.dt
CROSS JOIN meta m
WHERE v.valid_xz = 0 AND v.valid_val = 1
  AND r.ready_xz = 0 AND r.ready_val = 0;
```

---

## 9. Conformance Requirements

Every compliant TraceDB v0.1 (`v2.1_ieee1800_hive`) writer and reader **MUST** pass the following mandatory golden conformance vectors:

| Vector ID | Test Category | Normative Assertion |
|---|---|---|
| **TV-01** | IEEE 1800 4-State Narrow Plane | `4'bzx10` encodes to `val_u64 = 0b0110` (`0x6`), `xz_u64 = 0b1100` (`0xC`), `val_bin = NULL`, `xz_bin = NULL`, `has_x_wide = false`; `(xz & val) = 0b0100`, `(xz & ~val) = 0b1000`. |
| **TV-02** | High-Bit Masking & Wide LE Encoding | `all_x(70)` encodes to `val_u64 = 0`, `xz_u64 = 0`, 9-byte `val_bin`/`xz_bin` with bytes `[0..7] = 0xFF`, byte `[8] = 0x3F`, `has_x_wide = true`. `128'hAA00...0055` encodes to `val_bin[0] = 0x55`, `val_bin[15] = 0xAA`, `xz_bin = [0; 16]`, `has_x_wide = false`. |
| **TV-03** | 9-State Canonical Mapping | `'L'`/`'l'` → `00`; `'H'`/`'h'` → `10`; `'Z'`/`'z'` → `01`; `'X'`/`'U'`/`'W'`/`'-'` → `11`. |
| **TV-04** | Delta-Cycle Collapse | Multiple writes to `(signal_id, t)` collapse to the final write; `(signal_id, dt)` is strictly unique and strictly increasing in `events`. |
| **TV-05** | Epoch Boundary Folding | A change at `t == t_start` appears in `t0_snapshots` (`t_snapshot = t_start`) and is **absent** from `events`; every `events` row satisfies `dt >= 1`; silent epochs preserve exact carry-forward state in `t0_snapshots`. |
| **TV-06** | Per-Epoch `tick_step` GCD | Synchronous `5,000 ps` → `tick_step = 5000`; multi-clock `{13000, 15000, 20000}` (`t_start = 10000`) → `tick_step = 1000`; SDF `{15000, 15001, 20000}` → `tick_step = 1`; empty epoch → `tick_step = 1`; `(t - t_start) / tick_step > u32::MAX` returns an error. |
| **TV-07** | Off-Grid `ASOF` Exactness | Querying `TARGET_T` strictly between two events and not divisible by `tick_step` returns the exact prior value via floor division `(TARGET_T - t_start) // tick_step`. |
| **TV-08** | Reset-Straddling & `has_new_x` | Within one epoch `[0, 10000)`: signal A holds unreset `'X'` from `t = 0` (`has_x = true, has_new_x = false`); signal B clears `'X'` at `t = 100` then faults `0 → X` at `t = 8500`. With `MIN_X_T = 200`, `has_new_x` isolates signal B at `t = 8500` and excludes `'Z'`-only transitions (`xz=1, val=0`). |
| **TV-09** | Handshake Stall Spans | Carry-in stall at `t_start` (`valid=1, ready=0`) and mid-epoch `ready`-drop stall (`valid` unchanged at `1`, `ready: 1 → 0`) are summed exactly over `[dt, next_dt)`; intervals where `valid_xz != 0` or `ready_xz != 0` are excluded. |
| **TV-10** | Differential Oracle Parity | Across random narrow, wide (`>64b`), 4-state, and off-grid timestamps, `ASOF`, `first_X`, and stall queries **MUST** achieve `0` mismatches against an independent reference waveform reader (e.g., `wellen` FST/VCD). |
