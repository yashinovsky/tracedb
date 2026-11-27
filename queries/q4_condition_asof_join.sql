LOAD vortex;
-- Q4: Protocol stall scan (mem_valid = 1 AND mem_ready = 0) using native DuckDB ASOF JOIN (v2_dt_u32)
WITH meta AS MATERIALIZED (
  SELECT t_start, tick_step
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE epoch_id = EPOCH_ID
  LIMIT 1
),
ev AS MATERIALIZED (
  SELECT s.signal_name, e.dt, e.val_u64
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID.vortex') e
  JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
  WHERE e.module_id = TARGET_MOD AND s.signal_name IN ('mem_valid', 'mem_ready')
),
v AS (SELECT dt, val_u64 AS valid_val FROM ev WHERE signal_name = 'mem_valid'),
r AS (SELECT dt, val_u64 AS ready_val FROM ev WHERE signal_name = 'mem_ready')
SELECT (m.t_start + v.dt::UBIGINT * m.tick_step) AS t,
       v.valid_val, COALESCE(r.ready_val, 0) AS ready_val
FROM v
ASOF JOIN r ON v.dt >= r.dt
CROSS JOIN meta m
WHERE v.valid_val = 1 AND COALESCE(r.ready_val, 0) = 0;
