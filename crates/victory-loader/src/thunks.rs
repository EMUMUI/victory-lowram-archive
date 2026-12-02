//! Stubs for imports nobody implements yet.
//!
//! Each unresolved import gets 32 bytes of generated code:
//!
//! ```text
//! mov rcx, <&'static ImportSite>   ; 48 B9 imm64
//! mov rax, <unimplemented_import>  ; 48 B8 imm64
//! jmp rax                          ; FF E0
//! ```
//!
//! The jump keeps the title's return address on the stack, so the handler
//! returns straight to the caller. Bring-up then shows exactly which API to
//! implement next, rather than failing at load time.

use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, bail};
use windows_sys::Win32::System::Diagnostics::Debug::{
    DebugBreak, FlushInstructionCache, IsDebuggerPresent,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// What an unimplemented import does when called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnimplementedPolicy {
    /// Log, break into an attached debugger, then abort. The default:
    /// silently continuing usually crashes later and further from the cause.
    #[default]
    Trap,
    /// Log once per import and return 0. Useful to push through bring-up.
    ReturnZero,
}

/// Identifies one unresolved import. Leaked: lives as long as the process.
#[derive(Debug)]
pub struct ImportSite {
    pub dll: String,
    pub symbol: String,
    pub policy: UnimplementedPolicy,
    pub calls: AtomicU64,
}

/// One HLE call that a tracing thunk let through, for the crash report:
/// what was called, and when (microseconds since the first call).
#[derive(Clone, Copy)]
pub struct Call {
    pub symbol: &'static str,
    pub at: u64,
    /// The thread it was made on. Without it the log is one stream for the
    /// whole process and says nothing about the thread that stopped
    /// presenting: the audio thread alone made 4,096 calls in 1.9 s and filled
    /// the whole ring (measured 2026-12-02).
    pub thread: u32,
}

/// The most calls kept. A crash is in the ones just before it, and a
/// buffer of these is a few hundred kilobytes.
/// The most calls kept, all threads together. Larger than it was (4,096) so
/// that a chatty thread - the audio one polls every 10 ms - cannot push every
/// other thread's history out of it.
const MOST_CALLS: usize = 65536;

static CALLS: std::sync::Mutex<std::collections::VecDeque<Call>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
static CALL_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_us() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// Whether HLE calls are traced (`VICTORY_CALL_LOG=1`): every import gets a
/// thunk that notes it and jumps to what implements it.
pub fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CALL_LOG").is_some_and(|v| v == "1"))
}

/// What a tracing thunk calls: notes `site` and returns.
///
/// The thunk has already saved the four argument registers (and made room
/// for the shadow space), so this runs with a normal call frame; the thunk
/// restores everything and jumps to the implementation afterwards.
extern "system" fn traced(site: &'static ImportSite) {
    CALL_COUNT.fetch_add(1, Ordering::Relaxed);
    let at = now_us();
    let mut calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    if calls.len() >= MOST_CALLS {
        calls.pop_front();
    }
    // SAFETY: a plain query, no pointers.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    calls.push_back(Call {
        symbol: site.symbol.as_str(),
        at,
        thread,
    });
}

/// The calls noted, oldest first, and how many were made in all.
pub fn recent_calls() -> (Vec<Call>, u64) {
    let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    (calls.iter().copied().collect(), CALL_COUNT.load(Ordering::Relaxed))
}

/// The last `count` calls as `"symbol at N us"`, oldest first, for a crash
/// report: what the title was asking for just before it died.
pub fn describe_recent(count: usize) -> Vec<String> {
    // `try_lock`: a crash can happen inside a traced call, with this lock
    // held by the thread that is now dying. Losing the list is better than
    // hanging inside the handler.
    let Ok(calls) = CALLS.try_lock() else {
        return vec!["    (the call log is held by the thread that faulted)".to_owned()];
    };
    let skip = calls.len().saturating_sub(count);
    calls
        .iter()
        .skip(skip)
        .map(|c| format!("    {} us {}", c.at, c.symbol))
        .collect()
}

/// The last `each` calls of every thread that is in the log, the thread that
/// called most recently first: what each thread was asking for when the
/// process stopped making progress.
///
/// Why a per-thread view at all: [`describe_recent`] shows one stream for the
/// whole process, so the thread that calls most often fills it. Measured
/// 2026-12-02: of the last 30 entries, all 30 were the audio thread's, in
/// 140 ms, while nothing was drawing - the thread that had stopped was not in
/// the list at all.
pub fn describe_by_thread(each: usize) -> Vec<String> {
    // `try_lock`, as `describe_recent`: a crash can happen inside a traced
    // call, with this lock held by the thread that is now dying.
    let Ok(calls) = CALLS.try_lock() else {
        return vec!["    (the call log is held by the thread that faulted)".to_owned()];
    };
    // Two passes over the ring, no sorting and no second structure: the first
    // finds which threads are there and when each last called, the second
    // prints each thread's tail. (An earlier version rebuilt the ring into a
    // map and crashed this process at `victory.exe+0x16a950`; this one only
    // reads.)
    let mut seen: Vec<(u32, u64)> = Vec::new();
    for c in calls.iter() {
        match seen.iter_mut().find(|(t, _)| *t == c.thread) {
            Some(slot) => slot.1 = c.at,
            None => seen.push((c.thread, c.at)),
        }
    }
    // The one that called last, first.
    for i in 1..seen.len() {
        let mut j = i;
        while j > 0 && seen[j].1 > seen[j - 1].1 {
            seen.swap(j, j - 1);
            j -= 1;
        }
    }
    let mut out: Vec<String> = Vec::new();
    for (thread, last) in seen {
        let mut mine: Vec<(&'static str, u64)> = Vec::new();
        for c in calls.iter() {
            if c.thread == thread {
                mine.push((c.symbol, c.at));
            }
        }
        let first = mine.first().map(|(_, at)| *at).unwrap_or(last);
        out.push(format!(
            "  thread {thread}: {} calls in the log, last {} us (span {} ms), the last {each} of them:",
            mine.len(),
            last,
            last.saturating_sub(first) / 1000
        ));
        let skip = mine.len().saturating_sub(each);
        for (symbol, at) in mine.iter().skip(skip) {
            out.push(format!("    {} us {}", at, symbol));
        }
    }
    out
}

/// How many calls have been noted, and how many hang on to the log right
/// now: says whether the tracing stubs are doing anything at all.
pub fn note_census() -> (u64, bool) {
    (CALL_COUNT.load(Ordering::Relaxed), CALLS.try_lock().is_ok())
}

/// The symbols called since `from us`, most frequent first: which calls a
/// phase of the run leaned on.
pub fn census(from: u64) -> Vec<(String, u64)> {
    let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    let mut counts: std::collections::HashMap<&'static str, u64> = std::collections::HashMap::new();
    for c in calls.iter().filter(|c| c.at >= from) {
        *counts.entry(c.symbol).or_insert(0) += 1;
    }
    let mut out: Vec<(String, u64)> = counts.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

static UNIMPLEMENTED_CALLS: AtomicU64 = AtomicU64::new(0);

/// Total number of calls that reached an unimplemented-import stub.
pub fn unimplemented_call_count() -> u64 {
    UNIMPLEMENTED_CALLS.load(Ordering::Relaxed)
}

extern "system" fn unimplemented_import(site: &'static ImportSite) -> u64 {
    UNIMPLEMENTED_CALLS.fetch_add(1, Ordering::Relaxed);
    let previous = site.calls.fetch_add(1, Ordering::Relaxed);
    match site.policy {
        UnimplementedPolicy::ReturnZero => {
            if previous == 0 {
                tracing::warn!(dll = %site.dll, symbol = %site.symbol, "unimplemented import called, returning 0");
            }
            0
        }
        UnimplementedPolicy::Trap => {
            tracing::error!(dll = %site.dll, symbol = %site.symbol, "unimplemented import called");
            // Into the crash log too: `abort` ends the process without
            // running the handlers that write it.
            let (dll, symbol) = (&site.dll, &site.symbol);
            let text = format!("VIctory: unimplemented import {dll}!{symbol} called");
            crate::log_crash(&text);
            // SAFETY: plain Win32 calls without preconditions.
            unsafe {
                if IsDebuggerPresent() != 0 {
                    DebugBreak();
                }
            }
            std::process::abort();
        }
    }
}

const THUNK_SIZE: usize = 32;

/// Executable memory holding one stub per unresolved import.
pub(crate) struct ThunkBlock {
    base: *mut u8,
    len: usize,
    used: usize,
}

impl ThunkBlock {
    /// Reserves room for `count` stubs (writable until [`Self::seal`]).
    pub(crate) fn new(count: usize) -> Result<Self> {
        // Traced stubs are larger than the plain ones (see `emit_traced`),
        // so the block is sized for the larger of the two per file.
        const PER: usize = if 64 > THUNK_SIZE { 64 } else { THUNK_SIZE };
        let len = (count.max(1) * PER).next_multiple_of(4096);
        // SAFETY: fresh anonymous allocation; no existing memory is touched.
        let base = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                len,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        } as *mut u8;
        if base.is_null() {
            bail!(
                "VirtualAlloc for import stubs failed: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(ThunkBlock { base, len, used: 0 })
    }

    /// Emits a stub for `site` and returns its address.
    pub(crate) fn emit(&mut self, site: &'static ImportSite) -> Result<usize> {
        if self.used + THUNK_SIZE > self.len {
            bail!("import stub block is full");
        }
        let mut code = [0xCC_u8; THUNK_SIZE]; // int3 padding
        code[0..2].copy_from_slice(&[0x48, 0xB9]);
        code[2..10].copy_from_slice(&(site as *const ImportSite as u64).to_le_bytes());
        code[10..12].copy_from_slice(&[0x48, 0xB8]);
        let handler = unimplemented_import as extern "system" fn(&'static ImportSite) -> u64;
        code[12..20].copy_from_slice(&(handler as *const () as u64).to_le_bytes());
        code[20..22].copy_from_slice(&[0xFF, 0xE0]);
        // SAFETY: `used + THUNK_SIZE <= len`, and the block is still writable.
        let at = unsafe {
            let at = self.base.add(self.used);
            std::ptr::copy_nonoverlapping(code.as_ptr(), at, THUNK_SIZE);
            at
        };
        self.used += THUNK_SIZE;
        Ok(at as usize)
    }

    /// Emits a stub that notes the call and then jumps to `real`: the same
    /// idea as [`Self::emit`], for an import that *is* implemented.
    ///
    /// ```text
    /// push rcx / push rdx / push r8 / push r9   ; the four argument registers
    /// sub  rsp, 0x20                            ; shadow space, 16-byte aligned
    /// mov  rcx, <&'static ImportSite>
    /// mov  rax, <traced>
    /// call rax
    /// add  rsp, 0x20
    /// pop  r9 / pop r8 / pop rdx / pop rcx
    /// mov  rax, <real>
    /// jmp  rax                                   ; the title's arguments are
    ///                                            ; as they were, and its return
    ///                                            ; address is untouched
    /// ```
    ///
    /// 47 bytes, padded to [`THUNK_SIZE`]. The push/pop pair keeps every
    /// argument exactly where the implementation expects it - only the
    /// shadow space and the return address of the *note* differ, and the
    /// implementation never looks below its own arguments.
    pub(crate) fn emit_traced(&mut self, site: &'static ImportSite, real: usize) -> Result<usize> {
        const SIZE: usize = 64;
        if self.used + SIZE > self.len {
            bail!("import stub block is full");
        }
        let mut code = [0xCC_u8; SIZE];
        let mut at = 0;
        let mut put = |code: &mut [u8; SIZE], at: &mut usize, bytes: &[u8]| {
            code[*at..*at + bytes.len()].copy_from_slice(bytes);
            *at += bytes.len();
        };
        put(&mut code, &mut at, &[0x51]); // push rcx
        put(&mut code, &mut at, &[0x52]); // push rdx
        put(&mut code, &mut at, &[0x41, 0x50]); // push r8
        put(&mut code, &mut at, &[0x41, 0x51]); // push r9
        put(&mut code, &mut at, &[0x48, 0x83, 0xEC, 0x20]); // sub rsp, 0x20
        put(&mut code, &mut at, &[0x48, 0xB9]); // mov rcx, imm64
        let site_ptr = site as *const ImportSite as u64;
        put(&mut code, &mut at, &site_ptr.to_le_bytes());
        put(&mut code, &mut at, &[0x48, 0xB8]); // mov rax, imm64
        let handler = traced as extern "system" fn(&'static ImportSite) as *const () as u64;
        put(&mut code, &mut at, &handler.to_le_bytes());
        put(&mut code, &mut at, &[0xFF, 0xD0]); // call rax
        put(&mut code, &mut at, &[0x48, 0x83, 0xC4, 0x20]); // add rsp, 0x20
        put(&mut code, &mut at, &[0x41, 0x59]); // pop r9
        put(&mut code, &mut at, &[0x41, 0x58]); // pop r8
        put(&mut code, &mut at, &[0x5A]); // pop rdx
        put(&mut code, &mut at, &[0x59]); // pop rcx
        put(&mut code, &mut at, &[0x48, 0xB8]); // mov rax, imm64
        put(&mut code, &mut at, &(real as u64).to_le_bytes());
        put(&mut code, &mut at, &[0xFF, 0xE0]); // jmp rax
        debug_assert!(at <= SIZE, "the traced stub outgrew its size");
        // SAFETY: `used + SIZE <= len`, and the block is still writable.
        let addr = unsafe {
            let addr = self.base.add(self.used);
            std::ptr::copy_nonoverlapping(code.as_ptr(), addr, SIZE);
            addr
        };
        self.used += SIZE;
        Ok(addr as usize)
    }

    /// Makes the block read+execute. The block is intentionally leaked:
    /// title code may hold these addresses for the life of the process.
    pub(crate) fn seal(self) -> Result<()> {
        let mut old = 0;
        // SAFETY: `base..base+len` is the allocation made in `new`.
        let ok = unsafe { VirtualProtect(self.base as _, self.len, PAGE_EXECUTE_READ, &mut old) };
        if ok == 0 {
            bail!(
                "VirtualProtect for import stubs failed: {}",
                std::io::Error::last_os_error()
            );
        }
        // SAFETY: flushing our own process's instruction cache for our own block.
        unsafe { FlushInstructionCache(GetCurrentProcess(), self.base as _, self.len) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In a child process of the next test: calls an unimplemented import
    /// that traps, with the crash log where `VICTORY_TRAP_LOG` says.
    #[test]
    fn trap_child() {
        let Some(log) = std::env::var_os("VICTORY_TRAP_LOG") else {
            return;
        };
        crate::log_crashes_to(log.into());
        let site = Box::leak(Box::new(ImportSite {
            dll: "probe.dll".into(),
            symbol: "Missing".into(),
            policy: UnimplementedPolicy::Trap,
            calls: AtomicU64::new(0),
        }));
        unimplemented_import(site);
    }

    #[test]
    fn a_trapped_import_is_in_the_crash_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("crashes.log");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "thunks::tests::trap_child", "--nocapture"])
            .env("VICTORY_TRAP_LOG", &log)
            .output()
            .unwrap();
        assert!(!out.status.success(), "the trap ends the process");
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let named = text.contains("VIctory: unimplemented import probe.dll!Missing called");
        assert!(named, "crash log: {text:?}");
    }
}
