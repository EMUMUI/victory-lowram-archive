//! Ask the GPU one question and exit: does the device offer GPU upload
//! heaps, i.e. can the CPU map the card's own memory (a resizable BAR)?
//!
//! Nothing else happens here. No allocation, no heap, no resource, no
//! command list, no dispatch. This exists because the project's own probe
//! (`vkd3d_probe`) opens a cross-adapter heap to answer a different
//! question, and that is the thing that put this machine into a TDR twice
//! on 2026-11-30. Reading a capability flag cannot do that.
//!
//! Why the question matters: every run script sets `VICTORY_GPU_UPLOAD=0`,
//! which was decided on 2026-11-27 from **one** sample (the title died
//! writing to address 0 under vkd3d, not under Microsoft's D3D12). The crash
//! that sample was blamed on turned out, on 11-29, to be `UpdateTileMappings`
//! removing the device on an inplace heap. So the switch has been off every
//! run since, and the question "is the capability there" was never asked again.
//!
//!     cargo run --release -p victory-gpu --features diagnostics --example gpu_upload
//!
//! Exit code 0 = offered, 2 = not offered, 1 = could not ask.

#![cfg(windows)]

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;

use windows::core::{GUID, Interface, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_12_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
};

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain([0]).collect()
}

/// The vkd3d runtime beside the workspace, its dependencies loaded first.
fn runtime() -> Option<(HMODULE, String)> {
    let here = std::env::current_exe().ok()?;
    // target/release/examples/gpu_upload.exe -> target/diag/d3d12.dll
    let dir = here.parent()?.parent()?.parent()?;
    let d3d12 = format!("{}\\diag\\d3d12.dll", dir.display());
    let folder = std::path::Path::new(&d3d12).parent()?.to_path_buf();
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    for name in ["libgcc_s_seh-1.dll", "libstdc++-6.dll", "d3d12core.dll"] {
        let path = folder.join(name);
        if !path.exists() {
            continue;
        }
        let text = wide(&path.display().to_string());
        // SAFETY: a NUL-terminated path and flags that name the search order.
        let _ = unsafe { LoadLibraryExW(PCWSTR(text.as_ptr()), None, flags) };
    }
    let text = wide(&d3d12);
    // SAFETY: as above.
    match unsafe { LoadLibraryExW(PCWSTR(text.as_ptr()), None, flags) } {
        Ok(module) => Some((module, d3d12)),
        Err(e) => {
            println!("  could not load {d3d12}: {e}");
            None
        }
    }
}

fn device_from(module: HMODULE) -> Option<ID3D12Device> {
    // SAFETY: the module is loaded and exports this.
    let make: D3D12CreateDeviceFn =
        unsafe { std::mem::transmute(windows::Win32::System::LibraryLoader::GetProcAddress(module, windows::core::s!("D3D12CreateDevice"))?) };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a NULL adapter means the primary one.
    let hr = unsafe { make(std::ptr::null_mut(), D3D_FEATURE_LEVEL_12_0, &ID3D12Device::IID, (&raw mut device).cast()) };
    if hr.is_err() {
        println!("  D3D12CreateDevice(12_0): {:#010x}", hr.0);
        // SA 6.x is where GPU upload heaps appear, but ask anyway with 11_0.
        let mut fallen: Option<ID3D12Device> = None;
        let again = unsafe { make(std::ptr::null_mut(), D3D_FEATURE_LEVEL_11_0, &ID3D12Device::IID, (&raw mut fallen).cast()) };
        if again.is_err() {
            println!("  D3D12CreateDevice(11_0): {:#010x}", again.0);
            return None;
        }
        return fallen;
    }
    device
}

type D3D12CreateDeviceFn = unsafe extern "system" fn(
    *mut c_void,
    D3D_FEATURE_LEVEL,
    *const GUID,
    *mut c_void,
) -> windows::core::HRESULT;

fn main() {
    println!("--- does this device offer GPU upload heaps (the CPU mapping the card's memory) ---");
    let Some((module, path)) = runtime() else {
        std::process::exit(1);
    };
    println!("  runtime: {path}");
    let Some(device) = device_from(module) else {
        std::process::exit(1);
    };

    // D3D12_FEATURE_D3D12_OPTIONS16 is the frame that carries the flag.
    let mut o16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
    // SAFETY: a live device and a struct of the size the API expects.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS16,
            (&raw mut o16).cast(),
            size_of_val(&o16) as u32,
        )
    };
    match asked {
        Ok(()) => {
            let offered = o16.GPUUploadHeapSupported.as_bool();
            println!("  CheckFeatureSupport(OPTIONS16): ok");
            println!("  GPUUploadHeapSupported = {offered}");
            // What the project assumes when it makes the resource: a
            // resizable BAR is what lets the CPU map the card's memory.
            println!();
            if offered {
                println!("  => the capability is there. `VICTORY_GPU_UPLOAD=0` in the run");
                println!("     scripts is holding it off, on the strength of one 2026-11-27");
                println!("     sample whose crash is now attributed to UpdateTileMappings.");
                std::process::exit(0);
            } else {
                println!("  => the device does not offer them on this runtime; the switch is moot.");
                std::process::exit(2);
            }
        }
        Err(e) => {
            println!("  CheckFeatureSupport(OPTIONS16): {:#010x}", e.code().0);
            println!("  (the runtime may not answer this frame; that is itself an answer)");
            std::process::exit(1);
        }
    }
}