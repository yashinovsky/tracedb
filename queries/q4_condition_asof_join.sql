LOAD vortex;
-- Q4: Exact handshake stall scan (mem_valid = 1 AND mem_ready = 0, xz = 0) over half-open [dt, next_dt) spans.
-- Incorporates T0 carry-in snapshots AND both valid & ready edges (catches streaming ready-drop stalls).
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
