use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use rusqlite::{Connection, OpenFlags, params, types::ValueRef};

use crate::{Command, table, tui};

#[derive(Args, Default)]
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

impl Filter {
    pub fn scope(&self) -> String {
        let mut parts = vec![
            self.uid
                .map_or_else(|| "All users".into(), |id| format!("UID {id}")),
        ];
        if let Some(days) = self.days {
            parts.push(format!("{days}d"));
        }
        if let Some(name) = &self.package {
            parts.push(name.replace(char::is_control, "?"));
        }
        parts.join(" / ")
    }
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Stats { exact: bool },
    History { limit: u32 },
    Unused,
    Status,
}

pub type Row = Vec<String>;

pub fn run(path: &Path, command: Command, tsv: bool) -> Result<()> {
    let db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).with_context(|| {
            format!(
                "open {} (is the service running and are you in the nix-usage group?)",
                path.display()
            )
        })?;
    let (view, filter) = match command {
        Command::Tui(filter) => {
            ensure!(
                !tsv && io::stdin().is_terminal() && io::stdout().is_terminal(),
                "interactive mode requires a terminal; use stats, history, unused or status for TSV"
            );
            return tui::run(&db, &filter);
        }
        Command::Stats { filter, exact } => (View::Stats { exact }, filter),
        Command::History { filter, limit } => (View::History { limit }, filter),
        Command::Unused(f) => (View::Unused, f),
        Command::Status => (View::Status, Filter::default()),
        Command::Daemon { .. } => unreachable!(),
    };
    if tsv || !io::stdout().is_terminal() {
        let mut out = io::stdout().lock();
        query(&db, view, &filter, true, |fields| {
            writeln!(out, "{}", fields.join("\t"))?;
            Ok(())
        })
    } else {
        table::print(view, &load(&db, view, &filter)?)
    }
}

pub fn load(db: &Connection, view: View, filter: &Filter) -> Result<Vec<Row>> {
    let mut records = Vec::new();
    query(db, view, filter, false, |row| {
        records.push(row);
        Ok(())
    })?;
    Ok(records)
}

pub fn browser_rows(db: &Connection, view: View, filter: &Filter) -> Result<Vec<Row>> {
    let mut rows = load(db, view, filter)?;
    if !matches!(view, View::Stats { exact: false }) || rows.is_empty() {
        return Ok(rows);
    }

    // Match logical packages across upgrades and symlink targets by exact path.
    // Join after counting: several modules may declare the same executable.
    let mut stats: HashMap<_, _> = rows
        .iter_mut()
        .map(|row| ((row[0].clone(), row[1].clone()), row))
        .collect();
    let mut stmt = db.prepare(
        "
        SELECT b.package, b.relative, i.source
        FROM binaries b JOIN (SELECT DISTINCT package, source FROM installed) i USING (package)
        UNION
        SELECT b.package, b.relative, i.source
        FROM installed i JOIN binaries b ON b.path = i.target
        ORDER BY 3",
    )?;
    let mut sources = stmt.query([])?;
    while let Some(source) = sources.next()? {
        let key = (source.get::<_, String>(0)?, source.get::<_, String>(1)?);
        if let Some(row) = stats.get_mut(&key) {
            row.push(source.get::<_, String>(2)?.replace(char::is_control, "?"));
        }
    }
    Ok(rows)
}

fn query(
    db: &Connection,
    view: View,
    f: &Filter,
    header: bool,
    mut emit: impl FnMut(Row) -> Result<()>,
) -> Result<()> {
    let (sql, extra) = match view {
        View::Stats { exact } => (STATS, Some(u32::from(exact))),
        View::History { limit } => (HISTORY, Some(limit)),
        View::Unused => (UNUSED, None),
        View::Status => (STATUS, None),
    };
    let mut stmt = db.prepare(sql)?;
    let columns = stmt.column_count();
    if header {
        emit(stmt.column_names().map(String::from).collect())?;
    }
    let mut rows = if view != View::Status {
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
        emit(fields)?;
    }
    Ok(())
}
