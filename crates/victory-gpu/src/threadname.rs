//! Give each of our threads a name the system can read, and say its id where
//! the log can be joined to a profiler's per-thread numbers.
//!
//! `std::thread::Builder::name` keeps the name inside Rust and never tells
//! Windows, so a profiler that walks the process's threads (this project's
//! `scripts/watch_threads.py`) can only report thread ids. With an id, "which
//! thread is burning a core" is a number that changes between runs and says
//! nothing.
//!
//! Two mechanisms, because the first alone did not work:
//!
//! 1. `SetThreadDescription` - the documented way. Measured 2026-12-01:
//!    `GetThreadDescription` from an outside process returned `0x10000000` and
//!    an empty string for every thread, so this is kept but not relied on.
//! 2. **A log line carrying the thread id.** This is the one that works: every
//!    thread says `thread started name=... tid=...` once, and the profiler's
//!    `tid` column can then be read against the log by eye or by grep. No API
//!    that can be refused, nothing to be wrong about.
//!
//! Measured 2026-12-01 with mechanism 1 only: 8-10 cores at 100% while the GPU
//! idled 22.6 of every 32 ms, and the six busiest threads could only be named
//! `tid25252:86%` and so on. That is what mechanism 2 exists to fix.

/// Names the calling thread, and says its id in the log.
///
/// Call this as the first statement of a thread's body.
pub fn name_current(name: &str) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetThreadDescription(thread: *mut core::ffi::c_void, description: *const u16) -> i32;
            fn GetCurrentThread() -> *mut core::ffi::c_void;
            fn GetCurrentThreadId() -> u32;
        }
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        wide.push(0);
        // SAFETY: a NUL-terminated UTF-16 string and the pseudo-handle for this
        // thread; the call copies the string.
        let accepted = unsafe { SetThreadDescription(GetCurrentThread(), wide.as_ptr()) };
        // SAFETY: a plain query of our own thread.
        let tid = unsafe { GetCurrentThreadId() };
        // Said at info level so it is in every diagnostic run: this line is the
        // join between the profiler's numbers and a name.
        tracing::info!(
            thread = name,
            tid,
            description_accepted = accepted,
            "thread started"
        );
    }
    #[cfg(not(windows))]
    {
        let _ = name;
    }
}

/// Names the calling thread after a number, like `victory-pipelines-3`.
pub fn name_current_with(prefix: &str, n: usize) {
    name_current(&format!("{prefix}-{n}"));
}
