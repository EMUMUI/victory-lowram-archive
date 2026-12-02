//! Give each of our threads a name the system can read.
//!
//! `std::thread::Builder::name` keeps the name inside Rust and never tells
//! Windows, so a profiler that walks the process's threads (the one this project
//! uses: `scripts/watch_threads.py`) can only report thread ids. With an id the
//! answer to "which thread is burning a core" is a number that changes between
//! runs and says nothing.
//!
//! Measured 2026-12-01: 8-10 cores at 100% while the GPU idled 22.6 of every
//! 32 ms, and the six busiest threads could only be named `tid25252:86%` and so
//! on. That is the one piece missing before deciding what to rewrite.
//!
//! Call `name_current("victory-submit")` at the top of a thread's body. It costs
//! one string allocation per thread, once.

/// Names the calling thread, for the system and so for any profiler.
///
/// Silently does nothing where the call is unavailable (before Windows 10 1607)
/// or fails: a thread that cannot be named is not a reason to stop.
pub fn name_current(name: &str) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetThreadDescription(thread: *mut core::ffi::c_void, description: *const u16) -> i32;
            fn GetCurrentThread() -> *mut core::ffi::c_void;
        }
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        wide.push(0);
        // SAFETY: a NUL-terminated UTF-16 string and the pseudo-handle for this
        // thread. The call copies the string.
        unsafe {
            let _ = SetThreadDescription(GetCurrentThread(), wide.as_ptr());
        }
    }
}

/// Names the calling thread after a value, like `victory-pipeline-3`.
pub fn name_current_with(prefix: &str, n: usize) {
    name_current(&format!("{prefix}-{n}"));
}
