#!/usr/bin/env python3
"""Stage 1 4-baseline benchmark harness (Vortex vs Parquet vs SQLite vs FST/VCD) on PicoRV32."""
import json
import os
import sqlite3
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path("/Users/benny/experiments/eda/tracedb-stage1")
BIN = ROOT / "target/release/tracedb-stage1"
AST = ROOT / "fixtures/picorv32_ast.json"
DUCK_HOME = str(ROOT)
PS_PER_CYCLE = 10_000  # 10ns clock @ 1ps timescale


def dir_bytes(p: Path) -> int:
    if p.is_file():
        return p.stat().st_size
    return sum(f.stat().st_size for f in p.rglob("*") if f.is_file())


def run_cmd(args: list[str]) -> tuple[str, float]:
    t0 = time.perf_counter()
    p = subprocess.run(args, capture_output=True, text=True, check=True)
    return p.stdout, (time.perf_counter() - t0) * 1000.0


def time_duckdb_queries(store_dir: Path, ext: str, target_mod: int, target_sig: int,
                        target_t: int, epoch_id: int, min_x_t: int, x_epoch: int,
                        q4_epoch: int) -> dict:
    """Measure persistent-session warm median/p95 latencies (5 runs) + cold first-run latency in DuckDB 2.0."""
    read_fn = "read_vortex" if ext == "vortex" else "read_parquet"
    load_stmt = "LOAD vortex;" if ext == "vortex" else ""
    sig_f = store_dir / f"signals.{ext}"
    idx_f = store_dir / f"chunk_index.{ext}"
    t0_f = store_dir / f"t0_snapshots/e={epoch_id}.{ext}"
    ev_f = store_dir / f"events/e={epoch_id}.{ext}"
    ev_x = store_dir / f"events/e={x_epoch}.{ext}"
    ev_q4 = store_dir / f"events/e={q4_epoch}.{ext}"

    queries = {
        "q1_asof_single": f"""
            WITH c AS (
              SELECT t_snapshot AS t, val_u64, xz_u64 FROM {read_fn}('{t0_f}')
              WHERE module_id={target_mod} AND signal_id={target_sig}
              UNION ALL
              SELECT t, val_u64, xz_u64 FROM {read_fn}('{ev_f}')
              WHERE module_id={target_mod} AND signal_id={target_sig} AND t<={target_t}
            )
            SELECT t, val_u64, xz_u64 FROM c ORDER BY t DESC LIMIT 1;
        """,
        "q2_asof_module": f"""
            WITH c AS (
              SELECT signal_id, t_snapshot AS t, val_u64, xz_u64 FROM {read_fn}('{t0_f}')
              WHERE module_id={target_mod}
              UNION ALL
              SELECT signal_id, t, val_u64, xz_u64 FROM {read_fn}('{ev_f}')
              WHERE module_id={target_mod} AND t<={target_t}
            )
            SELECT s.signal_name, arg_max(c.val_u64, c.t) AS v, arg_max(c.xz_u64, c.t) AS xz
            FROM c JOIN {read_fn}('{sig_f}') s USING (signal_id)
            GROUP BY s.signal_name;
        """,
        "q3_first_x": f"""
            WITH hit AS (
              SELECT module_id, epoch_id, first_x_time
              FROM {read_fn}('{idx_f}')
              WHERE has_x = true AND first_x_time >= {min_x_t}
              ORDER BY first_x_time ASC LIMIT 1
            )
            SELECT s.full_path, s.rtl_file, s.rtl_line, e.t, e.val_u64, e.xz_u64
            FROM {read_fn}('{ev_x}') e
            JOIN hit h ON e.module_id = h.module_id AND e.t = h.first_x_time
            JOIN {read_fn}('{sig_f}') s ON e.signal_id = s.signal_id
            WHERE (e.xz_u64 & (~e.val_u64)) <> 0;
        """,
        "q4_stall_asof_join": f"""
            WITH ev AS (
              SELECT s.signal_name, e.t, e.val_u64
              FROM {read_fn}('{ev_q4}') e
              JOIN {read_fn}('{sig_f}') s USING (signal_id)
              WHERE e.module_id = {target_mod} AND s.signal_name IN ('mem_valid', 'mem_ready')
            ),
            v AS (SELECT t, val_u64 AS v FROM ev WHERE signal_name = 'mem_valid'),
            r AS (SELECT t, val_u64 AS r FROM ev WHERE signal_name = 'mem_ready')
            SELECT count(*) AS stalls FROM v ASOF JOIN r ON v.t >= r.t
            WHERE v.v = 1 AND COALESCE(r.r, 0) = 0;
        """,
    }

    env = os.environ.copy()
    env["HOME"] = DUCK_HOME
    env["RUST_LOG"] = "error"
    results = {}

    # Run inside a single DuckDB session using Python-timed interactive CLI or one subprocess per query
    # To isolate DuckDB query execution time cleanly (excluding CLI startup), use `.timer on` in one session!
    script_lines = [load_stmt, ".timer on", ".output /dev/null"]
    order = []
    for qname, sql in queries.items():
        for run_i in range(6):  # 1 cold + 5 warm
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
    # Parse `Run Time (s): real X.XXXX user ...` lines
    times_ms = []
    for line in proc.stdout.splitlines() + proc.stderr.splitlines():
        if "Run Time (s): real " in line:
            sec = float(line.split("real ")[1].split()[0])
            times_ms.append(sec * 1000.0)

    # Note: LOAD vortex may also emit a timer line if placed after .timer on; we placed LOAD before .timer on.
    assert len(times_ms) == len(order), f"Expected {len(order)} timings, got {len(times_ms)}: {proc.stdout[:400]}"
    grouped: dict[str, list[float]] = {k: [] for k in queries}
    for (qname, _), ms in zip(order, times_ms):
        grouped[qname].append(ms)

    for qname, vals in grouped.items():
        cold = vals[0]
        warm = vals[1:]
        results[qname] = {
            "cold_ms": round(cold, 2),
            "warm_median_ms": round(statistics.median(warm), 2),
            "warm_p95_ms": round(max(warm), 2),
        }
    return results


def time_sqlite_queries(db_path: Path, target_mod: int, target_sig: int,
                        target_t: int, min_x_t: int, q4_t_start: int, q4_t_end: int) -> dict:
    conn = sqlite3.connect(str(db_path))
    cur = conn.cursor()

    def measure(fn, runs=5):
        t0 = time.perf_counter()
        fn()
        cold = (time.perf_counter() - t0) * 1000.0
        warms = []
        for _ in range(runs):
            t1 = time.perf_counter()
            fn()
            warms.append((time.perf_counter() - t1) * 1000.0)
        return {
            "cold_ms": round(cold, 2),
            "warm_median_ms": round(statistics.median(warms), 2),
            "warm_p95_ms": round(max(warms), 2),
        }

    q1 = measure(lambda: cur.execute(
        "SELECT t, val_u64, xz_u64 FROM events WHERE signal_id=? AND t<=? ORDER BY t DESC LIMIT 1",
        (target_sig, target_t),
    ).fetchone())

    mod_sigs = [r[0] for r in cur.execute("SELECT signal_id FROM signals WHERE module_id=?", (target_mod,)).fetchall()]
    def run_q2():
        out = []
        for sid in mod_sigs:
            out.append(cur.execute(
                "SELECT t, val_u64, xz_u64 FROM events WHERE signal_id=? AND t<=? ORDER BY t DESC LIMIT 1",
                (sid, target_t),
            ).fetchone())
        return out
    q2 = measure(run_q2)

    q3 = measure(lambda: cur.execute(
        "SELECT signal_id, MIN(t) FROM events WHERE t>=? AND (xz_u64 & (~val_u64)) <> 0",
        (min_x_t,),
    ).fetchone(), runs=3)

    # Q4 in SQLite: fetch valid/ready changes in window
    v_id = cur.execute("SELECT signal_id FROM signals WHERE module_id=? AND signal_name='mem_valid'", (target_mod,)).fetchone()
    r_id = cur.execute("SELECT signal_id FROM signals WHERE module_id=? AND signal_name='mem_ready'", (target_mod,)).fetchone()
    def run_q4():
        if not v_id or not r_id:
            return 0
        vs = cur.execute("SELECT t, val_u64 FROM events WHERE signal_id=? AND t>=? AND t<?", (v_id[0], q4_t_start, q4_t_end)).fetchall()
        cnt = 0
        for t, v in vs:
            if v == 1:
                rr = cur.execute("SELECT val_u64 FROM events WHERE signal_id=? AND t<=? ORDER BY t DESC LIMIT 1", (r_id[0], t)).fetchone()
                if not rr or rr[0] == 0:
                    cnt += 1
        return cnt
    q4 = measure(run_q4, runs=3)
    conn.close()
    return {
        "q1_asof_single": q1,
        "q2_asof_module": q2,
        "q3_first_x": q3,
        "q4_stall_asof_join": q4,
    }


def lookup_target_ids(store_dir: Path, ext: str) -> tuple[int, int]:
    env = os.environ.copy()
    env["HOME"] = DUCK_HOME
    env["RUST_LOG"] = "error"
    read_fn = "read_vortex" if ext == "vortex" else "read_parquet"
    load_stmt = "LOAD vortex;" if ext == "vortex" else ""
    sql = f"""{load_stmt}
    SELECT module_id, signal_id FROM {read_fn}('{store_dir}/signals.{ext}')
    WHERE signal_name = 'reg_pc' LIMIT 1;"""
    out = subprocess.run(["duckdb", "-json", "-c", sql], capture_output=True, text=True, env=env, check=True).stdout
    rows = json.loads(out[out.find("[{"):])
    return int(rows[0]["module_id"]), int(rows[0]["signal_id"])


def main():
    workloads = [
        ("S_100k", ROOT / "traces/picorv32_s.fst", ROOT / "traces/picorv32_s.vcd", 100_000, 85_000, True),
        ("M_1M",   ROOT / "traces/picorv32_m.fst", ROOT / "traces/picorv32_m.vcd", 1_000_000, 850_000, True),
        ("L_10M",  ROOT / "traces/picorv32_l.fst", None,                           10_000_000, 8_500_000, False),
    ]

    report = {"workloads": {}, "epoch_sweep_L": {}}

    for name, fst_path, vcd_path, cycles, x_fault_cycle, run_sqlite in workloads:
        if not fst_path.exists():
            print(f"Skipping {name} (missing {fst_path})")
            continue
        print(f"\n=== Benchmarking {name} ({cycles:,} cycles) ===", flush=True)
        epoch_size = 10_000 * PS_PER_CYCLE  # 10,000 cycles
        target_cycle = int(cycles * 0.4182)
        target_t = target_cycle * PS_PER_CYCLE
        epoch_id = target_t // epoch_size
        min_x_t = 100 * PS_PER_CYCLE  # skip reset window t < 100 cycles
        x_epoch = (x_fault_cycle * PS_PER_CYCLE) // epoch_size
        q4_epoch = epoch_id
        q4_t_start = q4_epoch * epoch_size
        q4_t_end = q4_t_start + epoch_size

        vtx_dir = ROOT / f"out/{name}_vortex_e10k"
        pq_dir = ROOT / f"out/{name}_parquet_e10k"
        db_path = ROOT / f"out/{name}.sqlite"

        # 1. Vortex ingest
        vtx_out, _ = run_cmd([str(BIN), "ingest", "--waveform", str(fst_path), "--slang-json", str(AST),
                              "--epoch-size", str(epoch_size), "--out-dir", str(vtx_dir), "--format", "vortex"])
        vtx_manifest = json.loads(vtx_out)
        vtx_bytes = dir_bytes(vtx_dir)

        # 2. Parquet control ingest
        pq_out, _ = run_cmd([str(BIN), "ingest", "--waveform", str(fst_path), "--slang-json", str(AST),
                             "--epoch-size", str(epoch_size), "--out-dir", str(pq_dir), "--format", "parquet"])
        pq_manifest = json.loads(pq_out)
        pq_bytes = dir_bytes(pq_dir)

        target_mod, target_sig = lookup_target_ids(vtx_dir, "vortex")

        # 3. Query benchmarks
        vtx_q = time_duckdb_queries(vtx_dir, "vortex", target_mod, target_sig, target_t, epoch_id, min_x_t, x_epoch, q4_epoch)
        pq_q = time_duckdb_queries(pq_dir, "parquet", target_mod, target_sig, target_t, epoch_id, min_x_t, x_epoch, q4_epoch)

        # 4. Wellen FST baseline
        wfst_out, _ = run_cmd([str(BIN), "bench-wellen", "--waveform", str(fst_path), "--slang-json", str(AST),
                               "--target-t", str(target_t), "--min-x-t", str(min_x_t),
                               "--q4-t-start", str(q4_t_start), "--q4-t-end", str(q4_t_end)])
        wfst = json.loads(wfst_out)

        # 5. VCD baseline (if present)
        wvcd = None
        vcd_bytes = None
        if vcd_path and vcd_path.exists():
            vcd_bytes = vcd_path.stat().st_size
            wvcd_out, _ = run_cmd([str(BIN), "bench-wellen", "--waveform", str(vcd_path), "--slang-json", str(AST),
                                   "--target-t", str(target_t), "--min-x-t", str(min_x_t),
                                   "--q4-t-start", str(q4_t_start), "--q4-t-end", str(q4_t_end)])
            wvcd = json.loads(wvcd_out)

        # 6. SQLite baseline (run on S, M, and also L so L has full 4-baseline comparison!)
        sql_info = None
        if run_sqlite or name == "L_10M":
            sql_out, sql_ms = run_cmd([str(BIN), "export-sqlite", "--waveform", str(fst_path),
                                       "--slang-json", str(AST), "--out-db", str(db_path)])
            sql_q = time_sqlite_queries(db_path, target_mod, target_sig, target_t, min_x_t, q4_t_start, q4_t_end)
            sql_info = {
                "ingest_ms": round(sql_ms, 1),
                "bytes": db_path.stat().st_size,
                "queries": sql_q,
                "stdout": sql_out.strip(),
            }

        fst_bytes = fst_path.stat().st_size
        vtx_mbps = (fst_bytes / (1024 * 1024)) / (vtx_manifest["ingest_wall_ms"] / 1000.0)
        pq_mbps = (fst_bytes / (1024 * 1024)) / (pq_manifest["ingest_wall_ms"] / 1000.0)

        report["workloads"][name] = {
            "cycles": cycles,
            "fst_bytes": fst_bytes,
            "vcd_bytes": vcd_bytes,
            "vortex": {
                "bytes": vtx_bytes,
                "ratio_vs_fst": round(vtx_bytes / fst_bytes, 2),
                "ingest_ms": vtx_manifest["ingest_wall_ms"],
                "ingest_fst_mb_s": round(vtx_mbps, 2),
                "total_events": vtx_manifest["total_events"],
                "match_ratio": round(vtx_manifest["match_ratio"], 4),
                "queries": vtx_q,
            },
            "parquet": {
                "bytes": pq_bytes,
                "ratio_vs_fst": round(pq_bytes / fst_bytes, 2),
                "ingest_ms": pq_manifest["ingest_wall_ms"],
                "ingest_fst_mb_s": round(pq_mbps, 2),
                "queries": pq_q,
            },
            "sqlite": sql_info,
            "wellen_fst": wfst,
            "wellen_vcd": wvcd,
        }

    # Epoch size sweep on Workload L (10k, 50k, 100k cycles)
    fst_l = ROOT / "traces/picorv32_l.fst"
    if fst_l.exists():
        print("\n=== Epoch Size Sweep on L_10M (10k / 50k / 100k cycles) ===", flush=True)
        for ep_cyc in (10_000, 50_000, 100_000):
            ep_ps = ep_cyc * PS_PER_CYCLE
            ep_dir = ROOT / f"out/L_10M_vortex_e{ep_cyc // 1000}k"
            if ep_cyc != 10_000:
                out_s, _ = run_cmd([str(BIN), "ingest", "--waveform", str(fst_l), "--slang-json", str(AST),
                                    "--epoch-size", str(ep_ps), "--out-dir", str(ep_dir), "--format", "vortex"])
                man = json.loads(out_s)
            else:
                man = json.loads((ep_dir / "manifest.json").read_text())
            t_mod, t_sig = lookup_target_ids(ep_dir, "vortex")
            t_t = 4_182_000 * PS_PER_CYCLE
            ep_id = t_t // ep_ps
            x_ep = (8_500_000 * PS_PER_CYCLE) // ep_ps
            qs = time_duckdb_queries(ep_dir, "vortex", t_mod, t_sig, t_t, ep_id, 100 * PS_PER_CYCLE, x_ep, ep_id)
            t0_bytes = dir_bytes(ep_dir / "t0_snapshots")
            tot_bytes = dir_bytes(ep_dir)
            report["epoch_sweep_L"][f"{ep_cyc // 1000}k_cycles"] = {
                "num_epochs": man["num_epochs"],
                "total_bytes": tot_bytes,
                "t0_overhead_pct": round(100.0 * t0_bytes / tot_bytes, 2),
                "ingest_ms": man["ingest_wall_ms"],
                "q1_warm_ms": qs["q1_asof_single"]["warm_median_ms"],
                "q2_warm_ms": qs["q2_asof_module"]["warm_median_ms"],
                "q3_warm_ms": qs["q3_first_x"]["warm_median_ms"],
                "q4_warm_ms": qs["q4_stall_asof_join"]["warm_median_ms"],
            }

    out_json = ROOT / "out/benchmark_results.json"
    out_json.write_text(json.dumps(report, indent=2))
    print(f"\nWrote {out_json}")


if __name__ == "__main__":
    main()
