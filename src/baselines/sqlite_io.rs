use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use wellen::{SignalValueRef, simple};

use crate::bitvec4::BitVec4;
use crate::slang_catalog::{build_signal_catalog, parse_slang_ast_json};

#[derive(Debug)]
pub struct SqliteIngestStats {
    pub wall_ms: u128,
    pub total_events: u64,
    pub db_bytes: u64,
}

/// BTTF-style normalized row-oriented SQLite baseline:
///   signals(signal_id, module_id, signal_name, full_path, bit_width, rtl_file, rtl_line)
///   events(signal_id, t, val_u64, xz_u64, val_bin, xz_bin) with B-tree index (signal_id, t)
pub fn export_sqlite(
    waveform_path: &Path,
    slang_json_path: &Path,
    db_path: &Path,
) -> Result<SqliteIngestStats> {
    let t0 = Instant::now();
    if db_path.exists() {
        std::fs::remove_file(db_path)?;
    }
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let slang_map = parse_slang_ast_json(slang_json_path)?;
    let mut wave = simple::read(waveform_path)
        .with_context(|| format!("reading waveform {}", waveform_path.display()))?;
    let catalog = build_signal_catalog(wave.hierarchy(), &slang_map);
    let all_refs: Vec<_> = catalog.signals.iter().map(|s| s.wellen_ref).collect();
    wave.load_signals_multi_threaded(&all_refs);
    let time_table = wave.time_table();

    let mut conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = OFF;
         PRAGMA synchronous = OFF;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -131072;
         CREATE TABLE signals (
             signal_id INTEGER PRIMARY KEY,
             module_id INTEGER NOT NULL,
             signal_name TEXT NOT NULL,
             full_path TEXT NOT NULL,
             bit_width INTEGER NOT NULL,
             rtl_file TEXT,
             rtl_line INTEGER
         );
         CREATE TABLE events (
             signal_id INTEGER NOT NULL,
             t INTEGER NOT NULL,
             val_u64 INTEGER NOT NULL,
             xz_u64 INTEGER NOT NULL,
             val_bin BLOB,
             xz_bin BLOB
         );",
    )?;

    let mut total_events: u64 = 0;
    {
        let tx = conn.transaction()?;
        {
            let mut stmt_sig = tx.prepare(
                "INSERT INTO signals(signal_id, module_id, signal_name, full_path, bit_width, rtl_file, rtl_line)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for s in &catalog.signals {
                stmt_sig.execute(params![
                    s.signal_id as i64,
                    s.module_id as i64,
                    &s.signal_name,
                    &s.full_path,
                    s.bit_width as i64,
                    s.rtl_file.as_deref(),
                    s.rtl_line.map(|n| n as i64),
                ])?;
            }
        }
        {
            let mut stmt_ev = tx.prepare(
                "INSERT INTO events(signal_id, t, val_u64, xz_u64, val_bin, xz_bin)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for sig in &catalog.signals {
                if let Some(wsig) = wave.get_signal(sig.wellen_ref) {
                    let mut last_t: Option<u64> = None;
                    let mut pending: Option<(u64, BitVec4)> = None;
                    for (t_idx, val_ref) in wsig.iter_changes() {
                        let t = time_table[t_idx as usize];
                        let bv = match val_ref {
                            SignalValueRef::BitVec(bvr) => BitVec4::from_wellen(bvr, sig.bit_width),
                            _ => continue,
                        };
                        if last_t == Some(t) {
                            pending = Some((t, bv));
                        } else {
                            if let Some((pt, pbv)) = pending.take() {
                                stmt_ev.execute(params![
                                    sig.signal_id as i64,
                                    pt as i64,
                                    pbv.val_u64 as i64,
                                    pbv.xz_u64 as i64,
                                    pbv.val_bin.as_deref(),
                                    pbv.xz_bin.as_deref(),
                                ])?;
                                total_events += 1;
                            }
                            last_t = Some(t);
                            pending = Some((t, bv));
                        }
                    }
                    if let Some((pt, pbv)) = pending {
                        stmt_ev.execute(params![
                            sig.signal_id as i64,
                            pt as i64,
                            pbv.val_u64 as i64,
                            pbv.xz_u64 as i64,
                            pbv.val_bin.as_deref(),
                            pbv.xz_bin.as_deref(),
                        ])?;
                        total_events += 1;
                    }
                }
            }
        }
        tx.commit()?;
    }

    conn.execute_batch("CREATE INDEX idx_sig_t ON events(signal_id, t);")?;
    let db_bytes = std::fs::metadata(db_path)?.len();
    Ok(SqliteIngestStats {
        wall_ms: t0.elapsed().as_millis(),
        total_events,
        db_bytes,
    })
}
