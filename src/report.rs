use std::path::Path;

use anyhow::{Context, Result};
use clap::Args;
use rusqlite::{Connection, OpenFlags, params, types::ValueRef};

use crate::Command;

#[derive(Args)]
pub struct Filter {
    /// Only launches by this numeric user ID.
    #[arg(long)]
    uid: Option<u32>,
    /// Restrict to the last N 24-hour periods (default: all history).
    #[arg(long)]
    days: Option<u32>,
    /// Exact logical package name.
    #[arg(long)]
    package: Option<String>,
}

const STATS: &str = "
    SELECT package, CASE WHEN ?4 THEN path ELSE relative END AS executable, count(*) AS launches,
           datetime(max(time_us)/1000000, 'unixepoch') AS last_utc
    FROM uses JOIN binaries b ON b.id = binary
    WHERE time_us >= ?1 AND (?2 IS NULL OR uid = ?2) AND (?3 IS NULL OR package = ?3)
    GROUP BY package, executable ORDER BY launches DESC, package, executable";

const HISTORY: &str = "
    SELECT strftime('%Y-%m-%d %H:%M:%f', time_us/1000000.0, 'unixepoch') AS utc,
           uid, pid, ppid, parent, b.path AS image, s.path AS script
    FROM executions JOIN binaries b ON b.id = image LEFT JOIN binaries s ON s.id = script
    WHERE time_us >= ?1 AND (?2 IS NULL OR uid = ?2)
          AND (?3 IS NULL OR b.package = ?3 OR s.package = ?3)
    ORDER BY time_us DESC LIMIT ?4";

const UNUSED: &str = "
    WITH seen AS MATERIALIZED (
        SELECT DISTINCT b.package, b.path FROM uses JOIN binaries b ON b.id = binary
        WHERE time_us >= ?1 AND (?2 IS NULL OR uid = ?2)
    )
    SELECT DISTINCT i.package, i.source FROM installed i
    WHERE (?3 IS NULL OR i.package = ?3)
      AND i.package NOT IN (SELECT package FROM seen)
      AND i.package NOT IN (SELECT package FROM installed WHERE target IN (SELECT path FROM seen))
    ORDER BY i.package, i.source";

const STATUS: &str = "
    SELECT datetime(started,'unixepoch') AS started_utc, datetime(heartbeat,'unixepoch') AS last_write_utc,
           ring_full, path_errors, queue_full FROM sessions ORDER BY id DESC LIMIT 10";

pub fn run(path: &Path, command: Command) -> Result<()> {
    let db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).with_context(|| {
            format!(
                "open {} (is the service running and are you in the nix-usage group?)",
                path.display()
            )
        })?;
    let (sql, filter, extra) = match command {
        Command::Stats { filter, exact } => (STATS, Some(filter), Some(u32::from(exact))),
        Command::History { filter, limit } => (HISTORY, Some(filter), Some(limit)),
        Command::Unused(f) => (UNUSED, Some(f), None),
        Command::Status => (STATUS, None, None),
        Command::Daemon { .. } => unreachable!(),
    };
    let mut stmt = db.prepare(sql)?;
    let columns = stmt.column_count();
    println!("{}", stmt.column_names().collect::<Vec<_>>().join("\t"));
    let mut rows = if let Some(f) = filter {
        let since = f.days.map_or(0, |days| {
            let now = std::time::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_secs();
            now.saturating_sub(u64::from(days) * 86400) as i64 * 1_000_000
        });
        match extra {
            Some(n) => stmt.query(params![since, f.uid, f.package, n])?,
            None => stmt.query(params![since, f.uid, f.package])?,
        }
    } else {
        stmt.query([])?
    };
    while let Some(row) = rows.next()? {
        let mut fields = Vec::with_capacity(columns);
        for i in 0..columns {
            fields.push(match row.get_ref(i)? {
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Text(s) => String::from_utf8_lossy(s).replace(char::is_control, "?"),
                _ => "-".into(),
            });
        }
        println!("{}", fields.join("\t"));
    }
    Ok(())
}
