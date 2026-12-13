use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        atomic::Ordering::Relaxed,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Deserialize;

use crate::collector::{Launch, Losses};

#[derive(Deserialize)]
struct Package {
    name: String,
    path: String,
    source: String,
}

#[derive(Default)]
struct Inventory {
    names: HashMap<String, String>,
    aliases: HashMap<String, String>,
}

impl Inventory {
    fn load(tx: &Transaction, file: &Path) -> Result<Self> {
        let packages: Vec<Package> = serde_json::from_reader(fs::File::open(file)?)?;
        let mut inventory = Self::default();
        tx.execute("DELETE FROM installed", [])?;
        for pkg in packages {
            inventory.names.insert(pkg.path.clone(), pkg.name.clone());
            let dir = Path::new(&pkg.path).join("bin");
            if !dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let Ok(metadata) = fs::metadata(entry.path()) else {
                    continue;
                };
                if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
                let target = entry.path().canonicalize()?.to_string_lossy().into_owned();
                inventory
                    .aliases
                    .insert(entry.path().to_string_lossy().into_owned(), target.clone());
                tx.execute(
                    "INSERT OR IGNORE INTO installed VALUES (?1, ?2, ?3)",
                    params![pkg.name, pkg.source, target],
                )?;
            }
        }
        // Only resolve trusted profile links at startup, never arbitrary paths
        // supplied by a process during an exec.
        if let Ok(entries) = fs::read_dir("/run/current-system/sw/bin") {
            for entry in entries.flatten() {
                if let Ok(target) = entry.path().canonicalize() {
                    inventory.aliases.insert(
                        entry.path().to_string_lossy().into_owned(),
                        target.to_string_lossy().into_owned(),
                    );
                }
            }
        }
        Ok(inventory)
    }

    fn binary(&self, tx: &Transaction, path: &str) -> Result<i64> {
        if let Some(id) = tx
            .prepare_cached("SELECT id FROM binaries WHERE path = ?")?
            .query_row([path], |row| row.get(0))
            .optional()?
        {
            return Ok(id);
        }
        let tail = path
            .strip_prefix("/nix/store/")
            .context("not a store path")?;
        let (output, relative) = tail.split_once('/').unwrap_or((tail, ""));
        let root = &path[.."/nix/store/".len() + output.len()];
        let name = self.names.get(root).map(String::as_str).unwrap_or_else(|| {
            // Nix's parseDrvName convention: first dash followed by a non-letter.
            let drv = output.split_once('-').map_or(output, |(_, name)| name);
            let end = drv
                .as_bytes()
                .windows(2)
                .position(|pair| pair[0] == b'-' && !pair[1].is_ascii_alphabetic());
            &drv[..end.unwrap_or(drv.len())]
        });
        tx.execute(
            "INSERT INTO binaries(path, package, relative) VALUES (?, ?, ?)",
            params![path, name, relative],
        )?;
        Ok(tx.last_insert_rowid())
    }
}

pub struct Writer {
    db: Connection,
    inventory: Inventory,
    session: i64,
}

impl Writer {
    pub fn open(path: &Path, inventory: Option<&Path>) -> Result<Self> {
        let mut db = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        db.busy_timeout(Duration::from_secs(30))?;
        db.execute_batch(include_str!("schema.sql"))?;
        let tx = db.transaction()?;
        let inventory = match inventory {
            Some(file) => Inventory::load(&tx, file)?,
            None => Inventory::default(),
        };
        tx.execute(
            "INSERT INTO sessions(started, heartbeat) VALUES (unixepoch(), unixepoch())",
            [],
        )?;
        let session = tx.last_insert_rowid();
        tx.commit()?;
        Ok(Self {
            db,
            inventory,
            session,
        })
    }

    pub fn run(mut self, rx: Receiver<Launch>, losses: &Losses) -> Result<()> {
        let mut batch = Vec::with_capacity(512);
        let mut heartbeat = Instant::now();
        loop {
            let deadline = Instant::now() + Duration::from_millis(250);
            let mut closed = false;
            while batch.len() < 512 {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(event) => batch.push(event),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
            if !batch.is_empty() || closed || heartbeat.elapsed() >= Duration::from_secs(5) {
                self.flush(&batch, losses)?;
                batch.clear();
                heartbeat = Instant::now();
            }
            if closed {
                return Ok(());
            }
        }
    }

    fn flush(&mut self, batch: &[Launch], losses: &Losses) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut insert = tx.prepare("INSERT INTO executions VALUES (?, ?, ?, ?, ?, ?, ?)")?;
        for event in batch {
            let image = self.inventory.binary(&tx, &event.image)?;
            let script = self
                .inventory
                .aliases
                .get(&event.script)
                .unwrap_or(&event.script);
            let script = if script.starts_with("/nix/store/")
                && script != &event.image
                && !script.split('/').any(|p| p == "..")
            {
                Some(self.inventory.binary(&tx, script)?)
            } else {
                None
            };
            insert.execute(params![
                event.time_us,
                image,
                script,
                event.uid,
                event.pid,
                event.ppid,
                event.parent
            ])?;
        }
        drop(insert);
        tx.execute("UPDATE sessions SET heartbeat=unixepoch(), ring_full=?, path_errors=?, queue_full=? WHERE id=?",
            params![
                losses.ring.load(Relaxed) as i64,
                (losses.paths.load(Relaxed) + losses.invalid.load(Relaxed)) as i64,
                losses.queue.load(Relaxed) as i64,
                self.session
            ])?;
        tx.commit()?;
        Ok(())
    }
}
