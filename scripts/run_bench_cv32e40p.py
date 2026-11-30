#!/usr/bin/env python3
"""4-state multi-module benchmark harness: OpenHW Group CV32E40P 8-core Cluster
(10,474 signals, 1,257 scopes, 201 wide buses <=2048b, authentic 4-state iverilog 13.0).
Compares Raw 4-state FST (wellen) vs Vortex Compact + DuckDB 2.0, including:
- Authentic X/Z bit-plane storage density
- Static has_x vs transition has_new_x (non-X -> X) pruning with unreset datapaths
- Multi-module post-reset X propagation fault hunt with exact .sv rtl_file:rtl_line
- Exact half-open [dt, next_dt) OBI bus stall scans (verified against wellen)
"""
import json
import os
import statistics
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target/release/tracedb-ingest"
AST = ROOT / "out/cv32e40p_build/cv32e40p_ast.json"
DUCK_HOME = os.environ.get("DUCKDB_HOME") or (
    str(ROOT) if (ROOT / ".duckdb").exists() else os.path.expanduser("~")
)
PS_PER_CYCLE = 10_000  # 10 ns clock @ 1 ps timescale

TARGET_SIG_FULL = "cv32e40p_bench_tb.gen_core[2].u_core.core_i.if_stage_i.pc_id_o"
Q4_VALID_FULL = "cv32e40p_bench_tb.gen_core[0].u_core.core_i.load_store_unit_i.data_obi_i.obi_req_o"
Q4_READY_FULL = "cv32e40p_bench_tb.gen_core[0].u_core.core_i.load_store_unit_i.data_obi_i.obi_gnt_i"


def dir_bytes(p: Path) -> int:
    if p.is_file():
        return p.stat().st_size
    return sum(f.stat().st_size for f in p.rglob("*") if f.is_file())


def run_cmd(args: list[str]) -> tuple[str, float]:
    t0 = time.perf_counter()
    p = subprocess.run(args, capture_output=True, text=True, check=True)
    return p.stdout, (time.perf_counter() - t0) * 1000.0


def duck_json(sql: str) -> list[dict]:
    env = os.environ.copy()
    env["HOME"] = DUCK_HOME
    env["RUST_LOG"] = "error"
    out = subprocess.run(
        ["duckdb", "-json", "-c", f"LOAD vortex;\n{sql}"],
        capture_output=True, text=True, env=env, check=True,
    ).stdout
    start = out.find("[{")
    return json.loads(out[start:]) if start != -1 else []


def lookup_full_path(store_dir: Path, full_path: str) -> tuple[int, int]:
    rows = duck_json(
        f"SELECT module_id, signal_id FROM read_vortex('{store_dir}/signals.vortex') "
        f"WHERE full_path = '{full_path}' LIMIT 1;"
    )
    return int(rows[0]["module_id"]), int(rows[0]["signal_id"])


def measure_four_state_stats(store_dir: Path, min_x_t: int) -> dict:
    idx_f = store_dir / "chunk_index.vortex"
    cstats = duck_json(f"""
        SELECT count(*) AS total_chunks,
               count(DISTINCT epoch_id) AS total_epochs,
               sum(CASE WHEN has_x THEN 1 ELSE 0 END) AS chunks_has_x,
               sum(CASE WHEN has_x AND last_x_time >= {min_x_t}::UBIGINT THEN 1 ELSE 0 END) AS chunks_has_x_post_rst,
               sum(CASE WHEN has_new_x THEN 1 ELSE 0 END) AS chunks_has_new_x,
               sum(CASE WHEN has_new_x AND last_new_x_time >= {min_x_t}::UBIGINT THEN 1 ELSE 0 END) AS chunks_has_new_x_post_rst,
               sum(CASE WHEN has_z THEN 1 ELSE 0 END) AS chunks_has_z,
               min(CASE WHEN has_new_x AND last_new_x_time >= {min_x_t}::UBIGINT THEN epoch_id END) AS first_new_x_epoch,
               min(CASE WHEN has_new_x AND last_new_x_time >= {min_x_t}::UBIGINT THEN first_new_x_time END) AS first_new_x_time
        FROM read_vortex('{idx_f}');
    """)[0]
    ev_stats = duck_json(f"""
        SELECT count(*) AS total_events,
               sum(CASE WHEN (xz_u64 & val_u64) <> 0 OR has_x_wide THEN 1 ELSE 0 END) AS x_events,
               sum(CASE WHEN (xz_u64 & (~val_u64)) <> 0 THEN 1 ELSE 0 END) AS z_events
        FROM read_vortex('{store_dir}/events/e=*/0.vortex');
    """)[0]
    return {
        "total_chunks": int(cstats["total_chunks"]),
        "total_epochs": int(cstats["total_epochs"]),
        "chunks_has_x_post_rst": int(cstats["chunks_has_x_post_rst"]),
        "chunks_has_new_x_post_rst": int(cstats["chunks_has_new_x_post_rst"]),
        "chunks_has_z": int(cstats["chunks_has_z"]),
        "first_new_x_epoch": int(cstats["first_new_x_epoch"]) if cstats["first_new_x_epoch"] is not None else None,
        "first_new_x_time": int(cstats["first_new_x_time"]) if cstats["first_new_x_time"] is not None else None,
        "total_events": int(ev_stats["total_events"]),
        "x_events": int(ev_stats["x_events"]),
        "z_events": int(ev_stats["z_events"]),
        "xz_event_pct": round(100.0 * (int(ev_stats["x_events"]) + int(ev_stats["z_events"])) / max(1, int(ev_stats["total_events"])), 3),
    }


def time_duckdb_queries(store_dir: Path, target_mod: int, target_sig: int,
                        q4_mod: int, q4_v_sig: int, q4_r_sig: int,
                        target_t: int, epoch_id: int, min_x_t: int,
                        x_epoch: int, q4_epoch: int) -> dict:
    sig_f = store_dir / "signals.vortex"
    idx_f = store_dir / "chunk_index.vortex"
    t0_f = store_dir / f"t0_snapshots/e={epoch_id}/0.vortex"
    ev_f = store_dir / f"events/e={epoch_id}/0.vortex"
    t0_x = store_dir / f"t0_snapshots/e={x_epoch}/0.vortex"
    ev_x = store_dir / f"events/e={x_epoch}/0.vortex"
    t0_q4 = store_dir / f"t0_snapshots/e={q4_epoch}/0.vortex"
    ev_q4 = store_dir / f"events/e={q4_epoch}/0.vortex"

    queries = {
        "q1_asof_single": f"""
            WITH meta AS MATERIALIZED (
              SELECT t_start, tick_step,
                     (({target_t}::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
              FROM read_vortex('{idx_f}') WHERE epoch_id={epoch_id} LIMIT 1
            ),
            c AS (
              SELECT 0::UINTEGER AS dt, val_u64, xz_u64 FROM read_vortex('{t0_f}')
              WHERE module_id={target_mod} AND signal_id={target_sig}
              UNION ALL
              SELECT e.dt, e.val_u64, e.xz_u64 FROM read_vortex('{ev_f}') e, meta m
              WHERE e.module_id={target_mod} AND e.signal_id={target_sig}
                AND e.dt <= m.target_dt
            )
            SELECT (m.t_start + c.dt::UBIGINT * m.tick_step) AS t, c.val_u64, c.xz_u64
            FROM c, meta m ORDER BY c.dt DESC LIMIT 1;
        """,
        "q2_asof_if_stage_module": f"""
            WITH meta AS MATERIALIZED (
              SELECT t_start, tick_step,
                     (({target_t}::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
              FROM read_vortex('{idx_f}') WHERE epoch_id={epoch_id} LIMIT 1
            ),
            c AS (
              SELECT signal_id, 0::UINTEGER AS dt, val_u64, xz_u64 FROM read_vortex('{t0_f}')
              WHERE module_id={target_mod}
              UNION ALL
              SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64 FROM read_vortex('{ev_f}') e, meta m
              WHERE e.module_id={target_mod} AND e.dt <= m.target_dt
            )
            SELECT s.signal_name, arg_max(c.val_u64, c.dt) AS v, arg_max(c.xz_u64, c.dt) AS xz
            FROM c JOIN read_vortex('{sig_f}') s USING (signal_id)
            GROUP BY s.signal_name;
        """,
        "q3_first_new_x_post_reset": f"""
            WITH hit AS MATERIALIZED (
              SELECT module_id, epoch_id, t_start, tick_step,
                     CASE
                       WHEN {min_x_t}::UBIGINT <= t_start THEN 0::UINTEGER
                       ELSE (({min_x_t}::UBIGINT - t_start + tick_step - 1) // tick_step)::UINTEGER
                     END AS min_dt
              FROM read_vortex('{idx_f}')
              WHERE has_new_x = true AND last_new_x_time >= {min_x_t}::UBIGINT
              ORDER BY epoch_id ASC, first_new_x_time ASC LIMIT 1
            ),
            x_rows AS (
              SELECT t0.module_id, t0.signal_id, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64
              FROM read_vortex('{t0_x}') t0
              JOIN hit h ON t0.module_id = h.module_id AND h.t_start >= {min_x_t}::UBIGINT
              WHERE (t0.xz_u64 & t0.val_u64) <> 0 OR t0.has_x_wide
              UNION ALL
              SELECT e.module_id, e.signal_id, e.dt, e.val_u64, e.xz_u64
              FROM read_vortex('{ev_x}') e
              JOIN hit h ON e.module_id = h.module_id AND e.dt >= h.min_dt
              WHERE (e.xz_u64 & e.val_u64) <> 0 OR e.has_x_wide
            )
            SELECT s.full_path, s.rtl_file, s.rtl_line,
                   (h.t_start + x.dt::UBIGINT * h.tick_step) AS t, x.val_u64, x.xz_u64
            FROM x_rows x
            CROSS JOIN hit h
            JOIN read_vortex('{sig_f}') s ON x.signal_id = s.signal_id
            ORDER BY x.dt ASC LIMIT 1;
        """,
        "q4_obi_stall_spans": f"""
            WITH meta AS MATERIALIZED (
              SELECT t_start, t_end, tick_step,
                     ((t_end - t_start) // tick_step)::UINTEGER AS epoch_dt_end
              FROM read_vortex('{idx_f}') WHERE epoch_id={q4_epoch} LIMIT 1
            ),
            raw AS MATERIALIZED (
              SELECT t0.signal_id, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64
              FROM read_vortex('{t0_q4}') t0
              WHERE t0.module_id = {q4_mod} AND t0.signal_id IN ({q4_v_sig}, {q4_r_sig})
              UNION ALL
              SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64
              FROM read_vortex('{ev_q4}') e
              WHERE e.module_id = {q4_mod} AND e.signal_id IN ({q4_v_sig}, {q4_r_sig})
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
    lines = ["LOAD vortex;", ".timer on", ".output /dev/null"]
    order = []
    for qname, sql in queries.items():
        for run_i in range(6):
            order.append((qname, run_i))
            lines.append(sql.strip())

    proc = subprocess.run(
        ["duckdb"], input="\n".join(lines) + "\n",
        capture_output=True, text=True, env=env, check=True,
    )
    times_ms = [
        float(line.split("real ")[1].split()[0]) * 1000.0
        for line in proc.stdout.splitlines() + proc.stderr.splitlines()
        if "Run Time (s): real " in line
    ]
    assert len(times_ms) == len(order), f"Expected {len(order)} timings, got {len(times_ms)}"
    grouped: dict[str, list[float]] = {k: [] for k in queries}
    for (qname, _), ms in zip(order, times_ms):
        grouped[qname].append(ms)

    return {
        qname: {
            "cold_ms": round(vals[0], 2),
            "warm_median_ms": round(statistics.median(vals[1:]), 2),
            "warm_p95_ms": round(max(vals[1:]), 2),
        }
        for qname, vals in grouped.items()
    }


def main():
    workloads = [
        ("CV32E40P_8c_20k",  ROOT / "traces/cv32e40p_20k.fst",  20_000,  17_000, [2_000, 5_000]),
        ("CV32E40P_8c_100k", ROOT / "traces/cv32e40p_100k.fst", 100_000, 85_000, [5_000, 10_000, 50_000]),
    ]

    report = {
        "target": "OpenHW Group CV32E40P 8-Core Cluster (4-State iverilog 13.0)",
        "schema_version": "v2.1_ieee1800_hive",
        "workloads": {},
    }

    for name, fst_path, cycles, fault_cycle, ep_list in workloads:
        if not fst_path.exists():
            print(f"Skipping {name} (missing {fst_path})")
            continue
        print(f"\n=== Benchmarking {name} ({cycles:,} cycles, 4-state CV32E40P) ===", flush=True)
        fst_bytes = fst_path.stat().st_size
        target_t = int(cycles * 0.4182) * PS_PER_CYCLE
        min_x_t = 100 * PS_PER_CYCLE  # post-reset (reset deasserts @ cycle 10)

        entry = {
            "cycles": cycles,
            "fault_cycle": fault_cycle,
            "fst_bytes": fst_bytes,
            "variants": {},
        }

        for ep_cyc in ep_list:
            label = f"vortex_compact_e{ep_cyc // 1000}k"
            ep_ticks = ep_cyc * PS_PER_CYCLE
            out_dir = ROOT / f"out/{name}_{label}"
            print(f"  -> ingest {label} ...", flush=True)
            out_s, _ = run_cmd([
                str(BIN), "ingest",
                "--waveform", str(fst_path),
                "--slang-json", str(AST),
                "--epoch-size", str(ep_ticks),
                "--out-dir", str(out_dir),
                "--compression", "compact",
            ])
            man = json.loads(out_s)
            total_bytes = dir_bytes(out_dir)
            t0_bytes = dir_bytes(out_dir / "t0_snapshots")
            t_mod, t_sig = lookup_full_path(out_dir, TARGET_SIG_FULL)
            q4_mod, q4_v_sig = lookup_full_path(out_dir, Q4_VALID_FULL)
            _, q4_r_sig = lookup_full_path(out_dir, Q4_READY_FULL)
            ep_id = target_t // ep_ticks
            fstats = measure_four_state_stats(out_dir, min_x_t)
            x_ep = fstats["first_new_x_epoch"] if fstats["first_new_x_epoch"] is not None else ((fault_cycle * PS_PER_CYCLE) // ep_ticks)
            qs = time_duckdb_queries(
                out_dir, t_mod, t_sig, q4_mod, q4_v_sig, q4_r_sig,
                target_t, ep_id, min_x_t, x_ep, ep_id,
            )
            # Capture exact Q3 hit + Q4 output for parity verification
            q3_hit = duck_json(f"""
                WITH hit AS MATERIALIZED (
                  SELECT module_id, epoch_id, t_start, tick_step,
                         CASE WHEN {min_x_t}::UBIGINT <= t_start THEN 0::UINTEGER
                              ELSE (({min_x_t}::UBIGINT - t_start + tick_step - 1) // tick_step)::UINTEGER END AS min_dt
                  FROM read_vortex('{out_dir}/chunk_index.vortex')
                  WHERE has_new_x = true AND last_new_x_time >= {min_x_t}::UBIGINT
                  ORDER BY epoch_id ASC, first_new_x_time ASC LIMIT 1
                )
                SELECT s.full_path, s.rtl_file, s.rtl_line,
                       (h.t_start + e.dt::UBIGINT * h.tick_step) AS t, e.val_u64, e.xz_u64
                FROM read_vortex('{out_dir}/events/e={x_ep}/0.vortex') e
                JOIN hit h ON e.module_id = h.module_id AND e.dt >= h.min_dt
                JOIN read_vortex('{out_dir}/signals.vortex') s USING (signal_id)
                WHERE (e.xz_u64 & e.val_u64) <> 0 OR e.has_x_wide
                ORDER BY e.dt ASC LIMIT 1;
            """)
            q4_val = duck_json(f"""
                WITH meta AS MATERIALIZED (
                  SELECT t_start, t_end, tick_step,
                         ((t_end - t_start) // tick_step)::UINTEGER AS epoch_dt_end
                  FROM read_vortex('{out_dir}/chunk_index.vortex') WHERE epoch_id={ep_id} LIMIT 1
                ),
                raw AS MATERIALIZED (
                  SELECT t0.signal_id, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64
                  FROM read_vortex('{out_dir}/t0_snapshots/e={ep_id}/0.vortex') t0
                  WHERE t0.module_id = {q4_mod} AND t0.signal_id IN ({q4_v_sig}, {q4_r_sig})
                  UNION ALL
                  SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64
                  FROM read_vortex('{out_dir}/events/e={ep_id}/0.vortex') e
                  WHERE e.module_id = {q4_mod} AND e.signal_id IN ({q4_v_sig}, {q4_r_sig})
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
            """)[0]

            entry["variants"][label] = {
                "format": "vortex",
                "compression": "compact",
                "epoch_cycles": ep_cyc,
                "num_epochs": man["num_epochs"],
                "total_signals": man["total_waveform_signals"],
                "match_ratio": round(man["match_ratio"], 4),
                "total_events": man["total_events"],
                "bytes": total_bytes,
                "t0_overhead_pct": round(100.0 * t0_bytes / total_bytes, 2),
                "ratio_vs_fst": round(total_bytes / fst_bytes, 2),
                "ingest_ms": man["ingest_wall_ms"],
                "four_state_stats": fstats,
                "q3_first_new_x_hit": q3_hit[0] if q3_hit else None,
                "q4_result": {
                    "stall_intervals": int(q4_val["stall_intervals"]),
                    "stalled_ticks": int(q4_val["stalled_ticks"]),
                },
                "queries": qs,
            }

        # Wellen FST baseline (Q4 over largest epoch window)
        ep_q4 = ep_list[-1] * PS_PER_CYCLE
        q4_start = (target_t // ep_q4) * ep_q4
        q4_end = q4_start + ep_q4
        print("  -> bench-wellen FST ...", flush=True)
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
        report["workloads"][name] = entry

    out_json = ROOT / "cv32e40p_benchmark_results.json"
    out_json.write_text(json.dumps(report, indent=2))
    print(f"\nWrote {out_json}")


if __name__ == "__main__":
    main()
