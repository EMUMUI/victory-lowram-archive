//! `VICTORY_MAP_RATE_MB_PER_S`: how fast the title may map pages into its
//! views, and so how fast the largest category in the memory map can grow.
//!
//! Why here: measured 2026-11-30 with `VICTORY_ALLOC_LOG=1`
//! (`run-20261130-233343`), the world load is almost entirely
//! `XMemMapPhysicalPages`, **64 KiB at a time**, at 3,500 to 57,600 asks per ten
//! seconds. The page views grow from 863 MB to 13 GB that way, which is the
//! largest single category in the process and what the burst is made of.
//!
//! ## Sleeping does not work, and this was measured
//!
//! The first version slept until a token bucket allowed the call through, and it
//! deadlocked the title at frame 0 with `stuck=true` (two runs,
//! `run-20261130-234450` and `-234657`, private stuck at 5.73 GB with the control
//! run reaching 18.77 GB). A sleeping `XMemMapPhysicalPages` holds the title's
//! loading thread, and the title has a 30 s wait that ends in a deliberate fault
//! (`+0x2215c35`). Sleeping also never reported anything, because each individual
//! sleep was under the reporting threshold while the sum was a stall.
//!
//! So this **refuses** instead: a call over the rate returns "no" at once, and
//! the title retries (its own load loop already handles a failed ask - that is
//! what the 30 s wait is for). Nothing is held, nothing blocks.
//!
//! Off by default: unset means no throttling at all, one relaxed load per call.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Instant;

/// The rate in bytes per second, or 0 when unset (no throttling).
fn rate() -> u64 {
    static RATE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *RATE.get_or_init(|| {
        std::env::var("VICTORY_MAP_RATE_MB_PER_S")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
            << 20
    })
}

/// The bucket's size in bytes: how much may go through instantly before the
/// rate applies (`VICTORY_MAP_RATE_BURST_MB`, default 64).
fn burst() -> u64 {
    static BURST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BURST.get_or_init(|| {
        std::env::var("VICTORY_MAP_RATE_BURST_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(64)
            << 20
    })
}

struct Bucket {
    at: Instant,
    left: i64,
}

fn bucket() -> &'static Mutex<Bucket> {
    static B: std::sync::OnceLock<Mutex<Bucket>> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        Mutex::new(Bucket {
            at: Instant::now(),
            left: burst() as i64,
        })
    })
}

/// Whether `bytes` may be mapped now. `true` always when the switch is off.
///
/// Refuses rather than waits: see the module comment for the two runs that
/// showed sleeping deadlocks the title instead of pacing it.
pub fn allow(bytes: usize) -> bool {
    let rate = rate();
    if rate == 0 || bytes == 0 {
        return true;
    }
    // A single ask bigger than the bucket can never be let through - the bucket
    // would have to fill past its own size - so refusing it kills the load
    // instead of pacing it. Measured 2026-12-01 (`run-20261201-000253`): one ask
    // of 100 MB was refused, and the process was gone within the same second;
    // its loader has no retry for a null.
    if bytes as u64 > burst() {
        return true;
    }
    let most = burst() as i64;
    let mut b = bucket().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let earned = (now.duration_since(b.at).as_micros() as i64) * (rate as i64) / 1_000_000;
    b.left = (b.left + earned).min(most);
    b.at = now;
    if b.left >= bytes as i64 {
        b.left -= bytes as i64;
        true
    } else {
        static REFUSED: [AtomicU64; 2] =
            [const { AtomicU64::new(0) }; 2];
        let n = REFUSED[0].fetch_add(1, Relaxed) + 1;
        REFUSED[1].fetch_add(bytes as u64, Relaxed);
        if n == 1 || n.is_multiple_of(2000) {
            tracing::info!(
                bytes,
                rate_mb = rate >> 20,
                refused_times = n,
                refused_mb = REFUSED[1].load(Relaxed) >> 20,
                "a page mapping refused by VICTORY_MAP_RATE_MB_PER_S (the title retries)"
            );
        }
        false
    }
}
