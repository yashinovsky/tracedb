#!/usr/bin/env python3
"""AI Accelerator benchmark harness: PULP RedMulE (46,738 signals, 2,103 modules, 64 FP16 FMA PEs, 288b TCDM).
Compares Raw VCD, Raw FST (wellen), Vortex Compact/Default + DuckDB 2.0, and Parquet (Zstd+DELTA) + DuckDB 2.0."""
import json
import os
import statistics
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target/release/tracedb-stage1"
AST = ROOT / "out/redmule_build/redmule_ast.json"
DUCK_HOME = os.environ.get("DUCKDB_HOME") or (
    str(ROOT) if (ROOT / ".duckdb").exists() else os.path.expanduser("~")
)
TICKS_PER_CYCLE = 10  # Verilator tb advances main_time += 5 per half-cycle -> 10 per cycle

# Q1/Q2: PE(3,4) FP16 FMA datapath (~60 signals out of 46,738 = 0.13% selectivity!)
TARGET_SIG_FULL = (
    "redmule_bench_tb.i_redmule_wrap.i_redmule_top.i_redmule_engine."
    "gen_redmule_rows[3].i_row.gen_computing_element[4].i_computing_element."
    "op1_fma_i.addend_after_shift"
)
# Q4: 288-bit TCDM streamer handshake (req=1 && r_valid=0)
Q4_VALID_FULL = "redmule_bench_tb.i_redmule_wrap.i_redmule_top.i_streamer.ldst_tcdm.req"
Q4_READY_FULL = "redmule_bench_tb.i_redmule_wrap.i_redmule_top.i_streamer.ldst_tcdm.r_valid"


def dir_bytes(p: Path) -> int:
    if p.is_file():
        return p.stat().st_size
    return sum(f.stat().st_size for f in p.rglob("*") if f.is_file())


def run_cmd(args: list[str]) -> tuple[str, float]:
    t0 = time.perf_counter()
    p = subprocess.run(args, capture_output=True, text=True, check=True)
    return p.stdout, (time.perf_counter() - t0) * 1000.0


def lookup_full_path(store_dir: Path, ext: str, full_path: str) -> tuple[int, int]:
    env = os.environ.copy()
    env["HOME"] = DUCK_HOME
    env["RUST_LOG"] = "error"
    read_fn = "read_vortex" if ext == "vortex" else "read_parquet"
    load_stmt = "LOAD vortex;" if ext == "vortex" else ""
    sql = f"""{load_stmt}
    SELECT module_id, signal_id FROM {read_fn}('{store_dir}/signals.{ext}')
    WHERE full_path = '{full_path}' LIMIT 1;"""
    out = subprocess.run(["duckdb", "-json", "-c", sql], capture_output=True, text=True, env=env, check=True).stdout
    rows = json.loads(out[out.find("[{"):])
    return int(rows[0]["module_id"]), int(rows[0]["signal_id"])


def time_duckdb_queries(store_dir: Path, ext: str, target_mod: int, target_sig: int,
                        q4_mod: int, q4_v_sig: int, q4_r_sig: int,
                        target_t: int, epoch_id: int, min_x_t: int, q4_epoch: int) -> dict:
    read_fn = "read_vortex" if ext == "vortex" else "read_parquet"
    load_stmt = "LOAD vortex;" if ext == "vortex" else ""
    sig_f = store_dir / f"signals.{ext}"
    idx_f = store_dir / f"chunk_index.{ext}"
    t0_f = store_dir / f"t0_snapshots/e={epoch_id}/0.{ext}"
    ev_f = store_dir / f"events/e={epoch_id}/0.{ext}"
    t0_q4 = store_dir / f"t0_snapshots/e={q4_epoch}/0.{ext}"
    ev_q4 = store_dir / f"events/e={q4_epoch}/0.{ext}"

    queries = {
        "q1_asof_single": f"""
            WITH meta AS MATERIALIZED (
              SELECT t_start, tick_step,
                     (({target_t}::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
              FROM {read_fn}('{idx_f}') WHERE epoch_id={epoch_id} LIMIT 1
            ),
            c AS (
              SELECT 0::UINTEGER AS dt, val_u64, xz_u64 FROM {read_fn}('{t0_f}')
              WHERE module_id={target_mod} AND signal_id={target_sig}
              UNION ALL
              SELECT e.dt, e.val_u64, e.xz_u64 FROM {read_fn}('{ev_f}') e, meta m
              WHERE e.module_id={target_mod} AND e.signal_id={target_sig}
                AND e.dt <= m.target_dt
            )
            SELECT (m.t_start + c.dt::UBIGINT * m.tick_step) AS t, c.val_u64, c.xz_u64
            FROM c, meta m ORDER BY c.dt DESC LIMIT 1;
        """,
        "q2_asof_pe_fma_module": f"""
            WITH meta AS MATERIALIZED (
              SELECT t_start, tick_step,
                     (({target_t}::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
              FROM {read_fn}('{idx_f}') WHERE epoch_id={epoch_id} LIMIT 1
            ),
            c AS (
              SELECT signal_id, 0::UINTEGER AS dt, val_u64, xz_u64 FROM {read_fn}('{t0_f}')
              WHERE module_id={target_mod}
              UNION ALL
              SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64 FROM {read_fn}('{ev_f}') e, meta m
              WHERE e.module_id={target_mod}
                AND e.dt <= m.target_dt
            )
            SELECT s.signal_name, arg_max(c.val_u64, c.dt) AS v, arg_max(c.xz_u64, c.dt) AS xz
            FROM c JOIN {read_fn}('{sig_f}') s USING (signal_id)
            GROUP BY s.signal_name;
        """,
        "q3_first_x": f"""
            SELECT module_id, epoch_id, first_x_time, last_x_time
            FROM {read_fn}('{idx_f}')
            WHERE has_x = true AND last_x_time >= {min_x_t}::UBIGINT
            ORDER BY epoch_id ASC, first_x_time ASC LIMIT 1;
        """,
        "q4_tcdm_pending_asof_join": f"""
            WITH meta AS MATERIALIZED (
              SELECT t_start, t_end, tick_step,
                     ((t_end - t_start) // tick_step)::UINTEGER AS epoch_dt_end
              FROM {read_fn}('{idx_f}') WHERE epoch_id={q4_epoch} LIMIT 1
            ),
            raw AS MATERIALIZED (
              SELECT t0.signal_id, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64
              FROM {read_fn}('{t0_q4}') t0
              WHERE t0.module_id = {q4_mod}
                AND t0.signal_id IN ({q4_v_sig}, {q4_r_sig})
              UNION ALL
              SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64
              FROM {read_fn}('{ev_q4}') e
              WHERE e.module_id = {q4_mod}
                AND e.signal_id IN ({q4_v_sig}, {q4_r_sig})
            ),
            grid AS (SELECT DISTINCT dt FROM raw),
            spans AS (
              SELECT g.dt, LEAD(g.dt, 1, m.epoch_dt_end) OVER (ORDER BY g.dt) AS next_dt
              FROM grid g CROSS JOIN meta m
            ),
            v AS (SELECT dt, val_u64 AS v, xz_u64 AS xz FROM raw WHERE signal_id = {q4_v_sig}),
            r AS (SELECT dt, val_u64 AS r, xz_u64 AS xz FROM raw WHERE signal_id = {q4_r_sig})
            SELECT count(*) AS stall_intervals,
                   COALESCE(SUM((sp.next_dt - sp.dt)::UBIGINT * m.tick_step), 0) AS stalled_ticks
            FROM spans sp
            ASOF JOIN v ON sp.dt >= v.dt
            ASOF JOIN r ON sp.dt >= r.dt
            CROSS JOIN meta m
            WHERE v.xz = 0 AND v.v = 1 AND r.xz = 0 AND r.r = 0;
        """,
    }

    env = os.environ.copy()
    env["HOME"] = DUCK_HOME
    env["RUST_LOG"] = "error"

    script_lines = [load_stmt, ".timer on", ".output /dev/null"]
    order = []
    for qname, sql in queries.items():
        for run_i in range(6):
            order.append((qname, run_i))
            script_lines.append(sql.strip())

    proc = subprocess.run(
        ["duckdb"],
        input="\n".join(script_lines) + "\n",
        capture_output=True,
        text=True,
        env=env,
        check=True,
    )
    times_ms = []
    for line in proc.stdout.splitlines() + proc.stderr.splitlines():
        if "Run Time (s): real " in line:
            times_ms.append(float(line.split("real ")[1].split()[0]) * 1000.0)

    assert len(times_ms) == len(order), f"Expected {len(order)} timings, got {len(times_ms)}"
    grouped: dict[str, list[float]] = {k: [] for k in queries}
    for (qname, _), ms in zip(order, times_ms):
        grouped[qname].append(ms)

    results = {}
    for qname, vals in grouped.items():
        cold = vals[0]
        warm = vals[1:]
        results[qname] = {
            "cold_ms": round(cold, 2),
            "warm_median_ms": round(statistics.median(warm), 2),
            "warm_p95_ms": round(max(warm), 2),
        }
    return results


def main():
    workloads = [
        ("RedMulE_10k", ROOT / "traces/redmule_10k.fst", ROOT / "traces/redmule_10k.vcd", 10_000),
        ("RedMulE_50k", ROOT / "traces/redmule_50k.fst", None,                             50_000),
    ]

    report = {
        "target": "PULP RedMulE (8x8 = 64 FP16 FMA PEs, 288b TCDM, 32x32x32 GEMM)",
        "schema_version": "v2.1_ieee1800_hive",
        "workloads": {},
    }

    for name, fst_path, vcd_path, cycles in workloads:
        print(f"\n=== Benchmarking {name} ({cycles:,} cycles, PULP RedMulE) ===", flush=True)
        fst_bytes = fst_path.stat().st_size
        vcd_bytes = vcd_path.stat().st_size if (vcd_path and vcd_path.exists()) else None
        target_t = int(cycles * 0.4182) * TICKS_PER_CYCLE
        min_x_t = 100 * TICKS_PER_CYCLE

        entry = {
            "cycles": cycles,
            "fst_bytes": fst_bytes,
            "vcd_bytes": vcd_bytes,
            "variants": {},
        }

        configs = [
            ("vortex_compact_e2k",         "vortex",  "compact", 2_000, []),
            ("vortex_compact_e5k",         "vortex",  "compact", 5_000, []),
            ("parquet_rg64k_e2k",          "parquet", "compact", 2_000, ["--parquet-row-group-rows", "65536"]),
            ("parquet_rg8k_pageidx_e2k",   "parquet", "compact", 2_000, ["--parquet-row-group-rows", "8192", "--parquet-page-index"]),
            ("parquet_rg64k_e5k",          "parquet", "compact", 5_000, ["--parquet-row-group-rows", "65536"]),
            ("parquet_rg8k_pageidx_e5k",   "parquet", "compact", 5_000, ["--parquet-row-group-rows", "8192", "--parquet-page-index"]),
        ]
        if cycles == 10_000:
            configs.insert(2, ("vortex_default_e2k", "vortex", "default", 2_000, []))

        for label, fmt, comp, ep_cyc, extra_args in configs:
            ep_ticks = ep_cyc * TICKS_PER_CYCLE
            out_dir = ROOT / f"out/{name}_{label}"
            print(f"  -> ingest {label} ...", flush=True)
            cmd = [
                str(BIN), "ingest",
                "--waveform", str(fst_path),
                "--slang-json", str(AST),
                "--epoch-size", str(ep_ticks),
                "--out-dir", str(out_dir),
                "--format", fmt,
                "--compression", comp,
                *extra_args,
            ]
            out_s, _ = run_cmd(cmd)
            man = json.loads(out_s)
            total_bytes = dir_bytes(out_dir)
            t0_bytes = dir_bytes(out_dir / "t0_snapshots")
            t_mod, t_sig = lookup_full_path(out_dir, fmt, TARGET_SIG_FULL)
            q4_mod, q4_v_sig = lookup_full_path(out_dir, fmt, Q4_VALID_FULL)
            _, q4_r_sig = lookup_full_path(out_dir, fmt, Q4_READY_FULL)
            ep_id = target_t // ep_ticks
            qs = time_duckdb_queries(
                out_dir, fmt, t_mod, t_sig, q4_mod, q4_v_sig, q4_r_sig,
                target_t, ep_id, min_x_t, ep_id,
            )
            entry["variants"][label] = {
                "format": fmt,
                "compression": comp,
                "epoch_cycles": ep_cyc,
                "num_epochs": man["num_epochs"],
                "total_signals": man["total_waveform_signals"],
                "match_ratio": round(man["match_ratio"], 4),
                "total_events": man["total_events"],
                "bytes": total_bytes,
                "t0_overhead_pct": round(100.0 * t0_bytes / total_bytes, 2),
                "ratio_vs_fst": round(total_bytes / fst_bytes, 2),
                "ratio_vs_vcd": round(total_bytes / vcd_bytes, 4) if vcd_bytes else None,
                "ingest_ms": man["ingest_wall_ms"],
                "queries": qs,
            }

        # Wellen FST baseline (Q4 over 2k-cycle window matching e2k)
        q4_start = (target_t // (2_000 * TICKS_PER_CYCLE)) * (2_000 * TICKS_PER_CYCLE)
        q4_end = q4_start + (2_000 * TICKS_PER_CYCLE)
        print(f"  -> bench-wellen FST ...", flush=True)
        wfst_out, _ = run_cmd([
            str(BIN), "bench-wellen",
            "--waveform", str(fst_path),
            "--slang-json", str(AST),
            "--target-t", str(target_t),
            "--min-x-t", str(min_x_t),
            "--q4-t-start", str(q4_start),
            "--q4-t-end", str(q4_end),
            "--target-signal", TARGET_SIG_FULL,
            "--q4-valid", Q4_VALID_FULL,
            "--q4-ready", Q4_READY_FULL,
        ])
        entry["wellen_fst"] = json.loads(wfst_out)

        if vcd_path and vcd_path.exists():
            print(f"  -> bench-wellen VCD ...", flush=True)
            wvcd_out, _ = run_cmd([
                str(BIN), "bench-wellen",
                "--waveform", str(vcd_path),
                "--slang-json", str(AST),
                "--target-t", str(target_t),
                "--min-x-t", str(min_x_t),
                "--q4-t-start", str(q4_start),
                "--q4-t-end", str(q4_end),
                "--target-signal", TARGET_SIG_FULL,
                "--q4-valid", Q4_VALID_FULL,
                "--q4-ready", Q4_READY_FULL,
            ])
            entry["wellen_vcd"] = json.loads(wvcd_out)
        else:
            entry["wellen_vcd"] = None

        report["workloads"][name] = entry

    out_json = ROOT / "out/redmule_benchmark_results.json"
    out_json.write_text(json.dumps(report, indent=2))
    print(f"\nWrote {out_json}")


if __name__ == "__main__":
    main()
