//! One sample of a stuck thread's instruction pointer, for the heartbeat.
//!
//! Why: 2026-12-02 a run froze at the world load for 20-30 s and every other
//! instrument came back empty. The thread that presents made **no** call into
//! this layer during the freeze (no present, no draw, no execute, no remap, no
//! file read), so the logs could not say where it was. Suspending it for a
//! moment and reading RIP says exactly that, and `.pdata` in the title image
//! turns the address into a function (`scripts/rva_func.py`).
//!
//! Read-only: the thread is suspended, its context read, and it is resumed at
//! once. `CONTEXT_CONTROL` only, so no floating point or debug registers.

/// `(rip, rsp)` of `thread`, or `None` if it could not be sampled (or it is
/// the calling thread, which cannot be suspended).
#[cfg(windows)]
pub fn sample(thread: u32) -> Option<(u64, u64, [u64; 3])> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_AMD64, GetThreadContext};
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME,
    };
    // SAFETY: a plain query.
    if thread == 0 || thread == unsafe { GetCurrentThreadId() } {
        return None;
    }
    // SAFETY: a thread id from this process; the handle is closed below.
    let handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, 0, thread) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: a handle we opened for exactly these rights.
    let suspended = unsafe { SuspendThread(handle) } != u32::MAX;
    // `GetThreadContext` requires the context to be 16-byte aligned on x64; a
    // plain local is not, and the call fails with ERROR_INVALID_PARAMETER when
    // it is not aligned. That is why the first version of this sampled nothing
    // at all (measured 2026-12-02: four `stuck=true` heartbeats, no sample).
    #[repr(align(16))]
    struct Aligned(CONTEXT);
    let mut holder = Aligned(unsafe { std::mem::zeroed() });
    // Control (RIP/RSP) and integer (RCX/RDX/R8) registers: the syscall
        // stub's arguments are what names the object being waited for.
        holder.0.ContextFlags = CONTEXT_AMD64 | 0x0000_0001 /* CONTROL */;
    let context = &mut holder.0;
    // SAFETY: the thread is suspended (or suspension failed, in which case the
    // read is still of a valid handle) and the context is ours.
    let read = suspended && unsafe { GetThreadContext(handle, context) } != 0;
    if suspended {
        // SAFETY: our handle, one suspension to undo.
        unsafe { ResumeThread(handle) };
    }
    // SAFETY: our handle.
    unsafe { CloseHandle(handle) };
    if read {
        Some((
            context.Rip as u64,
            context.Rsp as u64,
            [context.Rcx as u64, context.Rdx as u64, context.R8 as u64],
        ))
    } else {
        None
    }
}

/// Non-Windows builds sample nothing.
#[cfg(not(windows))]
pub fn sample(_thread: u32) -> Option<(u64, u64, [u64; 3])> {
    None
}

/// The base of the image `address` lies in, and the offset into it: what turns
/// a sampled RIP into `module+offset`, which `.pdata` (`scripts/rva_func.py`)
/// then names a function for. `VirtualQuery` answers it without a debugger.
#[cfg(windows)]
pub fn image_of(address: u64) -> Option<(u64, u64)> {
    use windows_sys::Win32::System::Memory::{MEM_IMAGE, MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data the query fills in.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    if unsafe { VirtualQuery(address as usize as *const _, &mut m, std::mem::size_of_val(&m)) } == 0 {
        return None;
    }
    if m.Type != MEM_IMAGE {
        return None;
    }
    let base = m.AllocationBase as u64;
    Some((base, address.saturating_sub(base)))
}

/// Non-Windows builds have no images to name.
#[cfg(not(windows))]
pub fn image_of(_address: u64) -> Option<(u64, u64)> {
    None
}

/// The name of the function `address` lies in, from the debug symbols in this
/// process's own PDB (`module!function+0x34`), or `None`.
///
/// Why in-process: the sampling already turned a stuck thread into an address,
/// and `scripts/rva_func.py` can only say *where* it is, not *what* it is -
/// the offsets landed in small functions near the end of `.text`
/// (`victory.exe+0x166464`, `+0x16a054`) and the byte pattern said nothing a
/// person could read. dbghelp reads the PDB the build already wrote
/// (`target/diag/victory.pdb`, 38 MB) and answers with the function's name.
#[cfg(windows)]
pub fn symbol_of(address: u64) -> Option<String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SYMOPT_UNDNAME, SYMBOL_INFO, SymFromAddr, SymInitialize, SymSetOptions,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // One reader, initialised once, deferred loading so the search path stays
    // small.
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let ready = *READY.get_or_init(|| {
        // The search path matters: with none, `SymFromAddr` answered
        // ERROR_MOD_NOT_FOUND (126) for an address in this very executable -
        // its PDB sits beside it, and dbghelp was not told to look there.
        let dir = exe_dir();
        // SAFETY: our own process; the option flags are plain numbers, and the
        // search path outlives the call.
        unsafe {
            SymSetOptions(0x0000_0004 /* DEFERRED_LOADS */ | SYMOPT_UNDNAME);
            let path = dir.as_ref().map(|d| d.as_bytes().as_ptr()).unwrap_or(std::ptr::null());
            // `fInvadeProcess` MUST be non-zero: with 0 dbghelp does not
            // enumerate the modules already loaded, and `SymFromAddr` then
            // answers ERROR_MOD_NOT_FOUND (126) for an address in this very
            // executable (measured 2026-12-02).
            SymInitialize(GetCurrentProcess(), path, 1) != 0
        }
    });
    if !ready {
        // Said once: whether dbghelp could be set up at all, and why not.
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(error = unsafe { GetLastError() }, "no symbol reader: SymInitialize failed");
        });
        return None;
    }
    // `SYMBOL_INFO` carries a name of `MaxNameLen` bytes after its own fields.
    const NAME_MAX: usize = 512;
    #[repr(C, align(8))]
    struct Buffer([u8; std::mem::size_of::<SYMBOL_INFO>() + NAME_MAX]);
    let mut buffer = Buffer([0u8; std::mem::size_of::<SYMBOL_INFO>() + NAME_MAX]);
    // SAFETY: the buffer is large enough for the struct and its trailing name.
    let info = unsafe { &mut *buffer.0.as_mut_ptr().cast::<SYMBOL_INFO>() };
    info.SizeOfStruct = std::mem::size_of::<SYMBOL_INFO>() as u32;
    info.MaxNameLen = NAME_MAX as u32;
    let mut displacement = 0u64;
    // SAFETY: a live struct with room for the name, our process handle.
    let found = unsafe { SymFromAddr(GetCurrentProcess(), address, &mut displacement, info) } != 0;
    let _ = unsafe { GetLastError() };
    if !found {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                address = format_args!("{address:#x}"),
                error = unsafe { GetLastError() },
                "no symbol for this address"
            );
        });
        return None;
    }
    // SAFETY: dbghelp wrote a NUL-terminated name into `Name`.
    let name = unsafe { std::ffi::CStr::from_ptr(info.Name.as_ptr()) }.to_string_lossy().into_owned();
    Some(format!("{name}+{displacement:#x}"))
}

/// Non-Windows builds have no symbols to read.
#[cfg(not(windows))]
pub fn symbol_of(_address: u64) -> Option<String> {
    None
}

/// This executable's own directory as a NUL-terminated narrow string, kept for
/// the symbol search path.
#[cfg(windows)]
fn exe_dir() -> Option<std::ffi::CString> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameA;
    let mut buffer = vec![0u8; 1024];
    // SAFETY: a buffer we own, and null means "this module".
    let n = unsafe { GetModuleFileNameA(std::ptr::null_mut(), buffer.as_mut_ptr(), buffer.len() as u32) };
    if n == 0 || n as usize >= buffer.len() {
        return None;
    }
    buffer.truncate(n as usize);
    let text = String::from_utf8_lossy(&buffer).into_owned();
    let dir = text.rsplit_once('\\').map(|(d, _)| d.to_owned())?;
    std::ffi::CString::new(dir).ok()
}

/// The kind of object a handle names (`"Event"`, `"Mutant"`, ...), from
/// `NtQueryObject`. Says what the presenting thread is waiting on when the
/// wait never ends.
#[cfg(windows)]
pub fn handle_kind(handle: u64) -> Option<String> {
    if handle == 0 || handle == u64::MAX {
        return None;
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryObject(
            handle: *mut core::ffi::c_void,
            class: u32,
            info: *mut core::ffi::c_void,
            len: u32,
            ret: *mut u32,
        ) -> i32;
    }
    const OBJECT_TYPE_INFORMATION: u32 = 2;
    let mut buffer = [0u8; 512];
    let mut ret = 0u32;
    // SAFETY: a handle in this process and a buffer we own; the call only
    // writes into it.
    let status = unsafe {
        NtQueryObject(
            handle as usize as *mut core::ffi::c_void,
            OBJECT_TYPE_INFORMATION,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut ret,
        )
    };
    if status < 0 {
        return None;
    }
    // `OBJECT_TYPE_INFORMATION` starts with a `UNICODE_STRING`: Length (u16),
    // MaximumLength (u16), then the buffer pointer (8 bytes, aligned at 8).
    let length = u16::from_le_bytes([buffer[0], buffer[1]]) as usize;
    let pointer = u64::from_le_bytes(buffer[8..16].try_into().ok()?);
    if length == 0 || pointer == 0 || length > 256 {
        return None;
    }
    // SAFETY: a string dbghelp's caller (ntdll) wrote, of `length` bytes.
    let wide = unsafe { std::slice::from_raw_parts((pointer as usize) as *const u16, length / 2) };
    Some(String::from_utf16_lossy(wide))
}

/// Non-Windows builds name nothing.
#[cfg(not(windows))]
pub fn handle_kind(_handle: u64) -> Option<String> {
    None
}

/// Every thread of this process: what it is doing, by the function its
/// instruction pointer is in.
///
/// Why all of them: the presenting thread is blocked on a Rust lock
/// (`ZwWaitForAlertByThreadId`, measured 2026-12-02), so *somebody else* is
/// holding it. Sampling only the waiter names the victim; sampling everybody
/// names the holder - the one thread that is inside a function instead of
/// waiting.
#[cfg(windows)]
pub fn all_threads() -> Vec<(u32, String)> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, THREADENTRY32, Thread32First, Thread32Next, TH32CS_SNAPTHREAD,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    let mut out: Vec<(u32, String)> = Vec::new();
    // SAFETY: a snapshot handle, closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot.is_null() {
        return out;
    }
    let mine = unsafe { GetCurrentProcessId() };
    let me = unsafe { GetCurrentThreadId() };
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    // SAFETY: a sized structure and an open snapshot.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == mine && entry.th32ThreadID != me {
            let id = entry.th32ThreadID;
            let what = match sample(id) {
                Some((rip, _, _)) => symbol_of(rip).unwrap_or_else(|| format!("{rip:#x}")),
                None => "(not sampled)".to_owned(),
            };
            out.push((id, what));
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: our snapshot.
    unsafe { CloseHandle(snapshot) };
    out
}

/// Non-Windows builds list nothing.
#[cfg(not(windows))]
pub fn all_threads() -> Vec<(u32, String)> {
    Vec::new()
}
