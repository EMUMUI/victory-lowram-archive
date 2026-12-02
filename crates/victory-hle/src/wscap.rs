//! Caps this process's working set, so Windows pages out what is cold instead
//! of letting every page of the title's pool sit in physical memory.
//!
//! Why this exists. A console title does not free its own memory: measured over
//! a whole run, `XMemFreePhysicalPages` is called **0 times** while
//! `XMemMapPhysicalPages` is called 148,811 times, and the pool's physical page
//! count sits still at 113,446 pages (6.9 GB) while the number of addresses
//! those pages are shown at climbs past 128,000. The title also never asks how
//! much memory it uses - `XMemGetWorkingSetStatistics` is exported and called
//! **0 times** - so nothing in the title can decide to release anything.
//!
//! On the console it does not have to: the kernel owns a fixed 13.5 GB and pages
//! physical pages in and out behind the title's back. That is the release the
//! port is missing, and it is not a filter the title can trip - it is the memory
//! manager. This machine has 31.6 GB, so Windows has no reason to trim anything
//! and every page stays resident: the working set is allowed to reach a size no
//! console title could ever have. Capping it puts the trimming back.
//!
//! `VICTORY_WS_CAP_MB=<n>` caps the process's working set at `n` MiB (hard
//! maximum, so the memory manager trims to stay under it rather than merely
//! preferring to). Unset or 0: nothing happens, exactly as before.

/// Caps the working set at `VICTORY_WS_CAP_MB`, if set. Idempotent; safe to call
/// more than once. Windows may raise the cap again on its own, so the cap is
/// re-applied from a thread of its own every few seconds.
#[cfg(windows)]
pub fn start_working_set_cap() {
    use std::sync::Once;
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let Some(cap_mb) = std::env::var("VICTORY_WS_CAP_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|mb| *mb > 0)
        else {
            return;
        };
        // A minimum well under the maximum: the minimum is the size the manager
        // is told to keep, and setting it to the cap as well would make it trim
        // everything above a moving target rather than holding a working set.
        let max = (cap_mb as usize) << 20;
        let min = max / 4;
        let applied = apply(min, max);
        tracing::info!(
            cap_mb,
            applied,
            "working set capped: cold pages of the title's pool will be paged out"
        );
        let spawned = std::thread::Builder::new().name("victory-ws-cap".into()).spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                apply(min, max);
            }
        });
        let _ = spawned;
    });
}

/// Non-Windows builds have nothing to cap.
#[cfg(not(windows))]
pub fn start_working_set_cap() {}

/// Sets the process's working set bounds. The hard maximum is what makes the
/// memory manager trim; without it the figures are advisory and are ignored
/// under no pressure, which is exactly the state this machine is in.
#[cfg(windows)]
fn apply(min: usize, max: usize) -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // `QUOTA_LIMITS_HARDWS_MAX_ENABLE`: make the maximum a hard limit.
    const HARDWS_MAX_ENABLE: u32 = 0x0000_0004;
    // SAFETY: our own process handle, plain numbers, no memory is read or
    // written through any pointer.
    let ok = unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), min, max, HARDWS_MAX_ENABLE) };
    ok != 0
}

/// `SetProcessWorkingSetSizeEx` is not in the `windows-sys` feature set this
/// crate asks for, so it is declared here: kernel32 is linked by every Windows
/// binary, and the signature is the documented one.
#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetProcessWorkingSetSizeEx(
        process: *mut core::ffi::c_void,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        flags: u32,
    ) -> i32;
}

/// Registers what each thread was last calling, for the heartbeat to print
/// when frames stop. Forwards to the GPU side, which owns the heartbeat.
pub fn set_call_dump(f: fn() -> Vec<String>) {
    victory_gpu::set_call_dump(f);
}
