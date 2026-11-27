#!/usr/bin/env python3
"""1,000-probe bit-exactness verifier: compares DuckDB 2.0 read_vortex() ASOF vs wellen FST oracle."""
import json
import os
import subprocess
import sys
from pathlib import Path


def run_duckdb_json(sql: str, home_dir: str) -> list[dict]:
    env = os.environ.copy()
    env["HOME"] = home_dir
    env["RUST_LOG"] = "error"
    proc = subprocess.run(
        ["duckdb", "-json", "-c", f"LOAD vortex;\n{sql}"],
        capture_output=True,
        text=True,
        env=env,
        check=True,
    )
    out = proc.stdout.strip()
    if not out:
        return []
    start = out.find("[{")
    if start == -1:
        return []
    return json.loads(out[start:])


def main() -> int:
    if len(sys.argv) < 4:
        print("Usage: verify_probes.py <store_dir> <probes.json> <duckdb_home>", file=sys.stderr)
        return 2

    store_dir = Path(sys.argv[1]).resolve()
    probes_path = Path(sys.argv[2]).resolve()
    home_dir = str(Path(sys.argv[3]).resolve())

    probes = json.loads(probes_path.read_text())
    # Group probes by epoch_id so we verify all 1,000 probes in ~10 fast batched DuckDB queries
    by_epoch: dict[int, list[tuple[int, dict]]] = {}
    for idx, p in enumerate(probes):
        by_epoch.setdefault(p["epoch_id"], []).append((idx, p))

    mismatches = []
    checked = 0

    for epoch_id, items in sorted(by_epoch.items()):
        t0_file = store_dir / f"t0_snapshots/e={epoch_id}.vortex"
        ev_file = store_dir / f"events/e={epoch_id}.vortex"
        values_sql = ",\n".join(
            f"({idx}, {p['module_id']}::USMALLINT, {p['signal_id']}::UINTEGER, {p['target_t']}::UBIGINT)"
            for idx, p in items
        )
        sql = f"""
        WITH probes(probe_idx, module_id, signal_id, target_t) AS (
          VALUES {values_sql}
        ),
        combined AS (
          SELECT module_id, signal_id, t_snapshot AS t, val_u64, xz_u64,
                 lower(hex(val_bin)) AS val_hex, lower(hex(xz_bin)) AS xz_hex
          FROM read_vortex('{t0_file}')
          UNION ALL
          SELECT module_id, signal_id, t, val_u64, xz_u64,
                 lower(hex(val_bin)) AS val_hex, lower(hex(xz_bin)) AS xz_hex
          FROM read_vortex('{ev_file}')
        ),
        matched AS (
          SELECT p.probe_idx, c.t, c.val_u64, c.xz_u64, c.val_hex, c.xz_hex,
                 ROW_NUMBER() OVER (PARTITION BY p.probe_idx ORDER BY c.t DESC) AS rn
          FROM probes p
          JOIN combined c
            ON c.module_id = p.module_id
           AND c.signal_id = p.signal_id
           AND c.t <= p.target_t
        )
        SELECT probe_idx, val_u64, xz_u64, val_hex, xz_hex
        FROM matched
        WHERE rn = 1
        ORDER BY probe_idx;
        """
        rows = run_duckdb_json(sql, home_dir)
        by_idx = {int(r["probe_idx"]): r for r in rows}

        for idx, p in items:
            checked += 1
            got = by_idx.get(idx)
            if got is None:
                mismatches.append((idx, p, "MISSING"))
                continue
            if p["is_wide"]:
                ok = (
                    (got["val_hex"] or "").lower() == (p["expected_val_hex"] or "").lower()
                    and (got["xz_hex"] or "").lower() == (p["expected_xz_hex"] or "").lower()
                )
            else:
                ok = (
                    int(got["val_u64"]) == int(p["expected_val_u64"])
                    and int(got["xz_u64"]) == int(p["expected_xz_u64"])
                )
            if not ok:
                mismatches.append((idx, p, got))

    print(f"Differential Verification: {checked - len(mismatches)} / {checked} bit-exact matches")
    if mismatches:
        for idx, p, got in mismatches[:10]:
            print(f"  MISMATCH probe={idx} sig={p['full_path']} t={p['target_t']} exp=({p['expected_val_u64']},{p['expected_xz_u64']},{p['expected_val_hex']}) got={got}")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
