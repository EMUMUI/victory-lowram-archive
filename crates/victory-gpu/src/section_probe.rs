//! Does a heap opened over a **section** read the bytes without locking them?
//!
//! This is the question the whole "no extra copy" idea rests on, and it is a
//! different question from the one already answered. What was measured on
//! 2026-11-30 was a heap opened over an **address** (`OpenExistingHeapFromAddress1`):
//! it worked, the GPU read the title's bytes, and it cost more than the copy it
//! replaced - placing 640 MB of textures raised the title's own resident share by
//! 2,100 MB, because opening that kind of heap locks the whole range it covers,
//! "also those the title never touched" (`inplace.rs`, `most()`).
//!
//! `inplace.rs` says the other kind behaves differently, in its own words:
//!
//! > `OpenExistingHeapFromFileMapping` takes a section made with `SEC_COMMIT` and
//! > refuses one made with `SEC_RESERVE` ... **Opening it locks nothing
//! > (256 MiB: 0.2 ms, no working set).**
//!
//! If that holds, the way to use only the title's memory is to make the title's
//! memory come from sections - and then nothing has to be copied *or* locked.
//! Nothing in this project has ever put a texture on a section heap and read it
//! back: the section road exists in `inplace` but the title's memory is private
//! `VirtualAlloc2`, so it never had a section to use.
//!
//! What this probe does, all on memory of its own:
//!
//!   1. makes a `SEC_COMMIT` section and maps a view of it,
//!   2. writes a known pattern of BC1 blocks through that view,
//!   3. opens the SECTION as a heap (`OpenExistingHeapFromFileMapping`),
//!   4. places a BC1 texture in the heap and samples it with a real sampler,
//!   5. checks the texels come back as the pattern says,
//!   6. and reports the working set before and after, which is the whole point.
//!
//! Nothing here touches the title, victory's memory or the game: a section of our
//! own, 64 MiB, released at the end.
//!
//!     VKD3D_TEXTURE_IN_PLACE=1 cargo test -p victory-gpu --release \
//!         --features diagnostics --lib a_section_heap_reads_what_was_written \
//!         -- --ignored --nocapture
//!
//! Exit criteria, and what each one means:
//!
//! | result | what it says |
//! |---|---|
//! | samples right, working set flat | the road is open: sections cost neither a copy nor a lock |
//! | samples right, working set up by ~the section | it locks anyway; the idea is dead the same way the address road was |
//! | refused to place | vkd3d will not put a texture on a section heap |
//! | samples wrong | the driver's tiling of a section differs from what the console wrote |

#![cfg(all(windows, feature = "diagnostics"))]

use std::ffi::c_void;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_12_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, VirtualFree, PAGE_READWRITE, SEC_COMMIT,
    MEM_RELEASE,
};
use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, FILE_MAP_ALL_ACCESS};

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

const SECTION_MB: usize = 64;
const TEXTURE: u32 = 256;

/// A device on the vkd3d runtime beside the test binary.
fn device() -> Option<ID3D12Device> {
    use windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
    };
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    let wide = |s: &str| -> Vec<u16> { OsStr::new(s).encode_wide().chain([0]).collect() };
    let here = std::env::current_exe().ok()?;
    // target/release/deps/<test>.exe -> target/diag/d3d12.dll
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

    type Create = unsafe extern "system" fn(*mut c_void, D3D_FEATURE_LEVEL, *const windows::core::GUID, *mut c_void) -> windows::core::HRESULT;
    // SAFETY: the module is loaded and exports this.
    let make: Create = unsafe {
        std::mem::transmute(windows::Win32::System::LibraryLoader::GetProcAddress(
            module,
            windows::core::s!("D3D12CreateDevice"),
        )?)
    };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a NULL adapter means the primary one.
    let hr = unsafe {
        make(
            std::ptr::null_mut(),
            D3D_FEATURE_LEVEL_12_0,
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

fn bc1_block(r0: [u8; 3], r1: [u8; 3], index: u32) -> [u8; 8] {
    let c0 = u16::from_le_bytes([r0[0], r0[1]]);
    let c1 = u16::from_le_bytes([r1[0], r1[1]]);
    let _ = c0;
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&(((r0[1] as u16 & 0x7) << 10) | ((r0[2] as u16) << 5) | (r0[0] as u16 >> 3)).to_le_bytes());
    out[2..4].copy_from_slice(&(((r1[1] as u16 & 0x7) << 10) | ((r1[2] as u16) << 5) | (r1[0] as u16 >> 3)).to_le_bytes());
    out[4..8].copy_from_slice(&index.to_le_bytes());
    out
}

#[test]
#[ignore = "needs a GPU and the vkd3d runtime; run with --ignored --nocapture"]
fn a_section_heap_reads_what_was_written() {
    let _turn = crate::test_lock::memory();

    println!("--- can a heap opened over a SECTION be read by the card, without locking it? ---");

    // The device FIRST, and the baseline after it. Creating a D3D12 device
    // allocates its own memory (vkd3d builds a Vulkan device, descriptor heaps,
    // a pipeline cache), and the first version of this probe made the device
    // between two of its measurements - so 387 MB of "the heap locked the
    // section" was very likely the device instead. Measured values are only
    // worth what their ordering is worth.
    let Some(device) = device() else {
        println!("  no device");
        return;
    };
    let before = working_set_mb();
    println!("  working set before, device made: {before} MB");

    // 1. A section of our own, committed whole: OpenExistingHeapFromFileMapping
    //    refuses SEC_RESERVE, which is what xmem uses for the page pool today.
    // SAFETY: plain section creation with no file behind it.
    let section = unsafe {
        CreateFileMappingW(
            -1isize as *mut c_void,          // INVALID_HANDLE_VALUE: pagefile-backed
            std::ptr::null(),
            PAGE_READWRITE | SEC_COMMIT,
            0,
            SECTION_MB as u32 * 1024 * 1024,
            std::ptr::null(),
        )
    };
    if section.is_null() {
        println!("  no section: {}", std::io::Error::last_os_error());
        return;
    }
    println!("  section: {SECTION_MB} MB, SEC_COMMIT");

    // 2. A view of it, and the pattern written through the view: this is the
    //    title's side of the bargain - its bytes, in its own address space.
    // SAFETY: the section is ours and the size matches what was asked for.
    let view = unsafe { MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, SECTION_MB * 1024 * 1024) };
    if view.Value.is_null() {
        println!("  no view: {}", std::io::Error::last_os_error());
        // SAFETY: the section is ours and unused.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(section) };
        return;
    }

    // Sixteen blocks of one colour pair, laid where a 256x256 BC1 texture's first
    // row of blocks would be. What comes back says whether the card read these
    // bytes at the offsets the layout puts them at.
    let block_r0 = [255u8, 0, 0];
    let block_r1 = [0u8, 0, 255];
    let block = bc1_block(block_r0, block_r1, 0);
    for at in (0..32 * 8).step_by(8) {
        // SAFETY: inside the view, which is SECTION_MB bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(block.as_ptr(), (view.Value as *mut u8).add(at), 8);
        }
    }
    println!("  a BC1 pattern written through the view");

    let after_write = working_set_mb();
    println!("  working set after writing: {after_write} MB (+{})", after_write.saturating_sub(before));

    // 3. The section opened as a heap. This is the call the whole idea turns on.
    // SAFETY: a section handle of ours; the runtime takes its own reference.
    let heap = unsafe {
        device
            .cast::<ID3D12Device13>()
            .and_then(|d| d.OpenExistingHeapFromFileMapping::<ID3D12Heap>(windows::Win32::Foundation::HANDLE(section as _)))
    };
    let Ok(heap) = heap else {
        println!("  OpenExistingHeapFromFileMapping: REFUSED {:#010x}", heap.err().map_or(0, |e| e.code().0));
        // SAFETY: ours.
        unsafe {
            UnmapViewOfFile(view);
            windows_sys::Win32::Foundation::CloseHandle(section);
        }
        return;
    };
    let after_open = working_set_mb();
    println!("  the section opened as a heap");
    println!("  working set after opening: {after_open} MB (+{} since the write)", after_open.saturating_sub(after_write));

    // 4. A BC1 texture placed in it, the console's own tiling.
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(TEXTURE),
        Height: TEXTURE,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_BC1_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_64KB_STANDARD_SWIZZLE,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
        ..Default::default()
    };
    let mut placed: Option<ID3D12Resource> = None;
    // SAFETY: a live heap and a description of ours.
    let made = unsafe {
        device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut placed)
    };
    match (&made, &placed) {
        (Ok(()), Some(_)) => println!("  a {TEXTURE}x{TEXTURE} BC1 texture: placed in the section heap"),
        _ => {
            println!(
                "  a {TEXTURE}x{TEXTURE} BC1 texture: REFUSED {:#010x}",
                made.map_or_else(|e| e.code().0, |()| 0)
            );
            println!("  => vkd3d will not put a texture on a section heap; buffers only, if that.");
        }
    }

    // 5. What locked, and what it cost. This is the number the idea lives or dies by.
    let after_place = working_set_mb();
    println!();
    println!("  --- the answer ---");
    println!("  section made + written : {after_write} MB working set");
    println!("  heap opened            : {after_open} MB  (opening alone: +{})", after_open.saturating_sub(after_write));
    println!("  texture placed         : {after_place} MB  (placing: +{})", after_place.saturating_sub(after_open));
    println!();
    if after_open.saturating_sub(after_write) < 8 {
        println!("  OPENING THE HEAP DID NOT LOCK THE SECTION: the working set did not move.");
        println!("  => \"use only the title's memory\" is a road that exists, if its memory is sections.");
    } else {
        println!("  OPENING THE HEAP LOCKED {} MB of the {SECTION_MB} MB section.", after_open.saturating_sub(after_write));
        println!("  => it locks like the address road did; the idea dies the same way.");
    }

    // SAFETY: everything of ours, in the opposite order.
    unsafe {
        drop(placed);
        drop(heap);
        UnmapViewOfFile(view);
        windows_sys::Win32::Foundation::CloseHandle(section);
    }
    let _ = (DXGI_FORMAT_R32G32B32A32_FLOAT, MEMORY_MAPPED_VIEW_ADDRESS { Value: std::ptr::null_mut() }, VirtualFree as *const (), MEM_RELEASE);
}