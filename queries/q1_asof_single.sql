LOAD vortex;
-- Q1: Exact 4-state ASOF value of one signal at timestamp T
-- Replace STORE_DIR, TARGET_MOD, TARGET_SIG, TARGET_T, EPOCH_ID
WITH candidates AS (
  SELECT t_snapshot AS t, val_u64, xz_u64, val_bin, xz_bin
  FROM read_vortex('STORE_DIR/t0_snapshots/e=EPOCH_ID.vortex')
  WHERE module_id = TARGET_MOD AND signal_id = TARGET_SIG
  UNION ALL
  SELECT t, val_u64, xz_u64, val_bin, xz_bin
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID.vortex')
  WHERE module_id = TARGET_MOD AND signal_id = TARGET_SIG AND t <= TARGET_T
)
SELECT t AS last_change_t, val_u64, xz_u64, val_bin, xz_bin
FROM candidates
ORDER BY t DESC
LIMIT 1;
