LOAD vortex;
-- Q4: Protocol stall scan (mem_valid = 1 AND mem_ready = 0) using native DuckDB ASOF JOIN
WITH ev AS (
  SELECT s.signal_name, e.t, e.val_u64
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID.vortex') e
  JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
  WHERE e.module_id = TARGET_MOD AND s.signal_name IN ('mem_valid', 'mem_ready')
),
v AS (SELECT t, val_u64 AS valid_val FROM ev WHERE signal_name = 'mem_valid'),
r AS (SELECT t, val_u64 AS ready_val FROM ev WHERE signal_name = 'mem_ready')
SELECT v.t, v.valid_val, COALESCE(r.ready_val, 0) AS ready_val
FROM v
ASOF JOIN r ON v.t >= r.t
WHERE v.valid_val = 1 AND COALESCE(r.ready_val, 0) = 0;
