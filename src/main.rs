use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod collector;
mod db;
mod report;
mod table;
mod tui;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[arg(long, global = true, default_value = "/var/lib/nix-usage/usage.db")]
    db: PathBuf,
    /// Print raw tab-separated reports, even on a terminal.
    #[arg(long, global = true)]
    tsv: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Browse all reports interactively (the default on a terminal).
    Tui(report::Filter),
    /// Collect system-wide successful execs (requires BPF and PERFMON capabilities).
    Daemon {
        #[arg(long)]
        inventory: Option<PathBuf>,
    },
    /// Counts and last use by package and relative executable path.
    Stats {
        #[command(flatten)]
        filter: report::Filter,
        /// Separate different store hashes instead of grouping across upgrades.
        #[arg(long)]
        exact: bool,
    },
    /// Recent individual launches including the immediate parent.
    History {
        #[command(flatten)]
        filter: report::Filter,
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Configured packages with binaries but no observed launches.
    Unused(report::Filter),
    /// Collection coverage, heartbeat, and dropped events.
    Status,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let command = cli
        .command
        .unwrap_or_else(|| Command::Tui(Default::default()));
    match command {
        Command::Daemon { inventory } => collector::run(&cli.db, inventory.as_deref()),
        command => report::run(&cli.db, command, cli.tsv),
    }
}
