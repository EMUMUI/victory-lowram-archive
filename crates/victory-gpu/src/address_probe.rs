//! How many pages does a heap opened over an **address** lock, per byte placed?
//!
//! The section road was measured on 2026-12-01 and locks **exactly the bytes it
//! covers** - a 64 MiB `SEC_COMMIT` section cost 64 MB of working set when its
//! heap was opened, no more. That was measured twice: the first version of
//! `section_probe` reported 387 MB and was wrong, because it built the D3D12
//! device between two of its own readings, and a device costs ~330 MB.
//!
//! The address road has the same question outstanding, and its answer today is
//! not trustworthy either. `ROADMAP-MEMORY.md` records "placing 640 MB of
//! textures raised the title's own resident share by 2,100 MB" - a 3.3x ratio -
//! but that came from a whole game run where textures, windows, heaps and the
//! streaming system were all moving at once, with no baseline of its own. A
//! ratio that big is exactly what a confounded measurement looks like.
//!
//! So this asks the narrow question in isolation: **N MB of our own memory, an
//! address heap over it, one placed buffer, and the working set before and
//! after.** If the lock is 1:1, the road is open and the 3.3x was an artefact.
//! If it really is 3.3x, the road is closed for a reason that is now stated.
//!
//!     cargo test -p victory-gpu --release --features diagnostics --lib \
//!         what_an_address_heap_locks -- --ignored --nocapture
//!
//! Everything here is memory of our own: `VirtualAlloc`, 64 MiB, freed at the
//! end. Nothing touches the title.

#![cfg(all(windows, feature = "diagnostics"))]

use std::ffi::c_void;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows_sys::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};

/// Working set of this process, MB.
fn working_set_mb() -> u64 {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_ws: usize,
        ws: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, cb: u32) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
    }
    let mut c = Counters {
        cb: std::mem::size_of::<Counters>() as u32,
        page_faults: 0,
        peak_ws: 0,
        ws: 0,
        quota_peak_paged: 0,
        quota_paged: 0,
        quota_peak_nonpaged: 0,
        quota_nonpaged: 0,
        pagefile: 0,
        peak_pagefile: 0,
    };
    // SAFETY: our own process and a structure of the size we pass.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    if ok == 0 { 0 } else { (c.ws >> 20) as u64 }
}

fn device() -> Option<ID3D12Device> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
    };

    let wide = |s: &str| -> Vec<u16> { OsStr::new(s).encode_wide().chain([0]).collect() };
    let here = std::env::current_exe().ok()?;
    let dir = here.parent()?.parent()?.parent()?;
    let d3d12 = format!("{}\\diag\\d3d12.dll", dir.display());
    let folder = std::path::Path::new(&d3d12).parent()?.to_path_buf();
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    for name in ["libgcc_s_seh-1.dll", "libstdc++-6.dll", "d3d12core.dll"] {
        let path = folder.join(name);
        if path.exists() {
            let text = wide(&path.display().to_string());
            // SAFETY: a NUL-terminated path and flags naming the search order.
            let _ = unsafe { LoadLibraryExW(windows::core::PCWSTR(text.as_ptr()), None, flags) };
        }
    }
    let text = wide(&d3d12);
    // SAFETY: as above.
    let module = unsafe { LoadLibraryExW(windows::core::PCWSTR(text.as_ptr()), None, flags) }.ok()?;

    type Create = unsafe extern "system" fn(
        *mut c_void,
        windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL,
        *const windows::core::GUID,
        *mut c_void,
    ) -> windows::core::HRESULT;
    // SAFETY: the module is loaded and exports this.
    let make: Create = unsafe { std::mem::transmute(GetProcAddress(module, windows::core::s!("D3D12CreateDevice"))?) };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a NULL adapter means the primary one.
    let hr = unsafe {
        make(
            std::ptr::null_mut(),
            windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0,
            &ID3D12Device::IID,
            (&raw mut device).cast(),
        )
    };
    if hr.is_err() {
        println!("  D3D12CreateDevice: {:#010x}", hr.0);
        return None;
    }
    device
}

fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
        ..Default::default()
    }
}

/// One round: allocate `mb` of our own memory, open an address heap over it,
/// place a buffer, and report what the working set did.
fn round(device: &ID3D12Device, mb: usize) -> (u64, u64, bool) {
    let bytes = mb << 20;
    // SAFETY: a fresh allocation of ours.
    let base = unsafe { VirtualAlloc(std::ptr::null(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };

    if base.is_null() {
        return (0, 0, false);
    }
    // Touched, so the pages are resident before the heap: a lock cannot be
    // measured through pages that were never there.
    // SAFETY: inside our own allocation.
    unsafe {
        let at = base.cast::<u8>();
        for i in (0..bytes).step_by(4096) {
            *at.add(i) = (i & 0xff) as u8;
        }
    }
    let after_touch = working_set_mb();

    // SAFETY: the address is our own allocation and the runtime checks it.
    let opened = unsafe {
        device
            .cast::<ID3D12Device13>()
            .and_then(|d| d.OpenExistingHeapFromAddress1::<ID3D12Heap>(base as *const c_void, bytes))
    };
    let Ok(heap) = opened else {
        println!(
            "  {mb} MB: OpenExistingHeapFromAddress1 REFUSED {:#010x}",
            opened.err().map_or(0, |e| e.code().0)
        );
        // SAFETY: ours.
        unsafe { VirtualFree(base, 0, MEM_RELEASE) };
        return (after_touch, after_touch, false);
    };
    let after_open = working_set_mb();

    let mut placed: Option<ID3D12Resource> = None;
    // SAFETY: a live heap and a description of ours.
    let made = unsafe {
        device.CreatePlacedResource(&heap, 0, &buffer_desc(bytes as u64), D3D12_RESOURCE_STATE_COMMON, None, &mut placed)
    };
    let after_place = working_set_mb();
    if made.is_err() {
        println!("  {mb} MB: the buffer was REFUSED {:#010x}", made.err().map_or(0, |e| e.code().0));
    }

    println!(
        "  {mb:>4} MB: touched {after_touch:>5} → heap opened {after_open:>5} (+{:>4}) → buffer placed {after_place:>5} (+{:>4})   lock/byte = {:.2}",
        after_open.saturating_sub(after_touch),
        after_place.saturating_sub(after_open),
        if mb == 0 { 0.0 } else { after_open.saturating_sub(after_touch) as f64 / mb as f64 }
    );

    // SAFETY: everything of ours, in the opposite order.
    unsafe {
        drop(placed);
        drop(heap);
        VirtualFree(base, 0, MEM_RELEASE);
    }
    (after_touch, after_open, true)
}

#[test]
#[ignore = "needs a GPU and the vkd3d runtime; run with --ignored --nocapture"]
fn what_an_address_heap_locks() {
    let _turn = crate::test_lock::memory();
    println!("--- how much does a heap opened over an ADDRESS lock, per byte? ---");

    // Device first, baseline after: the section probe's first version measured
    // 387 MB for a 64 MB section because it built the device in between, and a
    // device costs ~330 MB. Same order here.
    let Some(device) = device() else { return };
    let base_line = working_set_mb();
    println!("  working set with the device made: {base_line} MB");
    println!("  (sizes are ours; each round frees what it took)");
    println!();

    for mb in [16usize, 64, 256] {
        let (touch, open, ok) = round(&device, mb);
        if !ok {
            println!("    (round stopped)");
        }
        // Back to where we were, so the next size starts clean: the lock must
        // not be read as cumulative.
        let now = working_set_mb();
        println!(
            "    after freeing: {now} MB (this round: touch {touch}, open {open})"
        );
    }
}