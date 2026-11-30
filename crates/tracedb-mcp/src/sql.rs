use std::path::Path;

use anyhow::{Result, bail};

const FORBIDDEN_KEYWORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "DROP",
    "ALTER",
    "CREATE",
    "COPY",
    "ATTACH",
    "DETACH",
    "EXPORT",
    "IMPORT",
    "PRAGMA",
    "CALL",
    "TRUNCATE",
    "MERGE",
    "VACUUM",
    "CHECKPOINT",
    "INSTALL",
    "LOAD",
    "SET",
    "RESET",
    "EXECUTE",
    "PREPARE",
    "DEALLOCATE",
    "GRANT",
    "REVOKE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
];

/// Escape a string so it is safe to embed inside a single-quoted SQL literal `'...'`.
pub fn escape_sql_str(input: &str) -> String {
    input.replace('\0', "").replace('\'', "''")
}

/// Format and SQL-escape a store directory path without a trailing slash (unless `/`).
pub(crate) fn escaped_store_path(store_dir: &Path) -> String {
    let raw = store_dir.to_string_lossy();
    let trimmed = if raw.len() > 1 {
        raw.trim_end_matches('/')
    } else {
        raw.as_ref()
    };
    escape_sql_str(trimmed)
}

/// Validate that a user-supplied SQL query is a single read-only `SELECT` or `WITH` statement.
///
/// Rejects:
/// - Empty queries or queries not starting with `SELECT` or `WITH`
/// - Multi-statement chaining via `;` (at most one trailing `;` is allowed)
/// - Write / DDL / DML / session-mutating keywords (`INSERT`, `UPDATE`, `DELETE`, `DROP`,
///   `ALTER`, `CREATE`, `COPY`, `ATTACH`, `EXPORT`, `PRAGMA`, `CALL`, etc.) outside quoted strings
/// - Unterminated string literals, quoted identifiers, or block comments, and dollar-quoting (`$$`)
pub fn validate_readonly_sql(sql: &str) -> Result<()> {
    if sql.contains('\0') {
        bail!("SQL query must not contain NUL bytes");
    }

    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut first_keyword: Option<String> = None;
    let mut seen_first_token = false;
    let mut seen_semicolon = false;

    while i < len {
        let b = bytes[i];

        // Skip whitespace
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Line comment: -- ... \n
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Block comment (supports nesting): /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth: usize = 1;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                bail!("unterminated block comment in SQL query");
            }
            continue;
        }

        // Any non-whitespace/non-comment token after a semicolon means multi-statement chaining
        if seen_semicolon {
            bail!("multi-statement SQL chaining with ';' is not allowed");
        }

        // Semicolon
        if b == b';' {
            if !seen_first_token {
                bail!("SQL query must start with SELECT or WITH");
            }
            seen_semicolon = true;
            i += 1;
            continue;
        }

        // Reject dollar-quoted strings outside literals to prevent parser smuggling
        if b == b'$' && i + 1 < len && bytes[i + 1] == b'$' {
            bail!("dollar-quoted strings ($$) are not allowed in read-only SQL");
        }

        // Single-quoted string literal
        if b == b'\'' {
            seen_first_token = true;
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2; // escaped single quote ''
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                bail!("unterminated string literal in SQL query");
            }
            continue;
        }

        // Double-quoted identifier
        if b == b'"' {
            seen_first_token = true;
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2; // escaped double quote ""
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                bail!("unterminated quoted identifier in SQL query");
            }
            continue;
        }

        // Keyword / identifier token
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = sql[start..i].to_ascii_uppercase();
            if !seen_first_token {
                seen_first_token = true;
                first_keyword = Some(word.clone());
            }
            if FORBIDDEN_KEYWORDS.contains(&word.as_str()) {
                bail!("disallowed write/DDL/DML SQL keyword: {word}");
            }
            continue;
        }

        // Any other token (numbers, operators, punctuation)
        seen_first_token = true;
        i += 1;
    }

    match first_keyword.as_deref() {
        Some("SELECT") | Some("WITH") => Ok(()),
        Some(other) => bail!("only read-only SELECT or WITH queries are allowed (got {other})"),
        None => bail!("SQL query is empty or does not start with SELECT or WITH"),
    }
}

fn looks_like_regex(pattern: &str) -> bool {
    pattern
        .chars()
        .any(|c| matches!(c, '^' | '$' | '|' | '*' | '+' | '?' | '(' | ')'))
}

/// Build SQL to search `signals.vortex` by `full_path` (ILIKE or regex) and optional `rtl_file`.
pub fn build_find_signals_sql(
    store_dir: &Path,
    pattern: &str,
    rtl_file: Option<&str>,
    limit: u32,
) -> String {
    let store = escaped_store_path(store_dir);
    let escaped_pat = escape_sql_str(pattern);

    let path_pred = if pattern.contains('%') {
        format!("full_path ILIKE '{escaped_pat}'")
    } else if looks_like_regex(pattern) {
        format!("regexp_matches(full_path, '{escaped_pat}', 'i')")
    } else {
        format!("full_path ILIKE '%{escaped_pat}%'")
    };

    let rtl_clause = match rtl_file {
        Some(f) if !f.is_empty() => {
            let escaped_file = escape_sql_str(f);
            if f.contains('%') {
                format!("\n  AND rtl_file ILIKE '{escaped_file}'")
            } else {
                format!("\n  AND rtl_file ILIKE '%{escaped_file}%'")
            }
        }
        _ => String::new(),
    };

    let limit = limit.max(1);
    format!(
        "SELECT signal_id, module_id, full_path, bit_width, is_wide, rtl_file, rtl_line\n\
         FROM read_vortex('{store}/signals.vortex')\n\
         WHERE {path_pred}{rtl_clause}\n\
         ORDER BY full_path\n\
         LIMIT {limit}"
    )
}

/// Step 1 of Q3 (`v2.1_ieee1800_hive`): prune `chunk_index.vortex` to find the earliest
/// `(module_id, epoch_id, t_start, tick_step)` containing X at or after `min_x_t`.
///
/// When `include_static_x` is `false`, filters on `has_new_x = true AND last_new_x_time >= min_x_t`
/// to isolate newly injected non-X -> X transitions. When `true`, filters on
/// `has_x = true AND last_x_time >= min_x_t`.
pub fn build_first_new_x_sql(store_dir: &Path, min_x_t: u64, include_static_x: bool) -> String {
    let store = escaped_store_path(store_dir);
    if include_static_x {
        format!(
            "SELECT module_id, epoch_id, t_start, tick_step, first_x_time, last_x_time\n\
             FROM read_vortex('{store}/chunk_index.vortex')\n\
             WHERE has_x = true AND last_x_time >= {min_x_t}::UBIGINT\n\
             ORDER BY epoch_id ASC, first_x_time ASC\n\
             LIMIT 1"
        )
    } else {
        format!(
            "SELECT module_id, epoch_id, t_start, tick_step,\n\
             \x20      first_new_x_time AS first_x_time,\n\
             \x20      last_new_x_time AS last_x_time\n\
             FROM read_vortex('{store}/chunk_index.vortex')\n\
             WHERE has_new_x = true AND last_new_x_time >= {min_x_t}::UBIGINT\n\
             ORDER BY epoch_id ASC, first_new_x_time ASC\n\
             LIMIT 1"
        )
    }
}

/// Step 2 of Q3 (`q3_first_x.sql`, `v2.1_ieee1800_hive`): pinpoint the exact earliest X signal,
/// timestamp, 4-state value, and RTL source file/line inside the pruned `(module_id, epoch_id)`.
pub fn build_first_x_in_epoch_sql(
    store_dir: &Path,
    module_id: u16,
    epoch_id: u32,
    t_start: u64,
    tick_step: u64,
    min_x_t: u64,
) -> String {
    let store = escaped_store_path(store_dir);
    let safe_step = tick_step.max(1);
    format!(
        "WITH hit AS MATERIALIZED (\n\
         \x20 SELECT {module_id}::USMALLINT AS module_id,\n\
         \x20        {epoch_id}::UINTEGER AS epoch_id,\n\
         \x20        {t_start}::UBIGINT AS t_start,\n\
         \x20        {safe_step}::UBIGINT AS tick_step,\n\
         \x20        CASE\n\
         \x20          WHEN {min_x_t}::UBIGINT <= {t_start}::UBIGINT THEN 0::UINTEGER\n\
         \x20          ELSE (({min_x_t}::UBIGINT - {t_start}::UBIGINT + {safe_step}::UBIGINT - 1) // {safe_step}::UBIGINT)::UINTEGER\n\
         \x20        END AS min_dt\n\
         ),\n\
         x_rows AS (\n\
         \x20 SELECT t0.module_id, t0.signal_id, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64, t0.has_x_wide\n\
         \x20 FROM read_vortex('{store}/t0_snapshots/e={epoch_id}/0.vortex') t0\n\
         \x20 JOIN hit h ON t0.module_id = h.module_id AND h.t_start >= {min_x_t}::UBIGINT\n\
         \x20 WHERE (t0.xz_u64 & t0.val_u64) <> 0 OR t0.has_x_wide\n\
         \x20 UNION ALL\n\
         \x20 SELECT e.module_id, e.signal_id, e.dt, e.val_u64, e.xz_u64, e.has_x_wide\n\
         \x20 FROM read_vortex('{store}/events/e={epoch_id}/0.vortex') e\n\
         \x20 JOIN hit h ON e.module_id = h.module_id AND e.dt >= h.min_dt\n\
         \x20 WHERE (e.xz_u64 & e.val_u64) <> 0 OR e.has_x_wide\n\
         )\n\
         SELECT s.signal_id, s.module_id, s.full_path, s.rtl_file, s.rtl_line,\n\
         \x20      (h.t_start + x.dt::UBIGINT * h.tick_step) AS t,\n\
         \x20      x.val_u64, x.xz_u64, x.has_x_wide\n\
         FROM x_rows x\n\
         CROSS JOIN hit h\n\
         JOIN read_vortex('{store}/signals.vortex') s USING (signal_id)\n\
         ORDER BY x.dt ASC\n\
         LIMIT 1"
    )
}

/// Build Q1 (`q1_asof_single.sql`) when `signal_id` is `Some`, or Q2 (`q2_asof_module.sql`)
/// full-module `arg_max` snapshot when `signal_id` is `None`.
pub fn build_asof_slice_sql(
    store_dir: &Path,
    module_id: u16,
    epoch_id: u32,
    target_t: u64,
    signal_id: Option<u32>,
) -> String {
    let store = escaped_store_path(store_dir);
    match signal_id {
        Some(sig_id) => format!(
            "WITH meta AS MATERIALIZED (\n\
             \x20 SELECT t_start, tick_step,\n\
             \x20        CASE\n\
             \x20          WHEN {target_t}::UBIGINT <= t_start THEN 0::UINTEGER\n\
             \x20          ELSE (({target_t}::UBIGINT - t_start) // tick_step)::UINTEGER\n\
             \x20        END AS target_dt\n\
             \x20 FROM read_vortex('{store}/chunk_index.vortex')\n\
             \x20 WHERE epoch_id = {epoch_id}\n\
             \x20 LIMIT 1\n\
             ),\n\
             candidates AS (\n\
             \x20 SELECT 0::UINTEGER AS dt, val_u64, xz_u64, val_bin, xz_bin\n\
             \x20 FROM read_vortex('{store}/t0_snapshots/e={epoch_id}/0.vortex')\n\
             \x20 WHERE module_id = {module_id} AND signal_id = {sig_id}\n\
             \x20 UNION ALL\n\
             \x20 SELECT e.dt, e.val_u64, e.xz_u64, e.val_bin, e.xz_bin\n\
             \x20 FROM read_vortex('{store}/events/e={epoch_id}/0.vortex') e, meta m\n\
             \x20 WHERE e.module_id = {module_id}\n\
             \x20   AND e.signal_id = {sig_id}\n\
             \x20   AND e.dt <= m.target_dt\n\
             )\n\
             SELECT (m.t_start + c.dt::UBIGINT * m.tick_step) AS last_change_t,\n\
             \x20      c.val_u64, c.xz_u64, c.val_bin, c.xz_bin\n\
             FROM candidates c, meta m\n\
             ORDER BY c.dt DESC\n\
             LIMIT 1"
        ),
        None => format!(
            "WITH meta AS MATERIALIZED (\n\
             \x20 SELECT t_start, tick_step,\n\
             \x20        CASE\n\
             \x20          WHEN {target_t}::UBIGINT <= t_start THEN 0::UINTEGER\n\
             \x20          ELSE (({target_t}::UBIGINT - t_start) // tick_step)::UINTEGER\n\
             \x20        END AS target_dt\n\
             \x20 FROM read_vortex('{store}/chunk_index.vortex')\n\
             \x20 WHERE epoch_id = {epoch_id}\n\
             \x20 LIMIT 1\n\
             ),\n\
             combined AS (\n\
             \x20 SELECT signal_id, 0::UINTEGER AS dt, val_u64, xz_u64\n\
             \x20 FROM read_vortex('{store}/t0_snapshots/e={epoch_id}/0.vortex')\n\
             \x20 WHERE module_id = {module_id}\n\
             \x20 UNION ALL\n\
             \x20 SELECT e.signal_id, e.dt, e.val_u64, e.xz_u64\n\
             \x20 FROM read_vortex('{store}/events/e={epoch_id}/0.vortex') e, meta m\n\
             \x20 WHERE e.module_id = {module_id}\n\
             \x20   AND e.dt <= m.target_dt\n\
             )\n\
             SELECT s.signal_name,\n\
             \x20      arg_max(c.val_u64, c.dt) AS val_u64,\n\
             \x20      arg_max(c.xz_u64, c.dt) AS xz_u64,\n\
             \x20      (m.t_start + max(c.dt)::UBIGINT * m.tick_step) AS last_change_t\n\
             FROM combined c\n\
             JOIN read_vortex('{store}/signals.vortex') s USING (signal_id)\n\
             CROSS JOIN meta m\n\
             GROUP BY s.signal_name, m.t_start, m.tick_step\n\
             ORDER BY s.signal_name"
        ),
    }
}

/// Build Q4 (`q4_condition_asof_join.sql`, `v2.1_ieee1800_hive`): exact half-open `[dt, next_dt)`
/// `ASOF JOIN` handshake stall scan (`valid = 1 AND ready = 0`, both `xz = 0`).
pub fn build_handshake_stalls_sql(
    store_dir: &Path,
    module_id: u16,
    epoch_id: u32,
    valid_signal: &str,
    ready_signal: &str,
) -> String {
    let store = escaped_store_path(store_dir);
    let valid = escape_sql_str(valid_signal);
    let ready = escape_sql_str(ready_signal);
    format!(
        "WITH meta AS MATERIALIZED (\n\
         \x20 SELECT t_start, t_end, tick_step,\n\
         \x20        ((t_end - t_start) // tick_step)::UINTEGER AS epoch_dt_end\n\
         \x20 FROM read_vortex('{store}/chunk_index.vortex')\n\
         \x20 WHERE epoch_id = {epoch_id}\n\
         \x20 LIMIT 1\n\
         ),\n\
         raw AS MATERIALIZED (\n\
         \x20 SELECT s.signal_name, 0::UINTEGER AS dt, t0.val_u64, t0.xz_u64\n\
         \x20 FROM read_vortex('{store}/t0_snapshots/e={epoch_id}/0.vortex') t0\n\
         \x20 JOIN read_vortex('{store}/signals.vortex') s USING (signal_id)\n\
         \x20 WHERE t0.module_id = {module_id} AND s.signal_name IN ('{valid}', '{ready}')\n\
         \x20 UNION ALL\n\
         \x20 SELECT s.signal_name, e.dt, e.val_u64, e.xz_u64\n\
         \x20 FROM read_vortex('{store}/events/e={epoch_id}/0.vortex') e\n\
         \x20 JOIN read_vortex('{store}/signals.vortex') s USING (signal_id)\n\
         \x20 WHERE e.module_id = {module_id} AND s.signal_name IN ('{valid}', '{ready}')\n\
         ),\n\
         grid AS (SELECT DISTINCT dt FROM raw),\n\
         spans AS (\n\
         \x20 SELECT g.dt, LEAD(g.dt, 1, m.epoch_dt_end) OVER (ORDER BY g.dt) AS next_dt\n\
         \x20 FROM grid g CROSS JOIN meta m\n\
         ),\n\
         v AS (SELECT dt, val_u64 AS valid_val, xz_u64 AS valid_xz FROM raw WHERE signal_name = '{valid}'),\n\
         r AS (SELECT dt, val_u64 AS ready_val, xz_u64 AS ready_xz FROM raw WHERE signal_name = '{ready}')\n\
         SELECT count(*) AS stall_intervals,\n\
         \x20      COALESCE(SUM((sp.next_dt - sp.dt)::UBIGINT * m.tick_step), 0) AS stalled_ticks\n\
         FROM spans sp\n\
         ASOF JOIN v ON sp.dt >= v.dt\n\
         ASOF JOIN r ON sp.dt >= r.dt\n\
         CROSS JOIN meta m\n\
         WHERE v.valid_xz = 0 AND v.valid_val = 1\n\
         \x20 AND r.ready_xz = 0 AND r.ready_val = 0"
    )
}

/// Look up the `(epoch_id, t_start, t_end, tick_step)` covering `target_t` in `chunk_index.vortex`.
pub fn build_epoch_lookup_sql(store_dir: &Path, target_t: u64) -> String {
    let store = escaped_store_path(store_dir);
    format!(
        "SELECT epoch_id, t_start, t_end, tick_step\n\
         FROM read_vortex('{store}/chunk_index.vortex')\n\
         WHERE t_start <= {target_t}::UBIGINT AND {target_t}::UBIGINT <= t_end\n\
         ORDER BY epoch_id DESC\n\
         LIMIT 1"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_escape_sql_str() {
        assert_eq!(escape_sql_str("mem_valid"), "mem_valid");
        assert_eq!(escape_sql_str("a'b'c"), "a''b''c");
        assert_eq!(escape_sql_str("bad\0str'x"), "badstr''x");
    }

    #[test]
    fn test_validate_readonly_sql_accepts_select_and_with() {
        assert!(validate_readonly_sql("SELECT * FROM read_vortex('a/signals.vortex')").is_ok());
        assert!(validate_readonly_sql("  select 1; ").is_ok());
        assert!(
            validate_readonly_sql(
                "-- leading comment\nWITH cte AS (SELECT 1 AS x) SELECT x FROM cte"
            )
            .is_ok()
        );
        // Keywords inside single-quoted literals or double-quoted identifiers must be allowed
        assert!(
            validate_readonly_sql(
                "SELECT \"update\" FROM read_vortex('a/signals.vortex') WHERE full_path ILIKE '%drop%delete%'"
            )
            .is_ok()
        );
        assert!(
            validate_readonly_sql("/* block /* nested */ comment */ SELECT 42").is_ok()
        );
    }

    #[test]
    fn test_validate_readonly_sql_rejects_writes_and_chaining() {
        assert!(validate_readonly_sql("").is_err());
        assert!(validate_readonly_sql("   -- only comment").is_err());
        assert!(validate_readonly_sql("DROP TABLE signals").is_err());
        assert!(validate_readonly_sql("COPY (SELECT 1) TO '/tmp/x.csv'").is_err());
        assert!(validate_readonly_sql("SELECT 1; DELETE FROM signals").is_err());
        assert!(validate_readonly_sql("SELECT 1; SELECT 2").is_err());
        assert!(validate_readonly_sql("SELECT 1;;").is_err());
        assert!(validate_readonly_sql("PRAGMA database_list").is_err());
        assert!(validate_readonly_sql("CALL duckdb_tables()").is_err());
        assert!(validate_readonly_sql("ATTACH '/tmp/evil.db' AS e").is_err());
        assert!(validate_readonly_sql("EXPORT DATABASE '/tmp/out'").is_err());
        assert!(validate_readonly_sql("WITH x AS (SELECT 1) INSERT INTO t VALUES (1)").is_err());
        assert!(validate_readonly_sql("UPDATE t SET a = 1").is_err());
        assert!(validate_readonly_sql("CREATE TABLE t (a INT)").is_err());
        assert!(validate_readonly_sql("ALTER TABLE t ADD COLUMN b INT").is_err());
        assert!(validate_readonly_sql("SELECT 'unterminated").is_err());
        assert!(validate_readonly_sql("SELECT /* unterminated").is_err());
        assert!(validate_readonly_sql("SELECT $$dollar$$").is_err());
    }

    #[test]
    fn test_build_find_signals_sql() {
        let store = PathBuf::from("/tmp/trace_store/");
        let sql_sub = build_find_signals_sql(&store, "mem_valid", Some("picorv32.v"), 25);
        assert!(validate_readonly_sql(&sql_sub).is_ok());
        assert!(sql_sub.contains("read_vortex('/tmp/trace_store/signals.vortex')"));
        assert!(sql_sub.contains("full_path ILIKE '%mem_valid%'"));
        assert!(sql_sub.contains("rtl_file ILIKE '%picorv32.v%'"));
        assert!(sql_sub.contains("LIMIT 25"));

        let sql_re = build_find_signals_sql(&store, "mem_(valid|ready)", None, 10);
        assert!(validate_readonly_sql(&sql_re).is_ok());
        assert!(sql_re.contains("regexp_matches(full_path, 'mem_(valid|ready)', 'i')"));
    }

    #[test]
    fn test_build_first_x_sql() {
        let store = PathBuf::from("/data/store");
        let q_new = build_first_new_x_sql(&store, 1000, false);
        assert!(validate_readonly_sql(&q_new).is_ok());
        assert!(q_new.contains("has_new_x = true AND last_new_x_time >= 1000::UBIGINT"));
        assert!(q_new.contains("ORDER BY epoch_id ASC, first_new_x_time ASC"));

        let q_static = build_first_new_x_sql(&store, 1000, true);
        assert!(validate_readonly_sql(&q_static).is_ok());
        assert!(q_static.contains("has_x = true AND last_x_time >= 1000::UBIGINT"));

        let q_epoch = build_first_x_in_epoch_sql(&store, 3, 7, 7000, 10, 7250);
        assert!(validate_readonly_sql(&q_epoch).is_ok());
        assert!(q_epoch.contains("t0_snapshots/e=7/0.vortex"));
        assert!(q_epoch.contains("events/e=7/0.vortex"));
        assert!(q_epoch.contains("(t0.xz_u64 & t0.val_u64) <> 0 OR t0.has_x_wide"));
        assert!(q_epoch.contains("(e.xz_u64 & e.val_u64) <> 0 OR e.has_x_wide"));
        assert!(q_epoch.contains("ORDER BY x.dt ASC"));
    }

    #[test]
    fn test_build_asof_slice_sql() {
        let store = PathBuf::from("/data/store");
        let q1 = build_asof_slice_sql(&store, 2, 4, 4500, Some(99));
        assert!(validate_readonly_sql(&q1).is_ok());
        assert!(q1.contains("t0_snapshots/e=4/0.vortex"));
        assert!(q1.contains("events/e=4/0.vortex"));
        assert!(q1.contains("WHERE module_id = 2 AND signal_id = 99"));
        assert!(q1.contains("ORDER BY c.dt DESC"));

        let q2 = build_asof_slice_sql(&store, 2, 4, 4500, None);
        assert!(validate_readonly_sql(&q2).is_ok());
        assert!(q2.contains("arg_max(c.val_u64, c.dt) AS val_u64"));
        assert!(q2.contains("arg_max(c.xz_u64, c.dt) AS xz_u64"));
        assert!(q2.contains("JOIN read_vortex('/data/store/signals.vortex') s USING (signal_id)"));
    }

    #[test]
    fn test_build_handshake_stalls_and_epoch_lookup_sql() {
        let store = PathBuf::from("/data/store");
        let q4 = build_handshake_stalls_sql(&store, 1, 5, "mem_valid", "mem_ready");
        assert!(validate_readonly_sql(&q4).is_ok());
        assert!(q4.contains("t0_snapshots/e=5/0.vortex"));
        assert!(q4.contains("events/e=5/0.vortex"));
        assert!(q4.contains("ASOF JOIN v ON sp.dt >= v.dt"));
        assert!(q4.contains("ASOF JOIN r ON sp.dt >= r.dt"));
        assert!(q4.contains("v.valid_xz = 0 AND v.valid_val = 1"));
        assert!(q4.contains("r.ready_xz = 0 AND r.ready_val = 0"));

        let q_ep = build_epoch_lookup_sql(&store, 12_345);
        assert!(validate_readonly_sql(&q_ep).is_ok());
        assert!(q_ep.contains("chunk_index.vortex"));
        assert!(q_ep.contains("12345::UBIGINT"));
    }
}
