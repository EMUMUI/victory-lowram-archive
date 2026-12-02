//! What this PC's vkd3d and driver make of title memory as the card's memory.
//!
//! A probe, not a path: it loads the vkd3d `d3d12.dll` this project ships
//! (which is where the copying of every texture comes from, see
//! `libs/vkd3d/device.c` on `ALLOW_ONLY_BUFFERS`), opens a heap over memory
//! of its own, and asks what that heap takes - a buffer, and a texture in
//! each of the four layouts a title uses. Every answer is printed with the
//! runtime's own error code, so the next question (can a texture the title
//! wrote be sampled where it lies) is answered by measurement on this
//! machine rather than by what an API is supposed to allow.
//!
//! Run it with the vkd3d runtime beside the test binary:
//!
//!     cargo test -p victory-gpu --lib what_the_vkd3d_runtime_takes -- --nocapture
//!
//! `VICTORY_PROBE_VKD3D` names the `d3d12.dll` to load (default:
//! `target/diag/d3d12.dll` beside the workspace). With nothing there the
//! probe runs on whatever `d3d12.dll` the process would have got, which is
//! Microsoft's, and says so - the two runtimes answer differently, so the
//! line at the top matters more than any of the rows below it.
//!
//! **Never** call `UpdateTileMappings` on a heap opened this way: `inplace`
//! measured it as refusing the call *and removing the device*. Nothing here
//! goes near it.

#![cfg(all(windows, feature = "diagnostics"))]

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;

use windows::core::{GUID, Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, Fxc::D3DCompile};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_BC1_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    LoadLibraryExW,
};

/// `D3D12CreateDevice`, as the runtime exports it.
type CreateDevice = unsafe extern "system" fn(
    *mut c_void,
    i32,
    *const GUID,
    *mut *mut c_void,
) -> windows::core::HRESULT;

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain([0]).collect()
}

/// The runtime this probe asks, and where it came from.
///
/// vkd3d is two DLLs: a thin `d3d12.dll` that talks to a `d3d12core.dll`
/// holding the implementation, plus its MinGW support libraries. The game
/// finds them because they sit beside its `.exe`; this test binary does
/// not, and a bare `LoadLibrary` of `d3d12.dll` answers
/// `E_NOINTERFACE` ("Failed to find vkd3d-proton d3d12core interfaces").
/// So the chain is loaded in order, each with its own folder on the search
/// path, before the runtime that needs them.
fn runtime() -> Option<(HMODULE, String)> {
    let named = std::env::var("VICTORY_PROBE_VKD3D").ok();
    let d3d12 = match named {
        Some(path) => path,
        None => {
            let here = std::env::current_exe().ok()?;
            let dir = here.parent()?.parent()?.parent()?;
            format!("{}\\diag\\d3d12.dll", dir.display())
        }
    };
    let dir = std::path::Path::new(&d3d12).parent()?.to_path_buf();
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    // Its own dependencies first, in the order they need each other.
    for name in ["libgcc_s_seh-1.dll", "libstdc++-6.dll", "d3d12core.dll"] {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        let text = wide(&path.display().to_string());
        // SAFETY: a NUL-terminated path and flags that name the search order.
        let loaded = unsafe { LoadLibraryExW(PCWSTR(text.as_ptr()), None, flags) };
        match loaded {
            Ok(_) => println!("  loaded {name}"),
            Err(e) => println!("  {name}: {e}"),
        }
    }
    let text = wide(&d3d12);
    // SAFETY: as above.
    let module = unsafe { LoadLibraryExW(PCWSTR(text.as_ptr()), None, flags) };
    match module {
        Ok(module) => Some((module, d3d12)),
        Err(e) => {
            println!("  no runtime at {d3d12}: {e}");
            None
        }
    }
}

/// A device from that runtime, on the default adapter.
fn device_from(module: HMODULE) -> Option<ID3D12Device> {
    // SAFETY: the module is loaded and the name is a literal.
    let proc = unsafe { GetProcAddress(module, PCSTR(c"D3D12CreateDevice".as_ptr().cast())) }?;
    // SAFETY: vkd3d exports D3D12CreateDevice with the documented signature.
    let create: CreateDevice = unsafe { std::mem::transmute(proc) };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: no adapter (the default), a feature the runtime checks itself,
    // and an out pointer of ours.
    let hr = unsafe {
        create(
            std::ptr::null_mut(),
            D3D_FEATURE_LEVEL_12_0.0,
            &ID3D12Device::IID,
            &mut device as *mut _ as *mut *mut c_void,
        )
    };
    if hr.is_err() {
        // vkd3d's entry point is `D3D12CreateDevice`, which is not what
        // `GetProcAddress` found above (that is the module's own export
        // table, so the name is the plain one).
        eprintln!("  D3D12CreateDevice failed: {:#010x}", hr.0);
        return None;
    }
    device
}

/// What the device says about itself, in the terms the paths here turn on.
fn describe(device: &ID3D12Device) {
    let d1: Option<ID3D12Device1> = device.cast().ok();
    println!("  Device1 (pipelines library) {}", if d1.is_some() { "yes" } else { "no" });
    // Heap-from-address needs Device13; the frame the probe cares about.
    match device.cast::<ID3D12Device13>() {
        Ok(_) => println!("  Device13 (OpenExistingHeapFromAddress1) yes"),
        Err(_) => println!("  Device13 (OpenExistingHeapFromAddress1) NO"),
    }
}

/// One resource the heap may or may not take.
struct Ask {
    what: &'static str,
    desc: D3D12_RESOURCE_DESC,
}

fn texture_desc(layout: D3D12_TEXTURE_LAYOUT) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_BC1_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: layout,
        // The heap is cross-adapter shared, and vkd3d also warns that a
        // ROW_MAJOR texture needs this flag; a tiled one may still be
        // refused below (the driver lays such a texture out itself, which
        // is what the runtime's note means by "what it shows may be wrong").
        Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
        ..Default::default()
    }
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
        // A heap opened from host memory is cross-adapter shared, and
        // vkd3d refuses any resource in it that does not say so
        // (`resource.c`: "Must declare ALLOW_CROSS_ADAPTER resource flag
        // when heap is cross adapter"). `inplace` places its buffers with
        // this flag for the same reason - without it even a buffer is
        // refused, which is what the first version of this probe measured.
        Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
        ..Default::default()
    }
}

/// Opens a heap over `[base, base + size)` through the runtime's own entry
/// point.
///
/// The heap's flags are **not** the caller's to choose: vkd3d fills them in
/// itself (`libs/vkd3d/device.c`, the two `OpenExistingHeapFromAddress*`),
/// with `ALLOW_ONLY_BUFFERS` unless `VKD3D_TEXTURE_IN_PLACE=1` is set when
/// that process starts. So the switch that decides whether a texture may be
/// placed here is an environment variable read once, and a probe meant to
/// ask both ways has to run twice - once per setting - rather than pass a
/// flag. That is why the function below takes no flags argument.
fn open_heap(device: &ID3D12Device, base: usize, size: usize) -> windows::core::Result<ID3D12Heap> {
    // SAFETY: the address comes from a fresh allocation of ours and the
    // runtime checks the rest itself.
    unsafe { device.cast::<ID3D12Device13>()?.OpenExistingHeapFromAddress1(base as *const c_void, size) }
}
fn asks_for(device: &ID3D12Device, heap: &ID3D12Heap, flags: &str) {
    let asks = [
        Ask { what: "a buffer", desc: buffer_desc(1 << 16) },
        Ask { what: "a texture, row-major", desc: texture_desc(D3D12_TEXTURE_LAYOUT_ROW_MAJOR) },
        Ask { what: "a texture, 64 KiB undefined", desc: texture_desc(D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE) },
        Ask { what: "a texture, 64 KiB standard", desc: texture_desc(D3D12_TEXTURE_LAYOUT_64KB_STANDARD_SWIZZLE) },
        Ask { what: "a texture, unknown layout", desc: texture_desc(D3D12_TEXTURE_LAYOUT_UNKNOWN) },
    ];
    for ask in &asks {
        let mut out: Option<ID3D12Resource> = None;
        // SAFETY: a live heap, a description of ours, an out pointer of ours.
        let made = unsafe {
            device.CreatePlacedResource(heap, 0, &ask.desc, D3D12_RESOURCE_STATE_COMMON, None, &mut out)
        };
        match &made {
            Ok(_) => println!("    [{flags}] {}: ok", ask.what),
            Err(e) => println!("    [{flags}] {}: REFUSED {:#010x}", ask.what, e.code().0),
        }
        // A resource that came out is dropped here; the heap keeps its
        // memory, and the device-removed reason is asked after every ask so
        // one that took the device down cannot pass for a refusal.
        drop(out);
        let reason = unsafe { device.GetDeviceRemovedReason() };
        if reason.is_err() {
            println!("    [{flags}] **the device was removed**");
            return;
        }
    }
}

#[test]
fn what_the_vkd3d_runtime_takes() {
    let _turn = crate::test_lock::memory();
    println!("--- what this machine's runtime takes in an opened heap ---");
    let Some((module, path)) = runtime() else {
        println!("no vkd3d runtime found; VICTORY_PROBE_VKD3D names one");
        return;
    };
    println!("  runtime: {path}");
    let Some(device) = device_from(module) else { return };
    describe(&device);

    // Memory of the probe's own, shaped like the title's: one private
    // allocation, committed whole, page by page. The title's real memory is
    // fragmented (85% of the asks in a world run were turned down for
    // holes), so a clean one here is the *best* case - what the runtime
    // does with it bounds everything else.
    const SIZE: usize = 64 << 20;
    // SAFETY: a fresh allocation of our own.
    let base = unsafe {
        windows_sys::Win32::System::Memory::VirtualAlloc(
            std::ptr::null(),
            SIZE,
            windows_sys::Win32::System::Memory::MEM_RESERVE | windows_sys::Win32::System::Memory::MEM_COMMIT,
            windows_sys::Win32::System::Memory::PAGE_READWRITE,
        )
    };
    if base.is_null() {
        println!("  no memory of its own to open: {}", std::io::Error::last_os_error());
        return;
    }
    println!("  memory of its own at {base:p}, {SIZE} bytes, private and committed");
    let sized = base as usize;

    // One opening, not two: the heap's flags are vkd3d's to choose, and the
    // switch that changes them (`VKD3D_TEXTURE_IN_PLACE`) is read once per
    // process. Run this probe with and without it to see both answers.
    let in_place = std::env::var("VKD3D_TEXTURE_IN_PLACE").is_ok_and(|v| v == "1");
    println!(
        "  heap flags: vkd3d's own; VKD3D_TEXTURE_IN_PLACE={} ({} )",
        if in_place { "1" } else { "unset" },
        if in_place {
            "textures may be placed"
        } else {
            "ALLOW_ONLY_BUFFERS: buffers only, which is where the copies come from"
        }
    );
    match open_heap(&device, sized, SIZE) {
        Ok(heap) => {
            println!("  heap over our own memory: ok");
            asks_for(&device, &heap, if in_place { "any" } else { "buffers only" });
            // The pages are locked into the PC's memory while a heap stands,
            // and the title cannot free or protect them (`inplace` measured
            // it); dropping the heap here leaves the allocation as it was.
            drop(heap);
        }
        Err(e) => println!("  heap over our own memory: REFUSED {:#010x} ({e})", e.code().0),
    }

    // Never `UpdateTileMappings` on a heap opened this way: `inplace`
    // measured it as refusing the call *and removing the device*.
    // SAFETY: memory of ours, made above.
    unsafe {
        windows_sys::Win32::System::Memory::VirtualFree(base, 0, windows_sys::Win32::System::Memory::MEM_RELEASE);
    }
}