LOAD vortex;
-- Q3: Reset-straddling-safe, metadata-pruned first_X detection with exact RTL source file & line
-- Uses true IEEE 1800 bit-plane (X = (xz=1, val=1)) + has_x_wide for >64b buses.
-- Note: For 4-state designs with unreset datapaths, filter on `has_new_x = true AND last_new_x_time >= MIN_X_T`
-- to ignore static carried-over X states and isolate newly injected non-X -> X transitions.
WITH hit AS MATERIALIZED (
  SELECT module_id, epoch_id, t_start, tick_step,
         CASE
           WHEN MIN_X_T::UBIGINT <= t_start THEN 0::UINTEGER
           ELSE ((MIN_X_T::UBIGINT - t_start + tick_step - 1) // tick_step)::UINTEGER
         END AS min_dt
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE has_x = true AND last_x_time >= MIN_X_T::UBIGINT
  ORDER BY epoch_id ASC, first_x_time ASC
  LIMIT 1
),
x_rows AS (
  SELECT t0.module_id, t0.signal_id, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64, t0.has_x_wide
  FROM read_vortex('STORE_DIR/t0_snapshots/e=X_EPOCH/0.vortex') t0
  JOIN hit h ON t0.module_id = h.module_id AND h.t_start >= MIN_X_T::UBIGINT
  WHERE (t0.xz_u64 & t0.val_u64) <> 0 OR t0.has_x_wide
  UNION ALL
  SELECT e.module_id, e.signal_id, e.dt, e.val_u64, e.xz_u64, e.has_x_wide
  FROM read_vortex('STORE_DIR/events/e=X_EPOCH/0.vortex') e
  JOIN hit h ON e.module_id = h.module_id AND e.dt >= h.min_dt
  WHERE (e.xz_u64 & e.val_u64) <> 0 OR e.has_x_wide
)
SELECT s.full_path, s.rtl_file, s.rtl_line,
       (h.t_start + x.dt::UBIGINT * h.tick_step) AS t,
       x.val_u64, x.xz_u64
FROM x_rows x
CROSS JOIN hit h
JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
ORDER BY x.dt ASC
LIMIT 1;
