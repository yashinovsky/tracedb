LOAD vortex;
-- Q2: Full-module 4-state ASOF state vector at timestamp T (v2_dt_u32 epoch-local dt)
WITH meta AS MATERIALIZED (
  SELECT t_start, tick_step,
         ((TARGET_T::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE epoch_id = EPOCH_ID
  LIMIT 1
),
combined AS (
  SELECT signal_id, 0::UINTEGER AS dt, val_u64, xz_u64
  FROM read_vortex('STORE_DIR/t0_snapshots/e=EPOCH_ID.vortex')
  WHERE module_id = TARGET_MOD
  UNION ALL
  SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID.vortex') e, meta m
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
