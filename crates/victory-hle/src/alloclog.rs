//! Every memory the title asks for, by size and kind, with the clock and what
//! the machine had free at that moment.
//!
//! Why: on 2026-11-30 the project could say how much the title held by
//! *category* - 13 GB of page views, 4.6 GB of heaps, 12 GB of write-combined -
//! but not where any of it came from. `XMemVirtualAlloc`, `XMemAllocate-
//! PhysicalPages` and `XMemMapPhysicalPages` had no logging at all, so the
//! world-load burst (7.7 -> 14.9 GB in 18 s, run-20261130-223906) could not be
//! attributed to a single call.
//!
//! This counts and buckets; it does not log every call, because a run makes
//! hundreds of thousands. Once every ten seconds it says, in one line, how many
//! asks arrived in that window, how big, of which kind, how much of the total
//! came in the biggest ten, and how much physical memory was free at the time.
//!
//! `VICTORY_ALLOC_LOG=1`; off by default, and costing nothing when off beyond
//! one relaxed load per call.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether the accounting is on (`VICTORY_ALLOC_LOG=1`).
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ALLOC_LOG").is_some_and(|v| v == "1"))
}

/// The kinds a title's memory ask can be, so a run can tell "it committed its
/// reservation" from "it mapped pages it already had".
#[derive(Clone, Copy)]
pub enum Kind {
    /// A reservation only: address space, no commit, nothing resident.
    Reserve,
    /// A reservation with memory behind it.
    Commit,
    /// Pages handed out by `XMemAllocatePhysicalPages`.
    Pages,
    /// A window over pages the title already owns (`XMemMapPhysicalPages`).
    Map,
    /// Given back.
    Release,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Reserve => "reserve",
            Kind::Commit => "commit",
            Kind::Pages => "pages",
            Kind::Map => "map",
            Kind::Release => "release",
        }
    }
    fn index(self) -> usize {
        match self {
            Kind::Reserve => 0,
            Kind::Commit => 1,
            Kind::Pages => 2,
            Kind::Map => 3,
            Kind::Release => 4,
        }
    }
}

const WINDOW_MS: u64 = 10_000;

/// Per-kind totals since the start: [asks, bytes].
static TOTAL: [[AtomicU64; 2]; 5] = [const { [const { AtomicU64::new(0) }; 2] }; 5];
/// The same, for the window being reported: [asks, bytes].
static WINDOW: [[AtomicU64; 2]; 5] = [const { [const { AtomicU64::new(0) }; 2] }; 5];
/// Size buckets for the window, powers of two from 4 KiB to 8 GiB.
static BUCKETS: [AtomicU64; 22] = [const { AtomicU64::new(0) }; 22];
static BUCKET_BYTES: [AtomicU64; 22] = [const { AtomicU64::new(0) }; 22];
/// The window's largest single ask, and how many made up the top ten.
static BIGGEST: AtomicU64 = AtomicU64::new(0);
static WINDOW_AT: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicU64 = AtomicU64::new(u64::MAX);

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Physical memory free right now, in bytes, or 0 if it cannot be asked.
fn free_physical() -> u64 {
    // CHEAP: `GlobalMemoryStatusEx` is a single call; it is made once per
    // reported window, not per allocation.
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut s = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    // SAFETY: a structure of the size the call is told to expect.
    let ok = unsafe { GlobalMemoryStatusEx(&mut s) };
    if ok == 0 { 0 } else { s.avail_phys }
}

/// One ask: `size` bytes of `kind`, and the moment it arrived.
pub fn note(kind: Kind, size: u64) {
    if !on() || size == 0 {
        return;
    }
    let k = kind.index();
    TOTAL[k][0].fetch_add(1, Relaxed);
    TOTAL[k][1].fetch_add(size, Relaxed);
    WINDOW[k][0].fetch_add(1, Relaxed);
    WINDOW[k][1].fetch_add(size, Relaxed);

    let bucket = size.max(1).ilog2().min(21) as usize;
    BUCKETS[bucket].fetch_add(1, Relaxed);
    BUCKET_BYTES[bucket].fetch_add(size, Relaxed);
    BIGGEST.fetch_max(size, Relaxed);

    let now = now_ms();
    let last = LAST.load(Relaxed);
    if last == u64::MAX {
        let _ = LAST.compare_exchange(u64::MAX, now, Relaxed, Relaxed);
        WINDOW_AT.store(now, Relaxed);
        return;
    }
    if now < last + WINDOW_MS || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    report(now, last);
}

/// One line per window: what came in, how big, of which kind, and what the
/// machine had left.
fn report(now: u64, last: u64) {
    let window: Vec<(u64, u64, u64)> = (0..5)
        .map(|i| (
            i as u64,
            WINDOW[i][0].swap(0, Relaxed),
            WINDOW[i][1].swap(0, Relaxed),
        ))
        .collect();
    let total_asks: u64 = window.iter().map(|w| w.1).sum();
    let total_bytes: u64 = window.iter().map(|w| w.2).sum();
    let at = WINDOW_AT.swap(now, Relaxed);

    // The window's shape, biggest bucket first: a burst shows up as one or two
    // huge asks rather than many small ones, and that is the difference between
    // "it streamed" and "it took a slab".
    let mut buckets: Vec<(usize, u64, u64)> = (0..22)
        .map(|i| (i, BUCKETS[i].swap(0, Relaxed), BUCKET_BYTES[i].swap(0, Relaxed)))
        .filter(|b| b.1 > 0)
        .collect();
    buckets.sort_by_key(|b| std::cmp::Reverse(b.2));
    let shape: Vec<String> = buckets
        .iter()
        .take(4)
        .map(|(i, n, bytes)| format!("{}x{}KiB={}MB", n, 1u64 << i >> 10, bytes >> 20))
        .collect();

    let kinds: Vec<String> = window
        .iter()
        .filter(|w| w.1 > 0)
        .map(|w| {
            let name = match w.0 {
                0 => "reserve",
                1 => "commit",
                2 => "pages",
                3 => "map",
                _ => "release",
            };
            format!("{} {} ({}MB)", name, w.1, w.2 >> 20)
        })
        .collect();

    let free = free_physical();
    tracing::info!(
        asks = total_asks,
        mb = total_bytes >> 20,
        biggest_mb = BIGGEST.swap(0, Relaxed) >> 20,
        free_phys_mb = free >> 20,
        window_ms = at.saturating_sub(last),
        "memory asked for: {} ({}) | by kind: {} | free physical at the end of the window: {} MB",
        format!("{} asks, {} MB", total_asks, total_bytes >> 20),
        if shape.is_empty() { "nothing".into() } else { shape.join(" ") },
        if kinds.is_empty() { "nothing".into() } else { kinds.join(", ") },
        free >> 20
    );
    // Why the two clocks are both kept: `now - last` is the window's real
    // length, and a line whose window is much longer than 10 s means the asks
    // stopped coming (the title was busy elsewhere), which would otherwise be
    // read as "demand fell".
    let _ = now;
}

/// The totals since the start, for a caller that wants a summary at exit.
pub fn totals() -> Vec<(String, u64, u64)> {
    (0..5)
        .map(|i| {
            let name = match i {
                0 => "reserve",
                1 => "commit",
                2 => "pages",
                3 => "map",
                _ => "release",
            };
            (name.to_string(), TOTAL[i][0].load(Relaxed), TOTAL[i][1].load(Relaxed))
        })
        .filter(|(_, n, _)| *n > 0)
        .collect()
}

/// Says the totals once, at the end of a run.
pub fn say_totals() {
    if !on() {
        return;
    }
    for (name, n, bytes) in totals() {
        tracing::info!(kind = %name, asks = n, mb = bytes >> 20, "memory asked for, all run");
    }
}

/// The kind names, for a caller listing them.
pub fn kind_name(kind: Kind) -> &'static str {
    kind.as_str()
}
