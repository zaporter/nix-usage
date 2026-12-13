# nix-usage

Find out which Nix store executables actually run, whether launched by a shell,
Rofi, an agent, a script, or a service. A system-wide eBPF collector records
successful execs in a local SQLite database. No shell integration or binary
wrapping is required.

![nix-usage shows the most-used tools, traces a ripgrep launch to xargs, and finds unused packages in demo/tools.nix](demo/nix-usage.gif)

## Try it without installing

From this checkout:

```sh
nix run . -- --help
nix build
nix flake check -L
```

The flake check boots a disposable NixOS VM (requires KVM). It loads the real
eBPF program and tests attribution, database permissions, persistence across
restarts, and launching processes while another writer holds the SQLite lock.
Nothing is attached to the host kernel by these commands.

## Install on NixOS

Add the flake input and include the module in the host's `modules` list:

```nix
{
  inputs.nixpkgs.url = "nixpkgs/nixos-26.11";
  inputs.nix-usage.url = "github:zaporter/nix-usage";
  inputs.nix-usage.inputs.nixpkgs.follows = "nixpkgs";

  outputs = { nixpkgs, nix-usage, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      modules = [
        ./configuration.nix
        nix-usage.nixosModules.default
        {
          services.nix-usage.enable = true;
          users.users.alice.extraGroups = [ "nix-usage" ];
        }
      ];
    };
  };
}
```

For local testing before publishing, use `git+file:///absolute/path/to/nix-usage`
instead of the GitHub URL. Commit the files locally before locking the input.
Update that pin with `nix flake update nix-usage` after subsequent commits.

Rebuild as usual, then log out and back in for group membership to take effect.
The module installs the CLI and runs `nix-usage.service` under a dedicated user
with `CAP_BPF` and `CAP_PERFMON`. Use a recent Linux kernel with BTF
(`/sys/kernel/btf/vmlinux`), BPF tracing and ring buffer support. The flake
targets x86_64-linux and aarch64-linux.

**Privacy:** the `nix-usage` group can read execution history for **all users**.
Leave out the group membership for administrator-only access. Records include
timestamps, executable paths, UID, PID, parent PID and parent process name.
Arguments, environment variables, working directories and shell history are not
collected.

## Reports

Run `nix-usage` with no arguments to open the Ratatui browser, or use
`nix-usage tui --uid "$(id -u)" --days 30` to start with filters.

| Keys | Action |
| --- | --- |
| `1`-`4`, Tab, left/right | Switch between Stats, History, Unused and Status |
| `j`/`k`, up/down, Page Up/Down, `g`/`G` | Move through rows |
| `/`, then Enter | Search the loaded rows, including full paths |
| Enter | Expand or collapse the selected row's details |
| `r` | Reload the current report |
| Esc, `q` | Back out of search or details, or quit |

History follows the latest 200 launches. History and Status refresh every
two seconds at the top of the list (marked `AUTO`); moving down, typing a
search or expanding details pauses this. Stats and Unused only reload on
request or when switching tabs. Status always covers the whole system.

For a single report that stays in your terminal scrollback:

```sh
systemctl status nix-usage
nix-usage status
nix-usage stats --uid "$(id -u)" --days 30
nix-usage stats --exact --package ripgrep
nix-usage history --package ripgrep --limit 20
nix-usage unused --days 90
```

Terminal reports use aligned columns and compact paths. On narrow terminals
some fields are shortened or hidden. Select a history row in the browser to
see the full paths. Piping or redirecting a report preserves the original
tab-separated output and full paths; `--tsv` forces it even on a terminal.
Set `NO_COLOR=1` to disable styling in single reports.

Timestamps are UTC. The default time range is all
recorded history. Use `--uid` to exclude services and build users, or omit it
to include all launches. `history` shows the latest 50 events by default.

- `stats` groups by package name and relative path across upgrades. `--exact`
  keeps each full store path separate. In the browser, select a Stats row to
  see **Declared in** and press Enter to expand multiple locations. These
  are current `environment.systemPackages` declarations, not necessarily
  the configuration in effect when the executable ran.
- `history` shows one row per successful exec. The image is the actual file
  opened by the kernel, including for symlinks and short-lived processes.
  For a recognized shebang script, the script and interpreter are shown on
  the same row and both receive usage credit in `stats`. An explicit
  `python file.py` only executes the interpreter. A wrapper that then calls
  `exec` produces a second event. The immediate parent name is the kernel's
  short `comm` label, not a reconstruction of the entire launch chain.
- `unused` compares history with the current `environment.systemPackages`
  inventory, including the declaring module. It skips packages without
  executables in `bin/` and recognizes symlinks to used binaries. Treat
  results as review candidates, not proof that a package is safe to remove.
  A tool used through a dev shell can also be counted as used. Shared
  libraries, shell builtins and already-running processes do not emit execs.
- `status` shows the ten most recent collection sessions, their last database
  updates, and loss counters. Collection starts when the probe attaches, not
  retroactively or at the very beginning of boot. Check coverage before
  interpreting an empty report. Use `journalctl -u nix-usage` for errors.

## Collection and storage

The CO-RE BPF program runs at `sched_process_exec`, after a successful exec.
It walks the opened file's dentries up to the store directory on the same
filesystem, identified by its kernel device and inode. This avoids looking up
short-lived processes in `/proc`. The walk is bounded (19 components, 1 KiB
buffer with space reserved for the next component); excessively deep, long
or non-UTF-8 paths can be missed. Store layouts with nested mounts or synthetic
device numbers may not match. Verify a known executable on a new host.
Script attribution is best effort: the kernel image must be in the store and
the original script path must be a short absolute store path or a recognized
system profile link. For outputs outside the inventory, package names are
inferred from store names.

The probe does bounded work on the exec path, **never database I/O**. It
reserves space in an 8 MiB kernel ring buffer without waiting for userspace.
The reader uses `try_send` into an 8,192-event queue. A separate writer thread
commits up to 512 rows per transaction, normally within 250 ms. Full buffers
drop events rather than slowing down the launching process. `ring_full`,
`path_errors` and `queue_full` report observed losses. Shutdown detaches the
probe and drains pending events. A crash or persistent storage failure can
lose uncommitted events and counters.

The database at `/var/lib/nix-usage/usage.db` uses SQLite WAL mode. The
collector retains individual timestamps indefinitely; disk use grows with
launch volume. Query the database read-only for custom reports, for example:

```sh
sqlite3 -readonly /var/lib/nix-usage/usage.db \
  'SELECT b.path, count(*), max(e.time_us)
   FROM executions e JOIN binaries b ON b.id = e.image
   GROUP BY b.id ORDER BY count(*) DESC LIMIT 20;'
```

## Development

Run `nix run .#demo` from the repository root to regenerate the README GIF.
It uses a disposable NixOS VM (KVM required) to run a sample workload and
collect real eBPF events. The recorder drives the TUI against that snapshot
in an isolated tmux session, never reading your host's execution history.

```sh
nix develop
cargo test --locked
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Cargo builds the Rust CLI and compiles the embedded BPF object with Clang.
The build does not require root or a copy of the build host's kernel BTF.
