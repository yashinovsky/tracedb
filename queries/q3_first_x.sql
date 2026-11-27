LOAD vortex;
-- Q3: Metadata-pruned first_X detection with exact RTL source file & line (v2_dt_u32)
WITH hit AS MATERIALIZED (
  SELECT module_id, epoch_id, t_start, tick_step, first_x_time,
         ((first_x_time - t_start) // tick_step)::UINTEGER AS x_dt
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE has_x = true AND first_x_time >= MIN_X_T::UBIGINT
  ORDER BY first_x_time ASC
  LIMIT 1
)
SELECT s.full_path, s.rtl_file, s.rtl_line,
       (h.t_start + e.dt::UBIGINT * h.tick_step) AS t,
       e.val_u64, e.xz_u64
FROM read_vortex('STORE_DIR/events/e=X_EPOCH.vortex') e
JOIN hit h
  ON e.module_id = h.module_id
 AND e.dt = h.x_dt
JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
WHERE (e.xz_u64 & (~e.val_u64)) <> 0;
