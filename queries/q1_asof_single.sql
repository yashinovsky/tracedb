LOAD vortex;
-- Q1: Exact 4-state ASOF value of one signal at timestamp T (v2_dt_u32 epoch-local dt)
-- Replace STORE_DIR, TARGET_MOD, TARGET_SIG, TARGET_T, EPOCH_ID
WITH meta AS MATERIALIZED (
  SELECT t_start, tick_step,
         ((TARGET_T::UBIGINT - t_start) // tick_step)::UINTEGER AS target_dt
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE epoch_id = EPOCH_ID
  LIMIT 1
),
candidates AS (
  SELECT 0::UINTEGER AS dt, val_u64, xz_u64, val_bin, xz_bin
  FROM read_vortex('STORE_DIR/t0_snapshots/e=EPOCH_ID.vortex')
  WHERE module_id = TARGET_MOD AND signal_id = TARGET_SIG
  UNION ALL
  SELECT e.dt, e.val_u64, e.xz_u64, e.val_bin, e.xz_bin
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID.vortex') e, meta m
  WHERE e.module_id = TARGET_MOD
    AND e.signal_id = TARGET_SIG
    AND e.dt <= m.target_dt
)
SELECT (m.t_start + c.dt::UBIGINT * m.tick_step) AS last_change_t,
       c.val_u64, c.xz_u64, c.val_bin, c.xz_bin
FROM candidates c, meta m
ORDER BY c.dt DESC
LIMIT 1;
