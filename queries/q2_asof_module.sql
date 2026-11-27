LOAD vortex;
-- Q2: Full-module 4-state ASOF state vector at timestamp T
WITH combined AS (
  SELECT signal_id, t_snapshot AS t, val_u64, xz_u64
  FROM read_vortex('STORE_DIR/t0_snapshots/e=EPOCH_ID.vortex')
  WHERE module_id = TARGET_MOD
  UNION ALL
  SELECT signal_id, t, val_u64, xz_u64
  FROM read_vortex('STORE_DIR/events/e=EPOCH_ID.vortex')
  WHERE module_id = TARGET_MOD AND t <= TARGET_T
)
SELECT s.signal_name,
       arg_max(c.val_u64, c.t) AS val_u64,
       arg_max(c.xz_u64, c.t)  AS xz_u64,
       max(c.t)                AS last_change_t
FROM combined c
JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
GROUP BY s.signal_name
ORDER BY s.signal_name;
