LOAD vortex;
-- Q3: Metadata-pruned first_X detection with exact RTL source file & line
WITH hit AS (
  SELECT module_id, epoch_id, first_x_time
  FROM read_vortex('STORE_DIR/chunk_index.vortex')
  WHERE has_x = true AND first_x_time >= MIN_X_T
  ORDER BY first_x_time ASC
  LIMIT 1
)
SELECT s.full_path, s.rtl_file, s.rtl_line, e.t, e.val_u64, e.xz_u64
FROM read_vortex('STORE_DIR/events/e=X_EPOCH.vortex') e
JOIN hit h ON e.module_id = h.module_id AND e.t = h.first_x_time
JOIN read_vortex('STORE_DIR/signals.vortex') s USING (signal_id)
WHERE (e.xz_u64 & (~e.val_u64)) <> 0;
