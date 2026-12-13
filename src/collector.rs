use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, ensure};
use bytemuck::{Pod, Zeroable};
use libbpf_rs::{MapCore, MapFlags, ObjectBuilder, RingBufferBuilder};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    flag,
};

use crate::db;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Event {
    boot_ns: u64,
    uid: u32,
    pid: u32,
    ppid: u32,
    parent: [u8; 16],
    length: u32,
    script: [u8; 512],
    path: [u8; 1024],
}

pub struct Launch {
    pub time_us: i64,
    pub uid: u32,
    pub pid: u32,
    pub ppid: u32,
    pub parent: String,
    pub image: String,
    pub script: String,
}

#[derive(Default)]
pub struct Losses {
    pub ring: AtomicU64,
    pub paths: AtomicU64,
    pub queue: AtomicU64,
    pub invalid: AtomicU64,
}

fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn decode(data: &[u8], epoch_us: i64) -> Option<Launch> {
    let e = bytemuck::try_from_bytes::<Event>(data).ok()?;
    let components = e.path.get(..e.length as usize)?.strip_suffix(&[0])?;
    let mut image = String::from("/nix/store");
    for part in components.rsplit(|&b| b == 0) {
        image.push('/');
        image.push_str(std::str::from_utf8(part).ok()?);
    }
    Some(Launch {
        time_us: epoch_us + (e.boot_ns / 1000) as i64,
        uid: e.uid,
        pid: e.pid,
        ppid: e.ppid,
        parent: text(&e.parent),
        image,
        script: text(&e.script),
    })
}

// Convert the kernel event's boot-relative timestamp, not the DB flush time.
fn boot_epoch_us() -> Result<i64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a valid writable timespec for the duration of the call.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as i64;
    Ok(now - ts.tv_sec * 1_000_000 - ts.tv_nsec / 1000)
}

fn enqueue(tx: &SyncSender<Launch>, launch: Launch, losses: &Losses) -> i32 {
    match tx.try_send(launch) {
        Ok(()) => 0,
        Err(TrySendError::Full(_)) => {
            losses.queue.fetch_add(1, Relaxed);
            0
        }
        Err(TrySendError::Disconnected(_)) => -libc::EPIPE,
    }
}

pub fn run(path: &Path, inventory: Option<&Path>) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [SIGINT, SIGTERM] {
        flag::register(sig, stop.clone())?;
    }
    let obj = ObjectBuilder::default()
        .open_memory(include_bytes!(concat!(env!("OUT_DIR"), "/exec.bpf.o")))?
        .load()
        .context("loading eBPF (check kernel BTF, CAP_BPF and CAP_PERFMON)")?;
    let state = obj
        .maps()
        .find(|m| m.name() == "state")
        .context("missing state map")?;
    let store = fs::metadata("/nix/store")?;
    // Kernel dev_t uses a different encoding from stat(2).
    let dev = (libc::major(store.dev()) << 20) | libc::minor(store.dev());
    state.update(
        &0u32.to_ne_bytes(),
        &store.ino().to_ne_bytes(),
        MapFlags::ANY,
    )?;
    state.update(
        &1u32.to_ne_bytes(),
        &u64::from(dev).to_ne_bytes(),
        MapFlags::ANY,
    )?;
    let counter = |key: u32| -> Result<u64> {
        let data = state
            .lookup(&key.to_ne_bytes(), MapFlags::ANY)?
            .context("missing counter")?;
        Ok(bytemuck::pod_read_unaligned(&data))
    };

    let writer = db::Writer::open(path, inventory)?;
    let losses = &Losses::default();
    let (tx, rx) = sync_channel(8192);
    let events = obj
        .maps()
        .find(|m| m.name() == "events")
        .context("missing event map")?;
    let epoch = &std::cell::Cell::new(boot_epoch_us()?);
    let mut builder = RingBufferBuilder::new();
    builder.add(&events, move |bytes| match decode(bytes, epoch.get()) {
        Some(launch) => enqueue(&tx, launch, losses),
        None => {
            losses.invalid.fetch_add(1, Relaxed);
            0
        }
    })?;
    let ring = builder.build()?;
    let link = obj
        .progs_mut()
        .next()
        .context("missing tracepoint")?
        .attach()?;
    eprintln!("Listening on sched_process_exec");

    thread::scope(|scope| {
        let worker = scope.spawn(|| writer.run(rx, losses));
        let collect = || -> Result<()> {
            let mut refresh = Instant::now();
            while !stop.load(Relaxed) && !worker.is_finished() {
                let rc = ring.poll_raw(Duration::from_millis(200));
                ensure!(
                    rc >= 0 || rc == -libc::EINTR,
                    "ring buffer poll failed: {rc}"
                );
                if refresh.elapsed() >= Duration::from_secs(1) {
                    epoch.set(boot_epoch_us()?);
                    losses.ring.store(counter(2)?, Relaxed);
                    losses.paths.store(counter(3)?, Relaxed);
                    refresh = Instant::now();
                }
            }
            drop(link);
            ring.consume()?;
            losses.ring.store(counter(2)?, Relaxed);
            losses.paths.store(counter(3)?, Relaxed);
            Ok(())
        };
        let result = collect();
        drop(ring);
        worker
            .join()
            .map_err(|_| anyhow!("database worker panicked"))??;
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_writer_drops_new_events_and_recovers() {
        let (tx, rx) = sync_channel(1);
        let losses = Losses::default();
        let mut raw = Event::zeroed();
        let components = b"rg\0bin\0hash-ripgrep-15.0\0";
        raw.path[..components.len()].copy_from_slice(components);
        raw.length = components.len() as u32;

        // Keep the reader idle until the producer has returned from a full queue.
        for n in 1..=3 {
            raw.boot_ns = n * 1000;
            let launch = decode(bytemuck::bytes_of(&raw), 1_000_000).unwrap();
            assert_eq!(enqueue(&tx, launch, &losses), 0);
            if n == 2 {
                let first = rx.try_recv().unwrap();
                assert_eq!(first.image, "/nix/store/hash-ripgrep-15.0/bin/rg");
                assert_eq!(first.time_us, 1_000_001);
            }
        }
        assert_eq!(rx.try_recv().unwrap().time_us, 1_000_003);
        assert_eq!(losses.queue.load(Relaxed), 1);
    }
}
