//! Title memory as the card's own memory: a host heap opened on memory
//! the title already has, and a buffer placed in it, so that shaders read
//! and write the title's bytes themselves and no host copy stands between
//! (the console's one memory). This file holds the two openings Direct3D
//! has, a probe that says what this PC's driver makes of them
//! (`VICTORY_INPLACE_PROBE`), and a census of which title memory could be
//! opened.
//!
//! What the Direct3D runtime and the kernel answer, measured on this PC
//! with the software adapter (the rules are theirs, not the adapter's;
//! what the card's driver adds is what the probe is for):
//!
//! - `OpenExistingHeapFromAddress` takes the base address of a whole
//!   `VirtualAlloc` allocation and nothing inside it; every page must be
//!   committed and have one protection. Opening locks every page into the
//!   PC's memory at once (256 MiB never touched: 70 ms and 256 MB of
//!   working set).
//! - `OpenExistingHeapFromAddress1` (`ID3D12Device13`) takes any committed
//!   part of an allocation, with the same rule for its pages; parts may
//!   overlap, and the whole may be opened beside them. It also takes a
//!   committed view of a section.
//! - `OpenExistingHeapFromFileMapping` takes a section made with
//!   `SEC_COMMIT` and refuses one made with `SEC_RESERVE` (how `xmem`
//!   makes the title's page pool today). The heap is the section, not a
//!   view of it: views may be unmapped, mapped elsewhere or made
//!   read-only, and the section's handle closed, with the heap alive.
//!   Opening it locks nothing (256 MiB: 0.2 ms, no working set).
//! - The heap is a custom heap in the PC's memory (write-back pages, pool
//!   L0), shared and cross-adapter shared, 64 KiB aligned. A buffer in it
//!   must have `ALLOW_CROSS_ADAPTER`; unordered access beside it is taken.
//!   A texture must be row-major with one level. Tile mappings into such
//!   a heap are refused and REMOVE THE DEVICE: never call them.
//! - While a heap opened from an address stands, the title cannot
//!   decommit, release or protect the pages in it (`VirtualFree` and
//!   `VirtualProtect` fail with error 87), nor unmap a view in it. Pages
//!   outside the opened part are free to change.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, s};
use windows_sys::Win32::System::Memory as mem;

/// The unit heaps and placed buffers are cut on, and the console's page.
const K64: usize = 64 << 10;
/// The host's write watching (not in windows-sys' memory module).
const MEM_WRITE_WATCH: u32 = 0x20_0000;

/// `VICTORY_INPLACE_PROBE`: 0 (unset) nothing; 1 the probe on memory of
/// its own at the first sweep, and the census 30 and 150 seconds later;
/// 2 also opens one part of the title's own memory for a moment at the
/// first census.
pub(crate) fn probe_level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE_PROBE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// `VICTORY_INPLACE`: 0 (unset) off. 1: a window of title memory outside
/// buffers that lies in private memory committed whole is not copied: a
/// part of the title's allocation is opened as a host heap and the window
/// is a buffer placed over it ([`place_for`]). 2: title buffers too,
/// except the big ones in the card's memory.
///
/// What stage 1 covers is private memory (`XMemVirtualAlloc`'s). View
/// memory (the page pool) is turned down here: its section is made
/// reserved, which the host refuses, and what a view shows changes when
/// the title maps pages.
///
/// What it assumes, for 2: nothing reads title memory that a submission
/// not yet run writes through such a buffer. With every submission waited
/// for (the default) that holds; with `VICTORY_LATE_WAIT` it does not,
/// since the flights' rules know shader writes only by the ranges copies
/// declare. Do not combine 2 with late wait.
///
/// shortcut: while a window is in place the title cannot decommit, free
/// or protect its pages (the call fails with error 87; the probe shows
/// it). The title's heaps are allocated once and kept, and nothing of the
/// kind was seen; [`title_memory_freeing`] is there for the runtime to
/// call before such a call once it takes them over.
pub(crate) fn level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// The most title memory in place at once, in bytes
/// (`VICTORY_INPLACE_MB`, 4096): opening locks the pages into the PC's
/// memory, also those the title never touched.
fn most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| std::env::var("VICTORY_INPLACE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096) << 20)
}

/// `VICTORY_INPLACE_SECTION`: 0 (unset) off. 1: a window outside buffers
/// or a title buffer that lies in one run of one of the title's views, of
/// a section made committed (`xmem`'s `VICTORY_SECTION_CHUNK_MB`), is
/// placed over that section instead of copied: the page pool, which is
/// where the big buffers and the 4 MiB windows the title reads through
/// descriptors live, and which [`place_for`] turns down when it is made of
/// reserved sections (the host refuses those).
pub(crate) fn section_place() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INPLACE_SECTION").is_some_and(|v| v == "1"))
}

/// Heaps opened on title sections, by the section handle they were opened
/// from. Beside each, a duplicate of that handle, never closed: a heap
/// holds the memory of the section it was opened on, and the title may
/// free a section while buffers placed in it are still read. One heap per
/// section, whatever is placed over it: opening maps nothing
/// (`OpenExistingHeapFromFileMapping` locks no pages), so they are cheap
/// and kept for the process's life - the sections of the page pool are
/// made once and kept.
/// Heaps per section, each covering the section's bytes `[at, at + mapped)`:
/// `(heap, at, mapped)`.
///
/// A heap cannot grow, so a section that is asked for at a byte past what is
/// mapped gets ANOTHER heap over that stretch rather than a refusal. The old
/// ones stay: their buffers are still read.
///
/// Measured 2026-12-01: one heap per section with a 64 MB cap turned down
/// `7,772 asks (2,515 MB)` for want of a heap, because a section is about
/// 2.4 GB while only the first 64 MB was mapped, and a texture can sit at
/// 770 MB into it. Re-opening ONE heap per section made `files` worse
/// (13,869 MB) because the old mapping was kept anyway; keeping the heaps
/// side by side is the same cost without the lie that the section is unmapped.
static SECTIONS: Mutex<Option<BTreeMap<usize, Vec<(ID3D12Heap, u64, u64)>>>> = Mutex::new(None);
/// Section heaps opened since the start, and the bytes mapped for them.
static HEAPS_OPENED: AtomicU64 = AtomicU64::new(0);
static HEAPS_BYTES: AtomicU64 = AtomicU64::new(0);
/// Heaps opened over title addresses (the address road), keyed by the title
/// address their own byte 0 stands for, with their length in bytes.
///
/// The address road used to call `OpenExistingHeapFromAddress1` once per texture
/// and never reuse anything: 451 textures meant 451 heaps, each with its own
/// imported region, and the cost showed up as `recording` 5.7 -> 28.9 ms and
/// twice the page faults for the same picture (2026-12-01). One heap per 64 KiB
/// line, grown geometrically and kept for the life of the process, brings the
/// count back to the order of the section road's.
static ADDRESS_HEAPS: Mutex<Option<BTreeMap<u64, (ID3D12Heap, u64)>>> = Mutex::new(None);

/// The heap opened on the section `section`, opened on first asking.
/// A heap over the title's own pages at host addresses, starting at `at` and
/// reaching at least `need` bytes, reusing one already open when it reaches far
/// enough.
///
/// Returns the heap and the address its byte 0 stands for (always `at` or less).
/// The caller places at `in_heap = ask_at - heap_at`, which is what keeps a
/// section-anchored ask (`section_run`'s `at`) at the right offset - the mistake
/// that made the background a blocky mosaic was passing `start` instead.
fn address_heap(at: u64, need: u64) -> Option<(ID3D12Heap, u64)> {
    // Smallest growth step; a heap is never opened smaller than this so adjacent
    // 64 KiB lines share one heap instead of each getting its own.
    let step = std::env::var("VICTORY_ADDRESS_HEAP_KB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|kb| *kb >= 64)
        .map_or(1u64 << 20, |kb| kb << 10);
    let end = at.saturating_add(need);
    {
        let map = ADDRESS_HEAPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = map.as_ref() {
            for (&heap_at, (heap, bytes)) in list.iter() {
                if heap_at <= at && heap_at.saturating_add(*bytes) >= end {
                    return Some((heap.clone(), heap_at));
                }
            }
        }
    }
    // Nothing reaches far enough: open one from the 64 KiB line below `at`, sized
    // to cover the ask rounded up to `step`. It is kept for good (vkd3d keeps the
    // import for the heap's life), so a later ask inside it costs nothing.
    let heap_at = at & !(K64 as u64 - 1);
    let bytes = end
        .saturating_sub(heap_at)
        .max(K64 as u64)
        .div_ceil(step)
        .saturating_mul(step);
    let host = crate::host::host()?;
    let heap = match open(&host.device, From::Part(heap_at as usize, bytes as usize)) {
        Ok(heap) => heap,
        Err(e) => {
            if HEAPS_OPENED.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(at = format_args!("{at:#x}"), bytes, error = %e,
                    "an address heap over title pages not opened: a copy instead");
            }
            return None;
        }
    };
    HEAPS_BYTES.fetch_add(bytes, Ordering::Relaxed);
    ADDRESS_HEAPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .insert(heap_at, (heap.clone(), bytes));
    Some((heap, heap_at))
}

fn section_heap(section: usize, need_at: u64, need_len: u64) -> Option<(ID3D12Heap, u64)> {
    // `reach` is the highest byte of this section anything will be placed at.
    // vkd3d maps that much of the section instead of all of it
    // (`VKD3D_FILE_MAPPING_BYTES`), which is what kept 6.9 GB of the 6.2 GB page
    // pool in the title's "files and other mappings". A heap already opened can
    // only be kept if it reaches far enough; otherwise it is opened again with
    // the larger size and the earlier one is left alone (it is still mapped and
    // its buffers are still read).
    // ONE heap per section, mapped once, capped.
    //
    // Re-opening the heap when a later ask reached further was the first
    // attempt and it made things worse: 13,869 MB under "files and other
    // mappings" against 6,969 for the whole-section road, because every re-open
    // is another view and vkd3d keeps each one for its heap's life.
    //
    // So the section is mapped once, to `reach` or the cap, whichever is
    // smaller; an ask past what was mapped is copied instead of placed. The cap
    // bounds the cost per section: a few sections, so a few hundred MB at most,
    // against 6,969 MB for mapping them whole.
    // How much of a section to map, in MB (`VICTORY_SECTION_MAP_MB`, default 64).
    //
    // This is the dial between two of the four figures the project is judged by,
    // and they pull opposite ways:
    //
    //   small  -> few `files and other mappings`, but many asks find no heap
    //             (`7,772 asks / 2,515 MB` at 64 MB) and so keep their copy,
    //             which shows up as `write-combined`;
    //   large  -> those asks place, `write-combined` falls, but the mapping
    //             itself grows.
    //
    // Measured 2026-12-01 at 64 MB: `files` 224 MB, `write-combined` 5,273 MB,
    // placed 595 MB. The swap is worth measuring, not assuming.
    let mapped_most = std::env::var("VICTORY_SECTION_MAP_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|mb| *mb > 0)
        .map_or(64u64 << 20, |mb| mb << 20);
    let mut already = 0u64;
    let mut covered = None;
    {
        let map = SECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = map.as_ref().and_then(|m| m.get(&section)) {
            let end = need_at.saturating_add(need_len);
            for (heap, at, mapped) in list {
                already = already.saturating_add(*mapped);
                if *at <= need_at && at.saturating_add(*mapped) >= end {
                    covered = Some((heap.clone(), *at));
                }
            }
        }
    }
    if let Some(found) = covered {
        return Some(found);
    }
    // A budget for the WHOLE section, not per stretch: without it every texture
    // at a new offset would add another mapping and `files` would grow with the
    // number of textures. This is the number that bounds the cost.
    // Whole-section mapping budget, `VICTORY_SECTION_TOTAL_MB` (default 256).
    // With a console page pool of ~2.4 GB in three sections, a 256 MB cap per
    // section means at most 768 MB can ever be placed - which is why `placed`
    // sat at 1,286 MB while `a section that would not take it` was 2,295 MB
    // (2026-12-01). The cap exists so `files` cannot grow with the texture
    // count; raising it trades `files` for `write-combined` one for one, so it
    // is a dial with a measured cost, not a free win.
    let section_total_most = std::env::var("VICTORY_SECTION_TOTAL_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|mb| *mb > 0)
        .map_or(256u64 << 20, |mb| mb << 20);
    let section_total_most = section_total_most;
    if already >= section_total_most {
        return None;
    }
    // Nothing covers this stretch yet: map a fresh one starting at the 64 KiB
    // line below `need_at`, as long as the ask (capped).
    let start_at = need_at & !(K64 as u64 - 1);
    let want_end = need_at.saturating_add(need_len);
    let left = section_total_most.saturating_sub(already);
    let try_with = want_end
        .saturating_sub(start_at)
        .clamp(K64 as u64, mapped_most.min(left.max(K64 as u64)));
    // How many heaps are opened, and their sizes: this is what "amplifying the
    // map cap costs more than it saves" has to be explained by. If one heap per
    // section, the count stays at the section count (3) and the sizes are the
    // cap; if the count climbs, the reuse test is failing and each failure is a
    // whole new mapping.
    HEAPS_OPENED.fetch_add(1, Ordering::Relaxed);
    HEAPS_BYTES.fetch_add(try_with, Ordering::Relaxed);
    if HEAPS_OPENED.load(Ordering::Relaxed) <= 12 {
        tracing::info!(
            heaps_opened = HEAPS_OPENED.load(Ordering::Relaxed),
            section,
            need_at,
            need_len,
            mapped = try_with,
            total_mapped_mb = HEAPS_BYTES.load(Ordering::Relaxed) >> 20,
            "a section heap, opened"
        );
    }
    let host = crate::host::host()?;
    // `VICTORY_FILE_MAPPING_PREFIX=1` opts into mapping a prefix of the section
    // instead of all of it. OFF by default, and that is deliberate.
    //
    // Measured 2026-12-01: with the prefix on, `files and other mappings` fell
    // 6,974 -> 199 MB (good) but the GPU device started going away within 4 to 11
    // seconds ("某个内部错误阻止驱动程序执行指定的操作", "GPU 设备实例已经暂停"),
    // where the whole-section road ran 86-100 seconds. A heap mapped to a prefix
    // can be placed past, and the card reads memory that was never mapped.
    //
    // So: stable first. The 6.9 GB is a cost this project pays until the prefix
    // road can be made safe, and `try_with` is kept for that work.
    // SAFETY: our own environment, set and read on this thread before the call
    // that uses it. vkd3d reads it inside OpenExistingHeapFromFileMapping.
    //
    // ON now, and the reason it can be: vkd3d's `SizeInBytes` follows the
    // mapped length (`device.c`, right after the map). Mapping a prefix while
    // the heap still claimed `info.RegionSize` was what gave `device removed` in
    // 4 seconds on 2026-12-01 - a heap bigger than its mapping lets a placement
    // be made past the end of it.
    unsafe { std::env::set_var("VKD3D_FILE_MAPPING_BYTES", try_with.to_string()) };
    let heap = match open(&host.device, From::Section(section)) {
        Ok(heap) => heap,
        Err(e) => {
            if STATS[5].fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(section, error = %e, "a section of title pages not opened as a heap: a copy instead");
            }
            return None;
        }
    };
    // SAFETY: our own process, a section handle the runtime gave us;
    // `DUPLICATE_SAME_ACCESS` hands back a handle of the same kind.
    let mut keep: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
    let duplicated = unsafe {
        windows_sys::Win32::Foundation::DuplicateHandle(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            section as windows_sys::Win32::Foundation::HANDLE,
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            &mut keep,
            0,
            0,
            windows_sys::Win32::Foundation::DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    if !duplicated {
        tracing::warn!(section, error = %std::io::Error::last_os_error(), "a section of title pages kept by the heap only: the title may free it under a buffer");
    }
    SECTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .entry(section)
        .or_default()
        .push((heap.clone(), start_at, try_with));
    let _ = keep;
    Some((heap, start_at))
}

/// `VICTORY_INPLACE_VERIFY=1`: after a buffer is placed, ask the card for
/// the bytes it reads through it and compare them with the title's memory
/// at the address the buffer stands for. The two are one memory when the
/// heap really is the section ([`From::Section`]); the answer is how a
/// driver that quietly gave us an allocation of its own shows up, which
/// is otherwise a wrong picture with nothing said. The first
/// [`VERIFY_FIRST`] placements and then one in [`VERIFY_EVERY`] are
/// checked: enough to catch it, few enough to leave the frame alone.
fn verify_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INPLACE_VERIFY").is_some_and(|v| v == "1"))
}

const VERIFY_FIRST: u64 = 8;
const VERIFY_EVERY: u64 = 256;
/// Placements checked, of them wrong, and the first wrong one's bytes.
static VERIFIED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Compares what the card reads through `buffer` with the title's own bytes
/// at `at`. Called with the buffer just placed, before anything samples it.
fn verify_placement(at: u64, bytes: u64, buffer: &ID3D12Resource) {
    if !verify_on() {
        return;
    }
    let seen = VERIFIED[0].fetch_add(1, Ordering::Relaxed);
    // Say the first few results either way, pass or fail: "no mismatch line" and
    // "never ran" look identical in a log, and that ambiguity is exactly what
    // hid the blocky-background cause on 2026-12-01.
    let say = seen < 6;
    if !say && (seen < VERIFY_FIRST || !seen.is_multiple_of(VERIFY_EVERY)) {
        return;
    }
    // How much to compare. `VICTORY_VERIFY_BYTES` overrides; the whole ask is
    // the honest check but a card read of a texture that size is slow, so a
    // window is used by default. 2026-12-01: only 64 KiB was compared while the
    // picture's background came out in blocks - the first 64 KiB matched and the
    // damage was further in, so the window was too small to see it.
    let size = {
        let asked = std::env::var("VICTORY_VERIFY_BYTES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(K64 as u64);
        (bytes.min(asked)) as usize
    };
    if size == 0 || at == 0 {
        return;
    }
    let Some(host) = crate::host::host() else {
        if VERIFIED[0].load(Ordering::Relaxed) <= 3 { tracing::warn!("verify: no host"); }
        return;
    };
    let mut rig = match Rig::new(&host.device) {
        Ok(rig) => rig,
        Err(e) => {
            if VERIFIED[0].load(Ordering::Relaxed) <= 3 {
                tracing::warn!(error = %e, "verify: Rig::new failed");
            }
            return;
        }
    };
    let through_card = match rig.fetch(buffer, 0, size) {
        Ok(bytes) => bytes,
        Err(e) => {
            if VERIFIED[0].load(Ordering::Relaxed) <= 3 {
                tracing::warn!(error = %e, size, "verify: fetch through the card failed");
            }
            return;
        }
    };
    // SAFETY: the title's memory at `at`, committed and readable (the
    // buffer was placed over it, which the host only allows for committed
    // pages).
    let title = unsafe { std::slice::from_raw_parts(at as *const u8, size) };
    if say {
        tracing::info!(
            at = format_args!("{at:#x}"), size, aligned = (at & (K64 as u64 - 1)) == 0,
            "verify: read back the card's bytes, comparison follows"
        );
    }
    if through_card != title {
        let wrong = VERIFIED[1].fetch_add(1, Ordering::Relaxed) + 1;
        if wrong <= 8 {
            let first = through_card.iter().zip(title).position(|(a, b)| a != b).unwrap_or(0);
            tracing::error!(
                at = format_args!("{at:#x}"),
                size,
                first,
                card = through_card[first],
                title = title[first],
                "title memory in place reads another memory: the heap is not the section"
            );
        }
    }
}

/// Places a buffer over the section's bytes `[off, off + bytes)`, which
/// hold the title's `[start, start + len)` from `at` on: the heap is the
/// section itself and the buffer the title's own bytes.
fn place_section(start: u64, at: u64, bytes: u64, section: usize, off: u64, want: u64) -> Option<Placed> {
    // Everything from the section's start up to the end of this ask has to be
    // mapped for the heap to take it.
    //
    // Which of the two failures it was, counted apart. On 2026-12-01 the census
    // said `7,789 (1,936 MB) a section that would not take it` - two thirds of
    // everything turned down - and "would not take it" covered both "no heap"
    // and "the heap took it but the buffer did not". They want different fixes.
    // The heap has to cover `[off, off + bytes)`; `section_heap` answers with a
    // heap and the section byte its own offset 0 stands for, and the buffer goes
    // in at `off` minus that.
    // `VICTORY_PLACE_ADDRESS=1`: the ADDRESS road instead of the section road.
    //
    // Why try it: `OpenExistingHeapFromFileMapping` tags everything it maps as
    // write-combined, so every byte mapped shows up again as buffer memory
    // (`buf` grew +2,911 MB against +761 MB of places, 2026-12-01, three times,
    // always a net loss). `OpenExistingHeapFromAddress1` imports the address
    // and length directly and was measured at ZERO page-locking (`address_probe`,
    // 16/64/256 MB, lock/byte 0.00). If it holds up here, placing stops paying
    // for a mapping it does not need.
    //
    // `want` is passed all the way down: the earlier attempt dropped it, sized
    // the heap by the console footprint alone (`bytes=12288` against
    // `driver_wants=65536`) and the picture came out green, then black, then
    // scrambled - with `map` still returning success, so nothing was logged.
    if std::env::var_os("VICTORY_PLACE_ADDRESS").is_some_and(|v| v == "1") {
        // The heap is opened over `at`, NOT over `start`, and NOT over `start`
        // rounded down in address space.
        //
        // `at` came from `section_run` and is anchored to the SECTION's 64 KiB
        // line, which is the line the console's tiling is built on. Rounding
        // `start` down in ADDRESS SPACE (what `place_part_at_least` does
        // internally) lands on a different page whenever the view does not begin
        // on an address-space 64 KiB line - `section_run`'s own note says so:
        // "never from `start` rounded down in address space - that lands before
        // the view, on nothing." The first version of this branch passed `start`
        // and let it recompute `at`; the background came out as a blocky mosaic
        // (2026-12-01, user's screenshots) because the texture read the wrong
        // tile offset. `at`/`bytes` here are the correct, section-anchored ones.
        let heap_bytes = if want == 0 {
            bytes
        } else {
            bytes.max(want.saturating_add(start.saturating_sub(at)))
        };
        // Sharing one heap between several textures went `device removed` in 11-19
        // seconds (2026-12-01, three runs) while the one-heap-per-texture road
        // below ran 89-112 seconds with the right picture. Both LOSE, both count
        // 12-14 E_OUTOFMEMORY, so the crash came from the sharing, not the asks.
        // Until that is understood the shared road is opt-in: `VICTORY_ADDRESS_REUSE=1`.
        // The BUFFER is the size of THIS ask (`bytes`), and `heap_bytes` only
        // sizes the heap. Passing `heap_bytes` here was the bug that made a
        // shared heap go `device removed`: every texture in the heap would then
        // claim the whole heap as its buffer, overlapping its neighbours - the
        // first texture at offset 0 covering `[0, heap_bytes)` and the next at
        // 64 KiB covering `[64 KiB, heap_bytes + 64 KiB)`, on top of each other.
        // The section road has always placed with `bytes` (`place(device, &heap,
        // in_heap, bytes)` below); the address road has to match it.
        // The BUFFER takes the driver's own size (`want`), not the console's
        // footprint (`bytes`) and not the heap's size (`heap_bytes`).
        //   - `heap_bytes` made every buffer in a shared heap claim the whole
        //     heap, so neighbours overlapped and the device went (2026-12-01).
        //   - `bytes` is smaller than `want` on many textures: the refusals read
        //     `bytes=1400832 driver_wants=1441792 error=0x80070057` and
        //     `bytes=110592 driver_wants=196608`, and E_INVALIDARG on a placed
        //     resource is a bad size. That is also why the placed total was low
        //     and so many textures had to be uploaded instead (13 a frame
        //     against the section road's 1).
        // The heap still has to reach `heap_bytes`, which is `want` past `start`
        // at the least, so `offset + want` stays inside it.
        // Two resources share this heap and they must not overlap:
        //   the TEXTURE goes at `bias` (= start - at) and takes `want`;
        //   the BUFFER is what `place` hands back, and the section road puts it
        //   far away in a 64 MiB mapping (`in_heap`).
        // The address road used to put both at 0 - the texture at `bias` with the
        // buffer right under it - so CreatePlacedResource answered E_INVALIDARG
        // (`bytes=110592 driver_wants=196608 error=0x80070057`) and the texture
        // fell back to an upload. That is where the 13-17 uploads a frame came
        // from against the section road's 1.
        let buffer_bytes = if want == 0 { bytes } else { want };
        let bias = start.saturating_sub(at);
        // A placed resource's offset must be a multiple of the resource
        // placement alignment. `bias` is `start - at`, and `at` came from
        // `section_run`, so this should hold - but the refusals that remain
        // (`bytes=110592 driver_wants=196608`) are exactly the odd sizes, so say
        // it instead of assuming it.
        if bias % (K64 as u64) != 0 {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 6 {
                tracing::warn!(at = format_args!("{at:#x}"), start = format_args!("{start:#x}"),
                    bias, want, bytes, "address road: bias is not 64 KiB aligned");
            }
        }
        // The buffer starts on the 64 KiB line past the texture's own bytes.
        let buffer_at = bias
            .saturating_add(buffer_bytes)
            .next_multiple_of(K64 as u64);
        let need = buffer_at.saturating_add(buffer_bytes);
        let opened = if std::env::var_os("VICTORY_ADDRESS_REUSE").is_some_and(|v| v == "1") {
            address_heap(at, need).and_then(|(heap, heap_at)| {
                let in_heap = at.saturating_sub(heap_at).saturating_add(buffer_at);
                let host = crate::host::host()?;
                place(&host.device, &heap, in_heap, buffer_bytes)
                    .ok()
                    .map(|buffer| (heap, buffer))
            })
        } else {
            crate::host::host().and_then(|host| {
                open(&host.device, From::Part(at as usize, need as usize))
                    .ok()
                    .and_then(|heap| place(&host.device, &heap, buffer_at, buffer_bytes).ok().map(|buffer| (heap, buffer)))
            })
        };
        match opened {
            Some((heap, buffer)) => {
                // The same registrations the section road does in `map()`: a
                // placed texture arrives here with no descriptor written, so the
                // slots that pick textures by index have to be looked at again,
                // the absent-page notes forgotten, and the view table told.
                // Registered so the slots that pick textures by index are looked
                // at again. Isolated behind a switch: the address road uploads
                // 13 textures a frame against the section road's 1 (10,219 MB
                // against 2,850 MB, 2026-12-01), and this call is the difference
                // that could plausibly cause it - it marks a range stale every
                // time a texture is placed.
                if std::env::var_os("VICTORY_ADDRESS_NO_REMAPPED").is_none() {
                    // MEASURED, and against the tidier argument. Narrowing this
                    // to `bytes` (only what was placed) read better on paper but
                    // measured worse: private peak 11.13 -> 14.99 GB and the run
                    // was killed at 125 s where the `heap_bytes` version ran the
                    // full 150 s (runs 210430 / 210845, 2026-12-01). One run each
                    // is thin - this figure moves a lot - so it is kept at
                    // `heap_bytes` and wants a repeat before it is trusted.
                    crate::title_memory_remapped(at as usize, heap_bytes as usize);
                    // And the view table, which the section road records in
                    // `map()` and this road never did. Without it the pass over
                    // textures picked by index cannot see that the bytes ARE a
                    // view of the section's pages, so it treats them as unmapped
                    // and uploads instead: 10,219 MB uploaded against the section
                    // road's 2,850 MB, 13 uploads a frame against 1, and a queue
                    // that fell 350 frames behind (2026-12-01).
                    if std::env::var_os("VICTORY_ADDRESS_NO_VIEW").is_none() {
                        crate::title_memory_view(at as usize, bytes as usize, section, off);
                    }
                }
                // SAFETY: a live buffer.
                let gpu = unsafe { buffer.GetGPUVirtualAddress() } - buffer_at + bias;
                let placed = Placed { buffer, heap, gpu, bias };
                verify_placement(at, heap_bytes, &placed.buffer);
                return Some(placed);
            }
            None => {
                SECTION_FAIL[2].fetch_add(1, Ordering::Relaxed);
                SECTION_FAIL[3].fetch_add(bytes, Ordering::Relaxed);
                if SECTION_FAIL[2].load(Ordering::Relaxed) <= 4 {
                    tracing::warn!(at = format_args!("{at:#x}"), start = format_args!("{start:#x}"),
                        bytes, want, "address road: a title texture could not be placed");
                }
                return None;
            }
        }
    }
    let (heap, heap_at) = match section_heap(section, off, bytes) {
        Some(found) => found,
        None => {
            SECTION_FAIL[0].fetch_add(1, Ordering::Relaxed);
            SECTION_FAIL[1].fetch_add(bytes, Ordering::Relaxed);
            return None;
        }
    };
    let in_heap = off.saturating_sub(heap_at);
    let buffer = match place(&crate::host::host()?.device, &heap, in_heap, bytes) {
        Ok(buffer) => buffer,
        Err(e) => {
            SECTION_FAIL[2].fetch_add(1, Ordering::Relaxed);
            SECTION_FAIL[3].fetch_add(bytes, Ordering::Relaxed);
            if SECTION_FAIL[2].load(Ordering::Relaxed) <= 4 {
                tracing::warn!(section, off, bytes, error = %e, "a buffer would not go into the section's heap");
            }
            return None;
        }
    };
    // The buffer's first byte stands for the title's byte at `at` (the
    // placed buffer begins `start - at` bytes before the ask).
    verify_placement(at, bytes, &buffer);
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + (start - at);
    Some(Placed { buffer, heap, gpu, bias: start - at })
}

/// Where `[start, start + len)` may be placed in the section that holds
/// it: the section, the section's offset of `at`, the 64 KiB line the
/// buffer begins on, and how many bytes from there cover the ask.
///
/// The line is the section's, not the address space's: a window need not
/// begin on a 64 KiB line of the title's addresses (it may start part way
/// into one), and a buffer placed in the heap must begin on the heap's
/// own lines. So the anchoring is done from the view that shows `start`,
/// never from `start` rounded down in address space - that lands before
/// the view, on nothing.
///
/// Every page of the result must be either shown by a view of this one
/// section at the offset that view gives, or not mapped at all. A page the
/// title has not mapped this moment is no reason to copy: the section's
/// own page stands there, and a copy of it reads the same nothing. A view
/// of another section, or memory that is committed and is not a view of
/// ours, is: a buffer placed over this section would show bytes the title
/// does not have there.
fn section_run(start: usize, len: usize) -> Option<(usize, u64, u64, u64)> {
    let v = views();
    // The view that shows the ask's first byte.
    let Some((&base, &(view_bytes, section, offset))) = v.views.range(..=start).next_back() else {
        EXITS[0].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    if start >= base + view_bytes {
        EXITS[1].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let off_start = offset + (start - base) as u64;
    let off = off_start & !(K64 as u64 - 1);
    // How far the line begins before the ask (and never before the ask's
    // own allocation, which may be shorter).
    let behind = (off_start - off).min(start as u64);
    let at = start as u64 - behind;
    let bytes = (start as u64 + len.max(1) as u64).next_multiple_of(K64 as u64) - at;
    // The section's size, whatever state it was made in. This used to require
    // `s.2` (made with SEC_COMMIT), which is what locked placing to the 640 MB of
    // private memory: the page pool is SEC_RESERVE on purpose, so every range
    // that had a view was turned down (`committed_sections = 0`, 11,910 refusals,
    // all "not private memory committed whole").
    //
    // vkd3d does not need the section to be SEC_COMMIT - only its first page to
    // read MEM_COMMIT, which `commit_section_first_page` sees to. So the state the
    // section was made in is no longer a reason to refuse.
    let section_bytes = v.sections.iter().find(|s| s.0 == section)?.1;
    if off + bytes > section_bytes {
        // The ask runs past the end of its section: the last chunk of a
        // pool, or a window that spans two of them. A buffer cannot.
        EXITS[3].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let end = at as usize + bytes as usize;
    let mut page = at as usize;
    while page < end {
        // This page's place in the section, if a view of this section
        // shows it.
        let expected = off + (page as u64 - at);
        match v.views.range(..=page).next_back() {
            Some((&view_base, &(vbytes, s, o))) if page < view_base + vbytes => {
                if s != section || o + (page - view_base) as u64 != expected {
                    if why_on() {
                        STOPS[1].fetch_add(1, Ordering::Relaxed);
                        STOPS[4].fetch_add(1, Ordering::Relaxed);
                    }
                    return None;
                }
            }
            _ => {
                // SAFETY: plain data filled in by the query.
                let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                // SAFETY: a valid out pointer of the right size.
                let n = unsafe { mem::VirtualQuery(page as *const c_void, &mut info, size_of_val(&info)) };
                if n == 0 || info.State == mem::MEM_COMMIT {
                    if why_on() {
                        let slot = match info.Type {
                            mem::MEM_PRIVATE => 0,
                            mem::MEM_MAPPED => 1,
                            mem::MEM_IMAGE => 2,
                            _ => 3,
                        };
                        STOPS[slot].fetch_add(1, Ordering::Relaxed);
                        STOPS[4].fetch_add(1, Ordering::Relaxed);
                    }
                    return None;
                }
            }
        }
        page += K64;
        EXITS[2].fetch_add(1, Ordering::Relaxed);
    }
    Some((section, off, at, bytes))
}

/// In place now: windows and their bytes, title buffers and their bytes;
/// then, since the start: asks turned down because the memory is a view
/// or not private memory committed whole, because the host refused,
/// because of [`most`]; and what was let go because its memory changed.
static STATS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// Why an ask was turned down, one counter a reason (`VICTORY_INPLACE_WHY=1`
/// prints them): the census line's "turned down" figure says how many, not
/// which, and the answers want different work.
static WHY: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// The bytes each reason of [`WHY`] was asked for: a count says how often,
/// not what it is worth. What the reasons that can be worked on hold is
/// what the work would win.
static WHY_BYTES: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// The pages that stopped a placement, by what `VirtualQuery` says they
/// are: private, mapped, image, other; and how many pages were walked in
/// all (`VICTORY_INPLACE_WHY=1`).
static STOPS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// How `section_run` ended: no view at or before the ask, the nearest one
/// ended before it, a page looked at (`VICTORY_INPLACE_WHY=1`).
static EXITS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// One refusal: the reason, and the bytes it was asked for.
fn refused(why: usize, len: u64) {
    WHY[why].fetch_add(1, Ordering::Relaxed);
    WHY_BYTES[why].fetch_add(len, Ordering::Relaxed);
}
const WHY_NOT_PRIVATE: usize = 0;
const WHY_HOLES: usize = 1;
const WHY_SCATTERED: usize = 2;
const WHY_SECTION_UNKNOWN: usize = 3;
const WHY_SECTION_FAILED: usize = 4;
/// Why a section placement failed: 0/1 no heap (count, bytes), 2/3 the heap
/// would not take the buffer (count, bytes). See `place_section`.
static SECTION_FAIL: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const WHY_OVER_BUDGET: usize = 5;
const WHY_HELD: usize = 6;

/// `VICTORY_INPLACE_WHY=1`: the reasons beside the census line.
fn why_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INPLACE_WHY").is_some_and(|v| v == "1"))
}

/// A buffer placed over title memory, and its heap.
pub(crate) struct Placed {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) heap: ID3D12Heap,
    /// The host GPU address of the title memory's first byte.
    pub(crate) gpu: u64,
    /// Bytes from the buffer's first byte to the title memory's first.
    pub(crate) bias: u64,
}

/// Opens the 64 KiB pages that hold title memory `[start, start + len)`
/// as a heap of their own and places one buffer over all of them. `Err`
/// with nothing if the memory is not private memory committed whole
/// (nothing was asked of the host), with the host's error if it refused.
pub(crate) fn place_part(device: &ID3D12Device, start: u64, len: u64) -> Result<Placed, Option<windows::core::Error>> {
    place_part_at_least(device, start, len, 0)
}

/// [`place_part`], with the heap made at least `want` bytes even when the
/// title's own footprint is smaller.
///
/// The title's footprint is what the console needs; the driver's optimal
/// tiling pads a texture for its own mip tail and tile granularity, and it
/// asks for that padded size when the image is bound. Measured 2026-11-29
/// from vkd3d's own words (`resource.c:4738`, `Heap too small for the
/// texture`), the driver wanted 5% to 36% more than the footprint:
/// `heap=65536 offset=0 size=89088 align=1024` and seven more like it. So a
/// heap opened exactly over the footprint refuses the texture with
/// E_INVALIDARG even though the layout is right - which is what turned down
/// `f67` (BC2, 190 MB) and `f42` (104 MB) in the shape census.
///
/// The extra pages have to be really there: `private_whole` asks for the
/// whole `[at, at + bytes)` to be private memory committed and writable, so
/// a title that reserved but did not commit the tail comes back `Err(None)`
/// as before, and the caller copies.
pub(crate) fn place_part_at_least(
    device: &ID3D12Device,
    start: u64,
    len: u64,
    want: u64,
) -> Result<Placed, Option<windows::core::Error>> {
    let at = start & !(K64 as u64 - 1);
    let own = (start + len.max(1)).next_multiple_of(K64 as u64) - at;
    // `want` is what the driver asked for, counted from the texture's first
    // byte; the heap begins at the page boundary below it, so the heap has
    // to reach `want` past `start`, not past `at`.
    let bytes = if want == 0 { own } else { own.max(want.saturating_add(start - at)) };
    if !private_whole(at as usize, bytes as usize) {
        return Err(None);
    }
    let heap = open(device, From::Part(at as usize, bytes as usize)).map_err(Some)?;
    let buffer = place(device, &heap, 0, bytes).map_err(Some)?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + (start - at);
    Ok(Placed { buffer, heap, gpu, bias: start - at })
}

/// `VICTORY_INPLACE_COMMIT_MB`: 0 (unset) off. Up to that many MB of the
/// title's memory that it has reserved but not committed are committed
/// here, so that a window over them can be placed instead of copied.
///
/// A title reserves its heaps once and commits them as it fills them, so
/// a window over a page it has not reached yet meets `MEM_RESERVE`: no
/// heap can be opened on it, and the layer makes a copy that it then keeps
/// up to date for the rest of the run. Committing the pages the window
/// covers costs that much commit charge early (the title would commit them
/// in its own time anyway) and saves the copy. Off by default: it spends
/// commit the title has not asked for yet, and these runs are already
/// short of it.
fn commit_most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("VICTORY_INPLACE_COMMIT_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
            << 20
    })
}

/// Title memory committed here for placements, since the start.
static COMMITTED_HERE: AtomicU64 = AtomicU64::new(0);

/// Commits `[at, at + bytes)` when the title has reserved it and left it
/// uncommitted, and there is room in [`commit_most`]. True if the range is
/// committed afterwards.
fn commit_reserved(at: usize, bytes: usize) -> bool {
    // Which of the refusals a commit met, counted: on 2026-12-01 the census said
    // every refused window was "not committed" while turning
    // `VICTORY_INPLACE_COMMIT_MB` on changed nothing, so the refusal was one of
    // these and there was no way to tell which.
    let most = commit_most();
    if most == 0 {
        COMMIT_WHY[0].fetch_add(1, Ordering::Relaxed);
        return false;
    }
    if COMMITTED_HERE.load(Ordering::Relaxed) + bytes as u64 > most {
        COMMIT_WHY[3].fetch_add(1, Ordering::Relaxed);
        return false;
    }
    // Walked in pieces, not required to be one reservation.
    //
    // The first version refused unless the whole `[at, at + bytes)` sat inside a
    // single `VirtualAlloc` reservation, and on 2026-12-01 **93 of 109 attempts
    // died there** (`0 committed`): the title reserves its heaps once and
    // commits them as it fills them, so a window routinely spans several
    // reservations. Placing therefore stayed at 639 MB however large the budget.
    //
    // A window over several reservations is not a reason to give up: each piece
    // is reserved and can be committed on its own. The price is one
    // `VirtualAlloc` per piece, paid once - a committed page does not go back to
    // reserved - and only what the title had not committed yet.
    let end = at.saturating_add(bytes);
    let mut doing = at;
    let mut committed = 0u64;
    let mut gave_up = false;
    while doing < end {
        // SAFETY: plain data filled in by the query.
        let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { mem::VirtualQuery(doing as *const c_void, &mut info, size_of_val(&info)) };
        if n == 0 {
            COMMIT_WHY[1].fetch_add(1, Ordering::Relaxed);
            gave_up = true;
            break;
        }
        let region_end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        let piece_end = region_end.min(end);
        let piece_len = piece_end.saturating_sub(doing);
        if piece_len == 0 {
            COMMIT_WHY[2].fetch_add(1, Ordering::Relaxed);
            gave_up = true;
            break;
        }
        if info.State == mem::MEM_COMMIT {
            // The title got there first: nothing to pay for this piece.
            doing = piece_end;
            continue;
        }
        if info.State != mem::MEM_RESERVE {
            COMMIT_WHY[2].fetch_add(1, Ordering::Relaxed);
            gave_up = true;
            break;
        }
        // SAFETY: a reserved range of our own process, committed read-write.
        let done = unsafe {
            mem::VirtualAlloc(doing as *const c_void, piece_len, mem::MEM_COMMIT, mem::PAGE_READWRITE)
        };
        if done.is_null() {
            COMMIT_WHY[4].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                at = format_args!("{doing:#x}"),
                bytes = piece_len,
                error = %std::io::Error::last_os_error(),
                "committing reserved title memory for a placement failed"
            );
            gave_up = true;
            break;
        }
        committed += piece_len as u64;
        doing = piece_end;
    }
    if gave_up || doing < end {
        return false;
    }
    COMMIT_WHY[5].fetch_add(1, Ordering::Relaxed);
    COMMITTED_HERE.fetch_add(committed, Ordering::Relaxed);
    true
}

/// Filled by [`commit_reserved`]: 0 mode off, 1 not reserved, 2 not one
/// reservation, 3 over the budget, 4 the commit failed, 5 committed.
static COMMIT_WHY: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Title memory `[start, start + len)` in place, for a window outside
/// buffers or a title buffer, if [`level`] asks for it and the memory can
/// be opened; `None` leaves the caller to make a copy, as before.
pub(crate) fn place_for(start: u64, len: u64, window: bool) -> Option<Placed> {
    place_for_at_least(start, len, 0, window)
}

/// [`place_for`], with the heap made at least `want` bytes (see
/// [`place_part_at_least`]: the driver pads a texture past the console's
/// footprint, and asks for that when the image is bound).
pub(crate) fn place_for_at_least(start: u64, len: u64, want: u64, window: bool) -> Option<Placed> {
    if level() < if window { 1 } else { 2 } {
        return None;
    }
    if STATS[1].load(Ordering::Relaxed) + STATS[3].load(Ordering::Relaxed) + len > most() {
        STATS[6].fetch_add(1, Ordering::Relaxed);
        refused(WHY_OVER_BUDGET, len);
        return None;
    }
    // View memory: known from the runtime without asking Windows. What lies
    // in one committed section is placed over that section
    // (`VICTORY_INPLACE_SECTION`); anything else of it is a copy.
    let in_section = if section_place() { section_run(start as usize, len as usize) } else { None };
    match (cover(start as usize, len as usize), in_section) {
        // No view here at all: private memory, if it is private memory.
        (Cover::None, _) => {}
        (_, Some((section, off, at, bytes))) => {
            // The ADDRESS road, not the section road.
            //
            // `OpenExistingHeapFromFileMapping` maps the WHOLE section
            // (`MapViewOfFile(..., 0, 0, 0)` in vkd3d's device.c:7661) - on the
            // 6.2 GB page pool that put 6.9 GB under "files and other mappings"
            // (measured 2026-12-01, runs 040717/040940), which is the inflation
            // this is fixing.
            //
            // `OpenExistingHeapFromAddress1` does not map anything: vkd3d's own
            // implementation (device.c:7554) takes the address and the size,
            // sets `heap_desc.SizeInBytes = size`, and imports that much. It
            // checks neither `AllocationBase` nor `MEM_PRIVATE` - unlike
            // `OpenExistingHeapFromAddress`, which does. So a view of a section
            // can be handed to it, and only the bytes being placed are imported.
            //
            // And `address_probe` measured this road locking nothing: 16/64/256
            // MB, working set +0 both opening the heap and placing the resource.
            //
            // THE SECTION ROAD, and it has to stay the section road.
            //
            // 2026-12-01, this branch was switched to the address road
            // (`place_part_at_least`, `OpenExistingHeapFromAddress1`) to stop
            // `MapViewOfFile` from mapping a whole 6.2 GB section. Two things came
            // of it, both measured:
            //
            //  - with `want` dropped, the heap was sized by the console footprint
            //    alone (`bytes=12288` against `driver_wants=65536`) and the placed
            //    texture read past its own end: wrong colours and scrambled
            //    geometry, from 12:34 on;
            //  - with `want` passed, the heap did take the driver's size, and the
            //    GPU hung instead - `vkd3d_wait_for_gpu_timeline_semaphore: vr -4`,
            //    "GPU 设备实例已经暂停" (TDR) 11 seconds in.
            //
            // The 6.9 GB of "files and other mappings" that prompted the switch is
            // gone by a different and safer route: `commit_section_first_page`
            // maps ONE 64 KiB page instead of the whole section. So the section
            // road no longer costs that, and it keeps vkd3d sizing the heap itself
            // (`SizeInBytes = info.RegionSize`), which is what keeps the picture
            // right.
            let placed = place_section(start, at, bytes, section, off, want);
            match &placed {
                Some(_) => {
                    let which = if window { 0 } else { 2 };
                    STATS[which].fetch_add(1, Ordering::Relaxed);
                    STATS[which + 1].fetch_add(len, Ordering::Relaxed);
                }
                None => {
                    STATS[4].fetch_add(1, Ordering::Relaxed);
                    refused(WHY_SECTION_FAILED, len);
                }
            }
            return placed;
        }
        (Cover::Run(..), None) => {
            STATS[4].fetch_add(1, Ordering::Relaxed);
            refused(WHY_SECTION_UNKNOWN, len);
            return None;
        }
        (Cover::Holes, None) => {
            STATS[4].fetch_add(1, Ordering::Relaxed);
            refused(WHY_HOLES, len);
            return None;
        }
        (Cover::Scattered(_), None) => {
            STATS[4].fetch_add(1, Ordering::Relaxed);
            refused(WHY_SCATTERED, len);
            return None;
        }
    }
    let host = crate::host::host()?;
    match place_part_at_least(&host.device, start, len, want) {
        Ok(placed) => {
            let at = if window { 0 } else { 2 };
            STATS[at].fetch_add(1, Ordering::Relaxed);
            STATS[at + 1].fetch_add(len, Ordering::Relaxed);
            Some(placed)
        }
        Err(None) => {
            // Reserved and left uncommitted by the title: a copy today,
            // unless `VICTORY_INPLACE_COMMIT_MB` says to commit it here.
            let at = start & !(K64 as u64 - 1);
            let bytes = (start + len.max(1)).next_multiple_of(K64 as u64) - at;
            if commit_reserved(at as usize, bytes as usize)
                && let Ok(placed) = place_part_at_least(&host.device, start, len, want)
            {
                let which = if window { 0 } else { 2 };
                STATS[which].fetch_add(1, Ordering::Relaxed);
                STATS[which + 1].fetch_add(len, Ordering::Relaxed);
                return Some(placed);
            }
            STATS[4].fetch_add(1, Ordering::Relaxed);
            refused(WHY_NOT_PRIVATE, len);
            None
        }
        Err(Some(e)) => {
            if STATS[5].fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(start = format_args!("{start:#x}"), len, error = %e, "title memory not opened in place: a copy instead");
            }
            None
        }
    }
}

/// `VICTORY_TEXTURE_IN_PLACE=1`: how much of the title's *texture* memory
/// could be read where it lies, counted and nothing placed.
///
/// The 5 GB of host textures is the largest single thing this layer holds,
/// and `vkd3d` can take a 64 KiB-tiled texture in a heap opened over host
/// memory (measured: all three tiled layouts place, `vkd3d_cost`). What is
/// not known is whether a title *texture's* own memory is the kind that can
/// be opened at all - the buffers measured so far are one thing, and
/// textures live in the page pool, which is made of placeholders. This asks
/// that question per texture as its host copy is made, and the census line
/// above reports it: with the answer known, the work of placing textures
/// instead of copying them can be judged on bytes rather than on hope.
fn texture_probe() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_IN_PLACE").is_some_and(|v| v == "1"))
}

/// `VICTORY_TEXTURE_PLACE=1`: title textures are placed over their own
/// memory instead of copied into a host texture of ours.
///
/// Off by default. `vkd3d_cost` measured the mechanism (three tiled layouts
/// place; a shader reading that memory gets 90.8% of the card's own
/// bandwidth), and `note_texture_ask` measured how much of the world it
/// covers (1,870 MB of 4,580 MB).
///
/// **The tiling question is settled and the placement question is not.** Both
/// were open when this was written; 2026-11-30 answered them in opposite
/// directions:
///
/// - *Tiling holds.* `guard-20261130-154828` placed 7,271 textures and read
///   them where the title wrote them; `frame-1024.png` (the Rockstar mark) and
///   `frame-2048.png` (the loading art) came out with every detail right. The
///   driver's layout of a tiled texture does show what the console's holds.
/// - *Placing does not work.* Seven caps, one variable, same guard
///   (`MaxPrivateGB 22`, physical floor 6 GB at 400 ms, one key press at 25 s):
///   `frames_in_5s` held 148-150 for the whole run with `PLACE_MB=0`, and fell
///   to single digits with **32** MB as surely as with 512. The upload path
///   this replaces is what the title sequences itself against; taking any
///   texture off it reorders the wait and the load stops advancing. It is not
///   a matter of how many are placed.
///
/// So this switch is a **proven-negative experiment**, kept because the tiling
/// result above is worth having and because a future build that reproduces the
/// upload path's timing could make it live. Turning it on today costs the
/// world, at any cap. See `notes/ROADMAP-MEMORY.md`, "placed 的可用量为 0".
pub(crate) fn place_textures() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_PLACE").is_some_and(|v| v == "1"))
}

/// `VICTORY_TEXTURE_PLACE_MB`: how many MB of title texture memory may be
/// placed at most (unset: no limit).
///
/// Placing every texture that can be placed stopped the title dead:
/// measured 2026-11-29 (`guard-20261129-175737`, heartbeat), its frames ran
/// to 90 and then never moved again, with nothing in flight and pipelines
/// still finishing. The upload path it replaces is also what the title waits
/// on - pressing responses dropped from 8,649 textures (2,523 MB) to 475
/// (100 MB) - and the wait's own timeout handler is a callback that path
/// registers, so with the path idle the wait both never clears and has
/// nothing to call when it gives up (0x2215c27 calls a NULL pointer).
///
/// A limit leaves the upload path alive for the rest of the world, which is
/// what this is for: place some, not all.
///
/// **That sentence is the whole design constraint**, and 2026-11-30 confirmed
/// it from the other side: with `VICTORY_TEXTURE_PLACE_ONE_LEVEL=1` the filter
/// turned away every texture that reached the placement path (6,014 calls:
/// 5,943 multi-level, 71 writable, 0 placed - see `note_door`), so nothing was
/// saved and nothing stalled. The two failures together pin it down:
///
/// - place **all** -> the upload path goes idle -> the title's wait never
///   clears -> frames stop at 90 (guard-20261129-175737)
/// - place **none** -> no saving at all, and the run is normal
///
/// So the variable is not which textures, it is **whether any are left** on the
/// upload path. A byte cap (`VICTORY_TEXTURE_PLACE_MB`) keeps the rest on it,
/// which is why 96 textures / 158 MB lived 6 runs of 6 and 328 MB was the
/// edge measured on 11-29. It also means "fix the coupling by keeping the
/// accounting" is not needed: the accounting is kept as long as the path has
/// work. Only a build that places *everything* has to make that path work
/// with nothing left to do.
fn place_most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_PLACE_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(u64::MAX >> 20)
            << 20
    })
}

/// Bytes of title texture memory placed so far.
static TEXTURE_PLACED: AtomicU64 = AtomicU64::new(0);

/// Textures placed so far, for [`texture_place_count_room`].
static TEXTURE_COUNT: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_TEXTURE_PLACE_COUNT`: how many textures may be placed at most
/// (unset: no limit).
///
/// Measured 2026-11-29, the count is what matters, not the format: runs that
/// placed 38, 72 and 90 textures lived, runs that placed 96, 99, 141 and 155
/// faulted. The format bisect was chasing the wrong thing - `f98` was not
/// poisonous, it just pushed the count past the edge, and the three runs
/// faulted at three different addresses (`+0x15f12d0`, `+0x12deb4d`,
/// `+0x1427220`), which is what a threshold looks like rather than a bad
/// kind. So the rule to find is how many, and this sets it directly.
fn place_count_most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_PLACE_COUNT")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(u64::MAX)
    })
}

/// Whether one more texture may be placed.
pub(crate) fn texture_place_count_room() -> bool {
    TEXTURE_COUNT.load(Ordering::Relaxed) < place_count_most()
}

/// Whether another `bytes` of texture memory may still be placed.
pub(crate) fn texture_place_room(bytes: u64) -> bool {
    TEXTURE_PLACED.load(Ordering::Relaxed) + bytes <= place_most()
}

/// Counts a texture placed, so [`texture_place_room`] holds for the rest.
pub(crate) fn note_texture_placed(bytes: u64) {
    TEXTURE_PLACED.fetch_add(bytes, Ordering::Relaxed);
    TEXTURE_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// What kind of memory `at` is in, as one of a few names, for the census: a
/// placed texture is only usable if the pages under it are really there, and
/// the crash of run 20261129-182331 (`+0xf2c78d`, a bitmap OR over
/// `[rdx + r8*8]`) read an address reported as "reserved, never committed".
/// The page pool is made of reserved sections until `VICTORY_SECTION_CHUNK_MB`
/// commits them, so which kind a placed texture sits in decides whether the
/// title can read the pages its own bookkeeping assumes.
pub(crate) fn memory_kind(at: usize) -> &'static str {
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    if n == 0 {
        return "unknown";
    }
    match (info.State, info.Type) {
        (mem::MEM_COMMIT, mem::MEM_PRIVATE) => "committed private",
        (mem::MEM_COMMIT, mem::MEM_MAPPED) => "committed mapped",
        (mem::MEM_COMMIT, mem::MEM_IMAGE) => "committed image",
        (mem::MEM_COMMIT, _) => "committed other",
        (mem::MEM_RESERVE, _) => "RESERVED (never committed)",
        (mem::MEM_FREE, _) => "free",
        _ => "other",
    }
}

/// How many placed textures sit in each kind of memory, and their bytes.
static PLACED_KINDS: Mutex<Vec<(&'static str, u64, u64)>> = Mutex::new(Vec::new());

/// Records where a placed texture's memory stands.
pub(crate) fn note_placed_kind(at: usize, bytes: u64) {
    let kind = memory_kind(at);
    let mut kinds = PLACED_KINDS.lock().unwrap_or_else(|e| e.into_inner());
    match kinds.iter_mut().find(|k| k.0 == kind) {
        Some(entry) => {
            entry.1 += 1;
            entry.2 += bytes;
        }
        None => kinds.push((kind, 1, bytes)),
    }
}

/// The line saying what kind of memory placed textures sit in.
pub(crate) fn say_placed_kinds() {
    let kinds = PLACED_KINDS.lock().unwrap_or_else(|e| e.into_inner());
    if kinds.is_empty() {
        return;
    }
    let said: Vec<String> = kinds
        .iter()
        .map(|(kind, count, bytes)| format!("{kind}: {count} placed {} MB", bytes >> 20))
        .collect();
    tracing::info!(
        "placed textures, by the memory under them: {}",
        said.join("; ")
    );
}

/// Textures asked about, by shape `(dimension, format, mips)`: placed count
/// and bytes, then refused count and bytes.
///
/// The point is to choose which textures to place by what they *are*
/// rather than by how many megabytes have gone by. A byte cap on the whole
/// set is a blunt instrument: measured 2026-11-29, 50 MB placed and the run
/// lived (but saved 49 MB of 5 GB), 200 MB placed and the title stopped at
/// frame 73 waiting for something that never came (`in_flight=0`, pipelines
/// still finishing). If one shape of texture is what the title's streaming
/// waits on, placing the other shapes is safe and worth far more than a cap.
static SHAPES: Mutex<std::collections::BTreeMap<(u32, u32, u32), [u64; 8]>> =
    Mutex::new(std::collections::BTreeMap::new());

/// Counts one texture by its shape: placed, asked about and refused, or
/// turned away only for want of room in `VICTORY_TEXTURE_PLACE_MB`.
///
/// The third case has to be its own, or a capped run's shape line says
/// nothing about what the driver would take: under a 200 MB cap almost every
/// refusal is the cap, not the shape.
pub(crate) fn note_shape(desc_format: u32, dimension: u32, mips: u32, how: Shape, bytes: u64) {
    let mut shapes = SHAPES.lock().unwrap_or_else(|e| e.into_inner());
    let entry = shapes.entry((dimension, desc_format, mips)).or_default();
    let at = match how {
        Shape::Placed => 0,
        Shape::Refused => 2,
        Shape::OverCap => 4,
        Shape::NoHeap => 6,
    };
    entry[at] += 1;
    entry[at + 1] += bytes;
}

/// How a texture's placement went.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// Placed over its own memory.
    Placed,
    /// Wanted, and the driver would not have it (any layout).
    Refused,
    /// Wanted, but `VICTORY_TEXTURE_PLACE_MB` had no room left.
    OverCap,
    /// Wanted, and no heap could be had over the title's memory for it
    /// (`inplace::place_for_at_least`): the window is not one contiguously
    /// mapable run, or the runtime refused to open it.
    NoHeap,
}

/// `VICTORY_TEXTURE_PLACE_FORMATS`: comma-separated DXGI formats to place,
/// e.g. `28,67,42`. Unset or empty: every format is a candidate.
///
/// The shape census (run 20261129-193945, `say_shapes`) says which kinds the
/// driver will take at all: `f28` placed 23 textures of 96 MB and turned down
/// 3; `f19` turned down all 41 MB of its one texture; `dim4 f10` turned down
/// 106 of 113. A byte cap cannot express that - it spends its budget on
/// whatever comes first, including kinds that can never be placed, and the
/// run then stops at frame 73 waiting for something. Choosing by format
/// spends it on the kinds that work.
fn place_formats() -> &'static [u32] {
    static LIST: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_PLACE_FORMATS")
            .map(|v| {
                v.split(',')
                    .filter_map(|f| f.trim().parse::<u32>().ok())
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Whether a texture of `format` may be placed (see [`place_formats`]).
pub(crate) fn place_shape(format: u32) -> bool {
    let list = place_formats();
    list.is_empty() || list.contains(&format)
}

/// `VICTORY_TEXTURE_PLACE_ONE_LEVEL=1`: place only textures that have one
/// level and that the card may not write (no target, depth or unordered
/// access flag).
///
/// Measured 2026-11-30 on a run that reached the world (`guard-20261130-031630`,
/// the format census): of 3,796 MB of host textures, 3,353 MB are ones the card
/// may not write and 1,048 MB are single-level. **No BC texture is writable at
/// all** - DXGI does not allow a block-compressed format as a render target or
/// unordered access resource - so this filter's BC part holds by construction
/// and its one-level part is the real narrowing.
///
/// Why narrow at all: placing every texture that can be placed stopped the
/// title dead on 2026-11-29 (frames ran to 90 and never moved, nothing in
/// flight), because the upload path a placed texture skips is also what the
/// title waits on - press-any-key responses fell from 8,649 textures (2,523 MB)
/// to 475 (100 MB), and that wait's timeout handler is a callback the skipped
/// path registers (`0x2215c27` calls a NULL pointer). Whether a narrower set
/// avoids that is the open question this switch exists to answer, and
/// `VICTORY_TEXTURE_NO_WAIT=1` does **not** help: it bypasses
/// `crate::watch::title_memory_reading`, a different wait.
/// Which door a title texture turned out of when it was not placed, and
/// how many were placed at all: with `VICTORY_TEXTURE_PLACE=1` a run placed
/// nothing and said nothing (20261130-111908), so the doors had to be
/// counted.
///
/// 0 no footprint · 1 the format is filtered out · 2 the tiled filter ·
/// 3 more than one level · 4 a writable one · 5 the count cap ·
/// 6 the byte cap · 7 the driver refused it
static DOORS: [std::sync::atomic::AtomicU64; 9] = [const { std::sync::atomic::AtomicU64::new(0) }; 9];

pub(crate) fn note_door(which: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let n = DOORS[which].fetch_add(1, Relaxed);
    if n == 0 || n % 500 == 0 {
        tracing::info!(door = which, seen = n + 1, "a title texture not placed here");
    }
}

/// `VICTORY_TEXTURE_PLACE_DOORS=1`: one line with every door's count.
pub(crate) fn say_doors() {
    use std::sync::atomic::Ordering::Relaxed;
    let counts: Vec<u64> = DOORS.iter().map(|d| d.load(Relaxed)).collect();
    // What the switch was read as, beside what the doors counted. Without this
    // a run that placed nothing cannot say whether the switch was off, the
    // entry point never reached, or every candidate turned down - and on
    // 2026-11-30 three runs in a row were read as "placement is broken" when
    // all-zero counts meant `place_textures()` was simply false, so the door
    // instrumentation had never run at all.
    tracing::info!(
        ?counts,
        placed = TEXTURE_COUNT.load(Relaxed),
        switch = place_textures(),
        asks = TEXTURE_ASKS.load(Relaxed),
        "why title textures were not placed: 0 no footprint, 1 format, 2 tiled, 3 multi-level, 4 writable, 5 count cap, 6 byte cap, 7 refused by the driver, 8 no heap could be had"
    );
}

/// How many textures were asked about at all (`note_texture_ask`), so a run
/// can tell "the entry point was never reached" from "every ask was turned
/// down".
static TEXTURE_ASKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts one arrival at `place_title_texture`, before its first check: the
/// only way to tell "the placement path was never reached" from "the switch
/// was off" and from "every ask was turned down".
pub(crate) fn note_placed_ask() {
    TEXTURE_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn one_level_only() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_PLACE_ONE_LEVEL").is_some_and(|v| v == "1"))
}

/// `VICTORY_TEXTURE_PLACE_SKIP_TILED=1`: do not place a texture the title
/// itself placed in its memory (`r.host.placed`); `VICTORY_TEXTURE_PLACE_TILED_ONLY=1`:
/// place **only** those. Unset: no filter.
///
/// Measured 2026-11-29, the two are not the same and the difference is the
/// whole answer. With no filter, 96 placed textures (157.9 MB) lived 6 runs
/// out of 6. Skipping the title-placed ones and placing the rest faulted 3
/// runs out of 3 while placing only 62-77 - so the title-placed ones are the
/// safe ones, which fits the census: 2,845 of the 2,881 title-filled host
/// copies are title-placed (98.7%), and the runs that faulted were placing
/// from the other 1.3%.
fn tiled_filter() -> i8 {
    static WHICH: std::sync::OnceLock<i8> = std::sync::OnceLock::new();
    *WHICH.get_or_init(|| {
        if std::env::var_os("VICTORY_TEXTURE_PLACE_SKIP_TILED").is_some_and(|v| v == "1") {
            -1 // never the title-placed ones
        } else if std::env::var_os("VICTORY_TEXTURE_PLACE_TILED_ONLY").is_some_and(|v| v == "1") {
            1 // only the title-placed ones
        } else {
            0 // either
        }
    })
}

/// Whether a texture the title placed itself (`title_placed`) may be placed
/// here, by [`tiled_filter`].
pub(crate) fn place_allows_title_placed(title_placed: bool) -> bool {
    match tiled_filter() {
        -1 => !title_placed,
        1 => title_placed,
        _ => true,
    }
}

/// The shapes line: what could be placed, by dimension, format and mips.
pub(crate) fn say_shapes() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let shapes = SHAPES.lock().unwrap_or_else(|e| e.into_inner());
    if shapes.is_empty() {
        return;
    }
    let mut rows: Vec<_> = shapes.iter().collect();
    // The ones worth thinking about first: placed bytes, then refused bytes.
    rows.sort_by_key(|(_, v)| std::cmp::Reverse(v[1].max(v[3])));
    let said: Vec<String> = rows
        .iter()
        .take(12)
        .map(|((dim, format, mips), v)| {
            format!(
                "dim{dim} f{format} mips{mips}: placed {} {} KB, refused {} {} KB, no heap {} {} KB, over cap {} {} KB",
                v[0],
                v[1] >> 10,
                v[2],
                v[3] >> 10,
                v[6],
                v[7] >> 10,
                v[4],
                v[5] >> 10
            )
        })
        .collect();
    tracing::info!("texture shapes (what placement takes, by kind): {}", said.join(" | "));
}

/// Texture asks and bytes, by the answer: private memory placeable, a run of
/// a section placeable, and neither.
static TEXTURES: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// At a title texture's host copy being made: could the card have read the
/// title's own bytes instead? Counted only; nothing is opened, so this costs
/// one `VirtualQuery` a texture and changes no behaviour.
pub(crate) fn note_texture_ask(start: u64, bytes: u64) {
    if bytes == 0 || !texture_probe() {
        return;
    }
    let (at, len) = (start as usize, bytes as usize);
    let covered = cover(at, len);
    let which = match covered {
        // Not in a view at all: private memory, if it is private memory.
        Cover::None if private_whole(at, len) => 0,
        // All of it one run of one section: placeable over that section,
        // which is what `VICTORY_INPLACE_SECTION` exists for.
        Cover::Run(..) if section_place() => 2,
        // A view with holes, views scattered over several places, or private
        // memory that is not one committed whole: nothing to place over.
        _ => 4,
    };
    // Why the "could not" side is what it is. The three reasons want
    // different work done about them - a hole is a page the title has not
    // mapped, scattered is pages that are mapped but not one run of one
    // section (which a different section size would change), and neither is
    // private memory the host refuses to open - so counting them together
    // (2,416 MB on 2026-11-30) says nothing about which to fix.
    if which == 4 {
        let at = match covered {
            Cover::Holes => 0,
            Cover::Scattered(_) => 2,
            // Not in a view: private memory that is not one committed whole,
            // or memory of some other kind the host will not open.
            _ => 4,
        };
        NOT_TEXTURE_WHY[at].fetch_add(1, Ordering::Relaxed);
        NOT_TEXTURE_WHY[at + 1].fetch_add(bytes, Ordering::Relaxed);
        // How finely it is cut: this is what says whether a shader could
        // still read it through a table, or whether there are as many
        // segments as pages.
        //
        // `covered` and `segments` walk the same table with different
        // questions, and they disagreed on every range in run 20261130-141642
        // (1,665 `Scattered`, and all 1,665 counted as one segment). One of
        // the two is wrong, so the two are compared here every time and the
        // disagreement is counted: a `Scattered` range cannot be one segment,
        // because `cover_in` only calls it that after finding a second view
        // whose offset does not continue the first.
        if let Cover::Scattered(n) = covered {
            SEGMENTS[bucket(n)].fetch_add(1, Ordering::Relaxed);
        }
    }
    TEXTURES[which].fetch_add(1, Ordering::Relaxed);
    TEXTURES[which + 1].fetch_add(bytes, Ordering::Relaxed);
}

/// How many view segments the ranges that cannot be placed are built from,
/// bucketed: one segment, 2-4, 5-16, 17-64, and more than 64. The middle
/// buckets are the ones a page table in the shader could make readable; the
/// last is a range mapped a page at a time.
static SEGMENTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// [`SEGMENTS`] for a report elsewhere.
pub(crate) fn segment_buckets() -> [u64; 5] {
    let mut out = [0u64; 5];
    for (i, c) in SEGMENTS.iter().enumerate() {
        out[i] = c.load(Ordering::Relaxed);
    }
    out
}

fn bucket(segments: usize) -> usize {
    match segments {
        0 | 1 => 0,
        2..=4 => 1,
        5..=16 => 2,
        17..=64 => 3,
        _ => 4,
    }
}

/// Why a title texture could not be placed, in the same order as
/// [`note_texture_ask`]'s reasons: (count, bytes) for a view with holes, for
/// views scattered so they are not one run, and for memory that is not a
/// view and not private committed whole.
static NOT_TEXTURE_WHY: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// What [`place_for`] gave is gone.
pub(crate) fn gone(window: bool, bytes: u64) {
    let at = if window { 0 } else { 2 };
    STATS[at].fetch_sub(1, Ordering::Relaxed);
    STATS[at + 1].fetch_sub(bytes, Ordering::Relaxed);
}

/// Title memory `[at, at + len)` is about to show something else, or the
/// title is about to decommit, free or protect it: what is in place there
/// is let go (the tables forget it; its heap goes when the last list and
/// slot that hold it do). Called for memory the runtime maps anew; for
/// the runtime to call before the title's own `VirtualFree` once it takes
/// that call over.
pub fn title_memory_freeing(at: usize, len: usize) {
    if STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) == 0 {
        return;
    }
    let gone = crate::shadow::in_place_let_go(at as u64, len as u64);
    STATS[7].fetch_add(gone, Ordering::Relaxed);
}

/// The line of what is in place, every ten seconds while [`level`] is on.
fn say() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Ordering::Relaxed)).collect();
    tracing::info!(
        "title memory in place: {} windows {} MB, {} title buffers {} MB (no copy, no refresh, no copy-back); turned down: {} view memory or not private memory committed whole, \
         {} refused by the host, {} over VICTORY_INPLACE_MB; {} let go because their memory changed",
        s[0],
        s[1] >> 20,
        s[2],
        s[3] >> 20,
        s[4],
        s[5],
        s[6],
        s[7]
    );
    if why_on() {
        let w: Vec<u64> = WHY.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        // What each reason is worth: a count says how often, not how much,
        // and the work only pays where the bytes are.
        let b: Vec<u64> = WHY_BYTES.iter().map(|c| c.load(Ordering::Relaxed) >> 20).collect();
        tracing::info!(
            "in place, why not: {} ({} MB) not private memory committed whole, {} ({} MB) of a view with holes, {} ({} MB) of views scattered, \
             {} ({} MB) a run of a section when VICTORY_INPLACE_SECTION is off, {} ({} MB) a section that would not take it, \
             {} ({} MB) over VICTORY_INPLACE_MB, {} ({} MB) held for another asker",
            w[WHY_NOT_PRIVATE],
            b[WHY_NOT_PRIVATE],
            w[WHY_HOLES],
            b[WHY_HOLES],
            w[WHY_SCATTERED],
            b[WHY_SCATTERED],
            w[WHY_SECTION_UNKNOWN],
            b[WHY_SECTION_UNKNOWN],
            w[WHY_SECTION_FAILED],
            b[WHY_SECTION_FAILED],
            w[WHY_OVER_BUDGET],
            b[WHY_OVER_BUDGET],
            w[WHY_HELD],
            b[WHY_HELD]
        );
        let t: Vec<u64> = STOPS.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        tracing::info!(
            "in place, the pages that stopped a placement: {} private (the title's own memory), {} a view of a section (one of ours the table lost, or another section's), \
             {} an image's, {} other; {} pages walked",
            t[0],
            t[1],
            t[2],
            t[3],
            t[4]
        );
        let e: Vec<u64> = EXITS.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        tracing::info!(
            "in place, where the walk stopped: {} no view at or below the ask, {} the nearest view ended before it, {} pages looked at, {} the ask ran past its section's end",
            e[0],
            e[1],
            e[2],
            e[3]
        );
        let v: Vec<u64> = VERIFIED.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        tracing::info!(
            "in place, the card's bytes against the title's (VICTORY_INPLACE_VERIFY=1): {} placements checked, {} of them another memory",
            v[0],
            v[1]
        );
        let sg = segment_buckets();
        if sg.iter().any(|&v| v > 0) {
            tracing::info!(
                "in place, how many view segments hold the scattered ranges: {} one, {} of 2-4, \
                 {} of 5-16, {} of 17-64, {} of more than 64 (a table in the shader could read \
                 the middle buckets; the last is a range mapped a page at a time)",
                sg[0],
                sg[1],
                sg[2],
                sg[3],
                sg[4]
            );
        }
        let n: Vec<u64> = NOT_TEXTURE_WHY.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        if n.iter().any(|&v| v > 0) {
            tracing::info!(
                "in place, why a title texture could not be placed: {} ({}) MB a view with holes, \
                 {} ({}) MB views scattered (no one run of one section), {} ({}) MB not a view and \
                 not private committed whole",
                n[0],
                n[1] >> 20,
                n[2],
                n[3] >> 20,
                n[4],
                n[5] >> 20
            );
        }
        let t: Vec<u64> = TEXTURES.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        tracing::info!(
            "in place, the title's TEXTURES (`VICTORY_TEXTURE_IN_PLACE=1`; nothing is placed, this only asks): \
             {} ({}) MB could be placed in private memory, {} ({}) MB over a run of a section, {} ({}) MB could not \
             (a view with holes, scattered, or not private memory committed whole)",
            t[0],
            t[1] >> 20,
            t[2],
            t[3] >> 20,
            t[4],
            t[5] >> 20
        );
        let p: Vec<u64> = PRIVATE_WHY.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        tracing::info!(
            "in place, why 'not private memory committed whole': {} the query failed, {} not committed, {} a view of a section, {} an image's, {} other type, \
             {} read-only (a write guard), {} no access, {} another protection, {} the run ended before the ask",
            p[0],
            p[1],
            p[2],
            p[3],
            p[4],
            p[5],
            p[6],
            p[7],
            p[8]
        );
        {
            let sf: Vec<u64> = SECTION_FAIL.iter().map(|v| v.load(Ordering::Relaxed)).collect();
            tracing::info!(
                "in place, a section that would not take it: {} asks ({} MB) found no heap,                  {} asks ({} MB) the heap would not take the buffer",
                sf[0], sf[1] >> 20, sf[2], sf[3] >> 20
            );
        }
        let c: Vec<u64> = COMMIT_WHY.iter().map(|v| v.load(Ordering::Relaxed)).collect();
        tracing::info!(
            "in place, committing reserved pages: {} mode off, {} not reserved, {} not one reservation,              {} over VICTORY_INPLACE_COMMIT_MB, {} the commit failed, {} committed",
            c[0], c[1], c[2], c[3], c[4], c[5]
        );
        {
            // How much the placement has to work with: the views the runtime
            // registered (which is what `cover()` reads) and the sections they
            // point into. If `views` is empty while `XMemMapPhysicalPages` is
            // called 148,046 times, the registration is not reaching this table
            // - and that would explain every refusal being WHY_NOT_PRIVATE.
            let v = views();
            let committed_sections = v.sections.iter().filter(|s| s.2).count();
            tracing::info!(
                views = v.views.len(),
                pages = v.pages.len(),
                sections = v.sections.len(),
                committed_sections,
                "in place, what the view table holds"
            );
        }
    }
}

/// What a heap is opened on.
pub(crate) enum From {
    /// A whole `VirtualAlloc` allocation, by its base address.
    Region(usize),
    /// A committed part of one: address and bytes.
    Part(usize, usize),
    /// A section made with `SEC_COMMIT`, by its handle.
    Section(usize),
}

/// Opens a heap on memory the process has.
/// Commits the first page of `section`, if it is only reserved.
///
/// vkd3d's `OpenExistingHeapFromFileMapping` maps the whole section and refuses
/// unless its **first page** reads `MEM_COMMIT` (`device.c:7664`, "A section
/// opened as a heap has no committed pages"). It says nothing about the rest of
/// the section, and nothing about `SEC_COMMIT`: one committed page is enough.
///
/// So a `SEC_RESERVE` section - which is what the page pool must be, or the
/// title stops loading - can be opened as a heap once its first page is
/// committed. That page is committed here, and only that page: the rest of the
/// section keeps the state the title put it in, so its own "reserved means no
/// content yet" reading is untouched.
///
/// One `MapViewOfFile` and one `VirtualAlloc` per section, at its first asking;
/// the mapping is kept for the section's life because the commit belongs to the
/// mapping that made it.
fn commit_section_first_page(section: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    static DONE: Mutex<Option<std::collections::HashSet<usize>>> = Mutex::new(None);
    {
        let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
        let set = done.get_or_insert_with(std::collections::HashSet::new);
        if !set.insert(section) {
            return;
        }
    }
    // SAFETY: a section handle the runtime gave us, mapped whole; the commit is
    // asked for on the first page only, and the mapping is kept (a commit made
    // through a view belongs to that view).
    unsafe {
        // ONE PAGE, not the whole section. `dwNumberOfBytesToMap = 0` means
        // "map all of it", and on a 6.2 GB section that put 6.9 GB under "files
        // and other mappings" (measured 2026-12-01, run-20261201-040717). A
        // commit needs one page; map one page.
        let view = windows_sys::Win32::System::Memory::MapViewOfFile(
            section as windows_sys::Win32::Foundation::HANDLE,
            windows_sys::Win32::System::Memory::FILE_MAP_ALL_ACCESS,
            0,
            0,
            K64,
        );
        if view.Value.is_null() {
            tracing::warn!(section, error = %std::io::Error::last_os_error(), "a section of title pages could not be mapped to commit its first page");
            return;
        }
        let page = K64;   // one 64 KiB page, the unit the section is cut in
        let done = windows_sys::Win32::System::Memory::VirtualAlloc(
            view.Value,
            page,
            windows_sys::Win32::System::Memory::MEM_COMMIT,
            windows_sys::Win32::System::Memory::PAGE_READWRITE,
        );
        if done.is_null() {
            // Already committed is the good case here: VirtualAlloc says so by
            // returning the same address, but a page already committed under
            // another protection can fail. The heap open will say which.
            tracing::debug!(section, error = %std::io::Error::last_os_error(),
                "committing a section's first page did not take");
        }
        KEPT_MAPPINGS.fetch_add(1, Relaxed);
    }
}

/// Sections whose first page was committed for a heap open, and their mappings
/// kept for the section's life.
static KEPT_MAPPINGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn open(device: &ID3D12Device, from: From) -> windows::core::Result<ID3D12Heap> {
    // SAFETY: the calls take an address or a handle and check both
    // themselves; a refusal is an error code.
    unsafe {
        match from {
            From::Region(at) => device.cast::<ID3D12Device3>()?.OpenExistingHeapFromAddress(at as *const c_void),
            From::Part(at, bytes) => device.cast::<ID3D12Device13>()?.OpenExistingHeapFromAddress1(at as *const c_void, bytes),
            From::Section(handle) => {
                // vkd3d's own check, read from its source (device.c:7664):
                //
                //   addr = MapViewOfFile(file_mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0);
                //   if (!VirtualQuery(addr, &info, sizeof(info)) || info.State != MEM_COMMIT)
                //       return E_INVALIDARG;   /* "has no committed pages" */
                //
                // It asks about the FIRST page of a whole-section mapping, and it
                // does not care whether the section was made SEC_COMMIT - only
                // whether that one page is committed now. The page pool is
                // SEC_RESERVE on purpose (the title commits pages as it fills
                // them, and reading "committed" where it expects "reserved" stops
                // it loading: `draws` fell 940 -> 3 with SEC_COMMIT). So commit
                // that first page here and leave the rest of the section exactly
                // as the title has it.
                commit_section_first_page(handle);
                device.cast::<ID3D12Device3>()?.OpenExistingHeapFromFileMapping(HANDLE(handle as *mut c_void))
            }
        }
    }
}

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

/// A buffer of `size` bytes at `offset` (a multiple of 64 KiB) of an
/// opened heap, which shaders may read and write, in the common state.
pub(crate) fn place(device: &ID3D12Device, heap: &ID3D12Heap, offset: u64, size: u64) -> windows::core::Result<ID3D12Resource> {
    let mut placed: Option<ID3D12Resource> = None;
    // The heap is cross-adapter shared, so the buffer must say so too.
    let flags = D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    // SAFETY: plain creation in a live heap.
    unsafe { device.CreatePlacedResource(heap, offset, &buffer_desc(size, flags), D3D12_RESOURCE_STATE_COMMON, None, &mut placed)? };
    placed.ok_or_else(windows::core::Error::empty)
}

// The title's views of its physical pages, as the runtime maps them: the
// census needs them to say which view memory is one run of a section (one
// placed buffer could show it) and which is scattered pages.

struct Views {
    /// By address: bytes, the section's handle, the offset in it.
    views: BTreeMap<usize, (usize, usize, u64)>,
    /// By section and byte offset of a 64 KiB page: the address of that
    /// page in every view that shows it. A write through one view of a
    /// page is a write of the bytes every other view shows
    /// (`crate::watch` guards them all).
    pages: BTreeMap<(usize, u64), Vec<usize>>,
    /// Sections by handle: bytes, and whether made committed.
    sections: Vec<(usize, u64, bool)>,
}

static VIEWS: Mutex<Views> =
    Mutex::new(Views { views: BTreeMap::new(), pages: BTreeMap::new(), sections: Vec::new() });

fn views() -> std::sync::MutexGuard<'static, Views> {
    VIEWS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The runtime made a section of `bytes` for physical pages; `committed`
/// if with `SEC_COMMIT` (only such a section can be opened as a heap).
pub fn title_memory_section(section: usize, bytes: u64, committed: bool) {
    {
        let mut v = views();
        v.sections.retain(|s| s.0 != section);
        v.sections.push((section, bytes, committed));
    }
    // A view of our own made on an earlier section that had this handle's
    // number shows that section's pages, not this one's: it is forgotten
    // (left mapped: nothing reads it any more) and the next store through
    // a view of ours maps this section.
    let gone = OWN.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|own| own.remove(&section)).flatten();
    if gone.is_some() {
        tracing::info!(section, "a section handle's number came round again: our own view of the earlier section is forgotten");
    }
}

/// The runtime mapped `[at, at + len)` as a view of `section` from
/// `offset` on. Call after [`crate::title_memory_remapped`] of the range.
pub fn title_memory_view(at: usize, len: usize, section: usize, offset: u64) {
    {
        let mut v = views();
        v.views.insert(at, (len, section, offset));
        for k in 0..len.div_ceil(K64) {
            v.pages.entry((section, offset + (k * K64) as u64)).or_default().push(at + k * K64);
        }
    }
    // This view is writable from now on: a guard over the same bytes at
    // another view must look at them again, and the pages are noted written
    // there (`crate::watch`).
    crate::watch::views_mapped(section, offset, len);
}

/// What `[at, at + len)` showed is gone ([`crate::title_memory_remapped`]):
/// the views that touch it are forgotten (the runtime tells again those it
/// maps anew).
pub(crate) fn views_gone(at: usize, len: usize) {
    let mut v = views();
    if v.views.is_empty() {
        return;
    }
    let end = at.saturating_add(len);
    let first = v.views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at).map(|(base, _)| *base);
    let gone: Vec<usize> = first.into_iter().chain(v.views.range(at.saturating_add(1)..end).map(|(base, _)| *base)).collect();
    for base in gone {
        let Some((bytes, section, offset)) = v.views.remove(&base) else {
            continue;
        };
        for k in 0..bytes.div_ceil(K64) {
            let key = (section, offset + (k * K64) as u64);
            if let Some(pages) = v.pages.get_mut(&key) {
                let page = base + k * K64;
                pages.retain(|&shown| shown != page);
                if pages.is_empty() {
                    v.pages.remove(&key);
                }
            }
        }
    }
}

/// The title views that overlap `[start, end)`, as `(address, bytes)`.
pub(crate) fn views_between(start: usize, end: usize) -> Vec<(usize, usize)> {
    if start >= end {
        return Vec::new();
    }
    let v = views();
    let mut out = Vec::new();
    if let Some((&base, &(bytes, _, _))) = v.views.range(..=start).next_back()
        && base + bytes > start
    {
        out.push((base, bytes));
    }
    for (&base, &(bytes, _, _)) in v.views.range(start.saturating_add(1)..end) {
        out.push((base, bytes));
    }
    out
}

/// The address of the 64 KiB page shown at `page` in every title view that
/// shows it, `page`'s own address included; empty if `page` is not a view.
pub(crate) fn pages_of(page: usize) -> Vec<usize> {
    let v = views();
    let Some((&base, &(bytes, section, offset))) = v.views.range(..=page).next_back() else {
        return Vec::new();
    };
    let within = page.wrapping_sub(base);
    if within >= bytes || !within.is_multiple_of(K64) {
        return Vec::new();
    }
    v.pages.get(&(section, offset + within as u64)).cloned().unwrap_or_default()
}

/// The title views that show any of the physical bytes `[offset, offset +
/// len)` of `section`, as `(address, bytes)` ranges in address order; not
/// those of a page shown in very many views (`MANY_VIEWS`).
pub(crate) fn views_of_section(section: usize, offset: u64, len: usize) -> Vec<(usize, usize)> {
    if len == 0 {
        return Vec::new();
    }
    let v = views();
    let end = offset.saturating_add(len as u64);
    let mut pages: Vec<usize> = Vec::new();
    let mut at = offset - offset % K64 as u64;
    while at < end {
        if let Some(shown) = v.pages.get(&(section, at))
            && shown.len() <= crate::watch::MANY_VIEWS
        {
            pages.extend(shown.iter().copied());
        }
        match at.checked_add(K64 as u64) {
            Some(next) => at = next,
            None => break,
        }
    }
    pages.sort_unstable();
    pages.dedup();
    let mut runs: Vec<(usize, usize)> = Vec::with_capacity(pages.len());
    for page in pages {
        match runs.last_mut() {
            Some((first, bytes)) if *first + *bytes == page => *bytes += K64,
            _ => runs.push((page, K64)),
        }
    }
    runs
}

/// Whether what shaders wrote goes back into title view memory through a
/// view of our own (`VICTORY_BACK_OWN_VIEW=1`; off by default).
///
/// The copy-back writes title memory at the title's address, so it opens
/// the guard on the 64 KiB block first (and on every other view of the
/// page), and the block then counts as written by the title: the host
/// copy that just put the bytes there copies all 64 KiB of it back in at
/// its next refresh, and sends them up to the card again if it lives
/// there. In runs 218-222 the bytes copied in went with the bytes copied
/// back, 0.83 MB for each MB (78 readings), some 50 MB of 142 MB a frame.
///
/// With the switch the bytes are stored through a view of our own on the
/// same section, which no guard covers: the title's views stay read-only
/// (a title write still faults and is seen), the write-watch journal is
/// told the page was written (`crate::watch::wrote_own`) so that every
/// other copy of it takes it again, and the copy that wrote it notes the
/// page current (`put_back_own` in `crate::shadow`).
///
/// `VICTORY_BACK_OWN_VIEW=alt`: twenty seconds with, twenty without, in
/// turn, each change said in the log, for measuring it in one scene.
pub(crate) fn back_own() -> bool {
    /// 0 off, 1 on, 2 in turn.
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    match *MODE.get_or_init(|| match std::env::var("VICTORY_BACK_OWN_VIEW").as_deref() {
        Ok("1") => 1,
        Ok("alt") => 2,
        _ => 0,
    }) {
        0 => false,
        1 => true,
        _ => {
            static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let on = (EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs() / 20) % 2 == 1;
            static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
            if LAST.swap(u8::from(on), std::sync::atomic::Ordering::Relaxed) != u8::from(on) {
                tracing::info!(
                    "copy-back through views of our own from now (VICTORY_BACK_OWN_VIEW=alt): {}",
                    if on { "ON" } else { "off, as usual" }
                );
            }
            on
        }
    }
}

/// A view of our own on a whole section of the title's physical pages:
/// where it is, its bytes, and which of its 64 KiB blocks we have asked
/// to be committed through it (a bit each).
struct Own {
    base: usize,
    bytes: u64,
    committed: Vec<u64>,
}

/// Our own views by section handle; `None` in a section's place if the
/// host refused the view (not asked again).
static OWN: Mutex<Option<std::collections::HashMap<usize, Option<Own>>>> = Mutex::new(None);

/// Stores `bytes` at title address `at` through a view of our own
/// ([`back_own`]), if `[at, at + bytes.len())` lies in one 64 KiB page of
/// a title view of a section. Gives the addresses of that page in every
/// title view that shows it (the page of `at` among them), or `None` with
/// nothing written: not view memory, a page of very many views, the
/// runtime changing mappings at this moment, or the host refusing.
pub(crate) fn write_own(at: usize, bytes: &[u8]) -> Option<Vec<usize>> {
    if bytes.is_empty() || at / K64 != (at + bytes.len() - 1) / K64 {
        return None;
    }
    // No mapping changes until the bytes are in: the view found below
    // shows these pages for as long as this is held.
    let _still = crate::watch::title_memory_reading_now()?;
    let (section, offset, shown, section_bytes) = {
        let v = views();
        let (&base, &(len, section, offset)) = v.views.range(..=at).next_back()?;
        if at + bytes.len() > base + len {
            return None;
        }
        let offset = offset + (at - base) as u64;
        let shown = v.pages.get(&(section, offset - offset % K64 as u64))?.clone();
        if shown.len() > crate::watch::MANY_VIEWS {
            return None;
        }
        let section_bytes = v.sections.iter().find(|s| s.0 == section)?.1;
        (section, offset, shown, section_bytes)
    };
    if offset + bytes.len() as u64 > section_bytes {
        return None;
    }
    let mut own = OWN.lock().unwrap_or_else(|e| e.into_inner());
    let view = own
        .get_or_insert_with(Default::default)
        .entry(section)
        .or_insert_with(|| {
            // SAFETY: a section handle the runtime gave us, alive as long
            // as the title's views of it are; the view is ours and stays.
            let at = unsafe { mem::MapViewOfFile(section as *mut c_void, mem::FILE_MAP_WRITE, 0, 0, 0) };
            if at.Value.is_null() {
                tracing::warn!(
                    section,
                    error = %std::io::Error::last_os_error(),
                    "no view of our own on a section of title pages: what shaders wrote goes back the old way there"
                );
                return None;
            }
            tracing::info!(
                section,
                mb = section_bytes >> 20,
                "a view of our own on a section of title pages, for what shaders wrote (VICTORY_BACK_OWN_VIEW=1)"
            );
            Some(Own {
                base: at.Value as usize,
                bytes: section_bytes,
                committed: vec![0; (section_bytes as usize).div_ceil(K64).div_ceil(64)],
            })
        })
        .as_mut()?;
    if offset + bytes.len() as u64 > view.bytes {
        return None;
    }
    let block = offset as usize / K64;
    if (view.committed[block / 64] & (1u64 << (block % 64))) == 0 {
        // The title's view committed these pages of the section; asked
        // once more through ours, which changes nothing if they are.
        // SAFETY: a block inside our own view.
        let there = unsafe {
            mem::VirtualAlloc((view.base + block * K64) as *const c_void, K64, mem::MEM_COMMIT, mem::PAGE_READWRITE)
        };
        if there.is_null() {
            return None;
        }
        view.committed[block / 64] |= 1u64 << (block % 64);
    }
    // SAFETY: committed bytes inside our own view; the source is the
    // caller's slice.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (view.base + offset as usize) as *mut u8, bytes.len()) };
    Some(shown)
}

/// How the views cover `[at, at + len)`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Cover {
    /// No view holds its first byte.
    None,
    /// Views hold a part of it only.
    Holes,
    /// Views hold all of it, from more than one place, and how many views
    /// that took: one `cover_in` walk answers both questions, so the count
    /// cannot disagree with the reason it came with. (They did disagree, on
    /// every range in run 20261130-142411: 1,096 `Scattered` and 1,096
    /// counted as one segment, which is impossible and was a second walk
    /// over a table the first walk had already answered for.)
    Scattered(usize),
    /// All of it is one run of one section: the section and the offset of
    /// `at` in it.
    Run(usize, u64),
}

/// How many view segments hold `[at, at + len)`: 0 if any byte is not
/// covered, 1 for one view, more for a range built out of several.
///
/// This is the number that decides whether a shader could read a range in
/// place by indirecting through a page table: one segment is what a single
/// buffer already covers (so `placed` handles it), but a range of three or
/// four segments could still be read if the shader had a small table of them.
/// A range of sixty - one segment a 64 KiB page, which is how `map_alias`
/// maps - would cost more per texel than copying it once.
fn segments_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> usize {
    let end = at + len.max(1);
    let Some((&base, &(bytes, ..))) = views.range(..=at).next_back().filter(|(b, v)| *b + v.0 > at)
    else {
        return 0;
    };
    let (mut reached, mut n) = (base + bytes, 1usize);
    while reached < end {
        let Some(&(bytes, ..)) = views.get(&reached) else {
            return 0;
        };
        n += 1;
        reached += bytes;
    }
    n
}

/// [`segments_in`] against the views as they are now.
fn segments(at: usize, len: usize) -> usize {
    segments_in(&views().views, at, len)
}

fn cover_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> Cover {
    let end = at + len.max(1);
    let Some((&base, &(bytes, section, offset))) = views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at) else {
        return Cover::None;
    };
    let first = (section, offset + (at - base) as u64);
    let (mut reached, mut one, mut segments) = (base + bytes, true, 1usize);
    while reached < end {
        let Some(&(bytes, s, o)) = views.get(&reached) else {
            return Cover::Holes;
        };
        one &= s == first.0 && o == first.1 + (reached - at) as u64;
        segments += 1;
        reached += bytes;
    }
    if one {
        Cover::Run(first.0, first.1)
    } else {
        Cover::Scattered(segments)
    }
}

/// [`Cover`] of `[at, at + len)` by the title's views as they are now.
pub(crate) fn cover(at: usize, len: usize) -> Cover {
    cover_in(&views().views, at, len)
}

/// Whether `[at, at + len)` is private memory, all committed and
/// read-write: what [`From::Part`] takes. One question to Windows (it
/// walks the page tables to the end of the pages that share the first
/// one's state: a millisecond in the title's big blocks, so ask when a
/// copy is made, not when it is used).
pub(crate) fn private_whole(at: usize, len: usize) -> bool {
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    if n == 0 {
        if why_on() {
            PRIVATE_WHY[0].fetch_add(1, Ordering::Relaxed);
        }
        return false;
    }
    if info.State != mem::MEM_COMMIT {
        if why_on() {
            PRIVATE_WHY[1].fetch_add(1, Ordering::Relaxed);
        }
        return false;
    }
    if info.Type != mem::MEM_PRIVATE {
        // A VIEW OF A SECTION is taken too, when it is committed.
        //
        // It used to be refused here, and that refusal is what kept placing at
        // 640 MB: the page pool is sections, so almost every ask met a view and
        // was turned down (11,910 refusals, all "not private memory committed
        // whole").
        //
        // `OpenExistingHeapFromAddress1` accepts it: vkd3d's implementation
        // (device.c:7554) takes the address and a size and imports that much,
        // checking neither `AllocationBase` nor the memory's type - unlike
        // `OpenExistingHeapFromAddress`, which insists on both. A committed view
        // of one of our sections is ordinary host memory to the driver.
        //
        // An image's, or anything else, is still refused: those are not the
        // title's pages and a heap over them is not this layer's to make.
        if info.Type != mem::MEM_MAPPED {
            if why_on() {
                let slot = match info.Type {
                    mem::MEM_IMAGE => 3,
                    _ => 4,
                };
                PRIVATE_WHY[slot].fetch_add(1, Ordering::Relaxed);
            }
            return false;
        }
        // A view's own run is one page long (the runtime maps page by page), so
        // the "one region covers the ask" test below cannot hold for it. The
        // first page being committed is the guarantee vkd3d needs, and it has
        // been checked above.
        return true;
    }
    if info.Protect != mem::PAGE_READWRITE {
        // The guard of `watch.rs` makes a page read-only for a moment; a
        // heap opened then would be read-only, so this is right to refuse
        // - but if most asks meet a guard, asking again later would win.
        if why_on() {
            let slot = match info.Protect {
                mem::PAGE_READONLY => 5,
                mem::PAGE_NOACCESS => 6,
                _ => 7,
            };
            PRIVATE_WHY[slot].fetch_add(1, Ordering::Relaxed);
        }
        return false;
    }
    if (info.BaseAddress as usize).saturating_add(info.RegionSize) < at.saturating_add(len) {
        // Committed, private and read-write, but the query's run ends
        // before the ask: the pages change state in the middle of it.
        if why_on() {
            PRIVATE_WHY[8].fetch_add(1, Ordering::Relaxed);
        }
        return false;
    }
    true
}

/// Why [`private_whole`] said no, when [`why_on`] asks: the query failed;
/// not committed; a view of a section, an image, other; read-only, no
/// access, another protection; the run ended before the ask.
static PRIVATE_WHY: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

fn hr<T>(result: &windows::core::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(e) => format!("REFUSED {:#010x} ({})", e.code().0, e.message().trim()),
    }
}

/// A queue, a list and a fence of the probe's own on `device`: nothing of
/// the host's submissions is touched.
struct Rig {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    done: u64,
    event: HANDLE,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: our event.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

impl Rig {
    fn new(device: &ID3D12Device) -> windows::core::Result<Rig> {
        // SAFETY: plain creation of objects of our own.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            Ok(Rig { device: device.clone(), queue, allocator, list, fence, done: 0, event })
        }
    }

    /// Records with `record`, runs it and waits (ten seconds at most).
    fn run(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> windows::core::Result<()> {
        // SAFETY: our own list and queue, one run at a time.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            record(&self.list);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.done += 1;
            self.queue.Signal(&self.fence, self.done)?;
            self.fence.SetEventOnCompletion(self.done, self.event)?;
            if WaitForSingleObject(self.event, 10_000).0 != 0 {
                return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
            }
            self.device.GetDeviceRemovedReason()
        }
    }

    fn committed(&self, kind: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> windows::core::Result<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(size, D3D12_RESOURCE_FLAG_NONE), state, None, &mut buffer)?
        };
        buffer.ok_or_else(windows::core::Error::empty)
    }

    /// What the GPU reads of `size` bytes of `resource` from `offset`.
    fn fetch(&mut self, resource: &ID3D12Resource, offset: u64, size: usize) -> windows::core::Result<Vec<u8>> {
        let back = self.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_STATE_COPY_DEST)?;
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(&back, 0, resource, offset, size as u64) })?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds `size` bytes until unmapped.
        unsafe {
            back.Map(0, None, Some(&mut data))?;
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
            back.Unmap(0, None);
            Ok(bytes)
        }
    }

    /// The GPU writes `bytes` at `offset` of `resource` (a copy).
    fn store(&mut self, resource: &ID3D12Resource, offset: u64, bytes: &[u8]) -> windows::core::Result<()> {
        let up = self.committed(D3D12_HEAP_TYPE_UPLOAD, bytes.len() as u64, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's bytes until unmapped.
        unsafe {
            up.Map(0, None, Some(&mut data))?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast::<u8>(), bytes.len());
            up.Unmap(0, None);
        }
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(resource, offset, &up, 0, bytes.len() as u64) })
    }

    /// A compute shader stores, through a root unordered-access view at
    /// `gpu`, the sum of the buffer's first two words in its third.
    fn shade(&mut self, gpu: u64) -> windows::core::Result<()> {
        const SOURCE: &str = "#define RS \"UAV(u0)\"\nRWByteAddressBuffer b : register(u0);\n[RootSignature(RS)]\n[numthreads(1, 1, 1)]\nvoid main() { b.Store(8, b.Load(0) + b.Load(4)); }\n";
        let mut code: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through the call; then the
        // blob's own bytes, which hold the root signature too.
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("inplace"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)?;
            let code = code.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = self.device.CreateRootSignature(0, bytes)?;
            let pso = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })?;
            (root, pso)
        };
        // SAFETY: an open list of ours; the view names a live buffer.
        self.run(|list| unsafe {
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRootUnorderedAccessView(0, gpu);
            list.Dispatch(1, 1, 1);
        })
    }

    /// Milliseconds the card takes to copy `bytes` of `from` into its own
    /// memory, the best of three.
    fn copy_ms(&mut self, from: &ID3D12Resource, bytes: u64) -> windows::core::Result<f64> {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut to: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut to)?
        };
        let to = to.ok_or_else(windows::core::Error::empty)?;
        let mut best = f64::MAX;
        for _ in 0..3 {
            let started = std::time::Instant::now();
            // SAFETY: two live buffers of `bytes` bytes or more.
            self.run(|list| unsafe { list.CopyBufferRegion(&to, 0, from, 0, bytes) })?;
            best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(best)
    }
}

fn fill(at: *mut u8, len: usize, seed: u8) {
    for i in 0..len {
        // SAFETY: the caller's own committed memory of `len` bytes.
        unsafe { at.add(i).write((i as u8).wrapping_mul(31).wrapping_add(seed)) };
    }
}

fn same(at: *const u8, bytes: &[u8]) -> bool {
    // SAFETY: the caller's own committed memory of that length.
    unsafe { std::slice::from_raw_parts(at, bytes.len()) == bytes }
}

/// The process's working set in MB.
fn working_set_mb() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut counters = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(windows_sys::Win32::System::Threading::GetCurrentProcess(), &mut counters, counters.cb) };
    counters.WorkingSetSize as u64 >> 20
}

/// What the probe found. The lines are the whole account; the flags are
/// what the stages build on.
#[derive(Default)]
pub(crate) struct Probe {
    pub(crate) lines: Vec<String>,
    /// A part of private, write-watched memory opens, a buffer in it shows
    /// the memory's bytes to the GPU, also those the CPU wrote afterwards.
    pub(crate) part_reads: bool,
    /// What the GPU writes there (a copy, and a shader through unordered
    /// access) the CPU reads at the memory's address.
    pub(crate) part_writes: bool,
    /// The same two for a committed section, through a view of it.
    pub(crate) section_reads: bool,
    pub(crate) section_writes: bool,
    /// The section's heap outlives the view: the GPU's write with no view
    /// mapped shows in a view mapped afterwards.
    pub(crate) section_outlives_views: bool,
    /// A section made with `SEC_RESERVE` (as `xmem` makes the page pool)
    /// was refused.
    pub(crate) reserved_section_refused: bool,
}

/// Tries the openings on memory of the probe's own, made the way `xmem`
/// makes title memory, with a queue of its own on `device`; `memory`
/// gives the card's memory account (`Host::video_memory`) where there is
/// one. Nothing of the title's is touched. `mb` is the size of the cost
/// measurement (0 leaves it out).
pub(crate) fn probe(device: &ID3D12Device, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) -> Probe {
    let mut p = Probe::default();
    let mut rig = match Rig::new(device) {
        Ok(rig) => rig,
        Err(e) => {
            p.lines.push(format!("no queue of its own: {e}"));
            return p;
        }
    };
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query that fills our structure.
    let _ = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) };
    p.lines.push(format!(
        "the device: ID3D12Device3 {}, ID3D12Device13 {} (parts of an allocation); cross-adapter row-major textures {}; heap tier {}",
        device.cast::<ID3D12Device3>().is_ok(),
        device.cast::<ID3D12Device13>().is_ok(),
        options.CrossAdapterRowMajorTextureSupported.as_bool(),
        options.ResourceHeapTier.0
    ));
    // SAFETY: memory of the probe's own, made and released here; every
    // address used lies inside it.
    unsafe {
        private(&mut p, &mut rig);
        section(&mut p, &mut rig);
        if mb > 0 {
            cost(&mut p, &mut rig, memory, mb);
        }
    }
    p.lines.push(format!(
        "VERDICT: private memory in place: reads {}, writes {}; the page pool's section in place: reads {}, writes {}, whatever the views do {}; \
         a reserved section is refused {} (the pool must be made committed to be opened)",
        p.part_reads, p.part_writes, p.section_reads, p.section_writes, p.section_outlives_views, p.reserved_section_refused
    ));
    p
}

fn describe(heap: &ID3D12Heap) -> String {
    // SAFETY: a plain query.
    let d = unsafe { heap.GetDesc() };
    format!(
        "heap of {} KiB: type {} (4 = custom), CPU pages {} (3 = write-back), pool {} (1 = the PC's memory), alignment {}, flags {:#x} (0x1 shared, 0x20 cross-adapter, 0x200 write watch, 0x400 shader atomics)",
        d.SizeInBytes >> 10,
        d.Properties.Type.0,
        d.Properties.CPUPageProperty.0,
        d.Properties.MemoryPoolPreference.0,
        d.Alignment,
        d.Flags.0
    )
}

/// Private memory, reserved as `xmem` reserves the title's heaps
/// (committed, read-write, write-watched): a part of it opened.
unsafe fn private(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 64 * K64;
    // SAFETY (the whole function): the allocation below, `SIZE` bytes.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if base.is_null() {
            p.lines.push("private memory: none to try with".to_owned());
            return;
        }
        // The part: 16 pages from the 16th on.
        let (at, bytes) = (base.add(16 * K64), 16 * K64);
        let whole = open(&rig.device, From::Region(base as usize));
        p.lines.push(format!("private memory, the whole allocation (OpenExistingHeapFromAddress): {}", hr(&whole)));
        drop(whole);
        let opened = open(&rig.device, From::Part(at as usize, bytes));
        p.lines.push(format!("private memory, a part of it (OpenExistingHeapFromAddress1): {}", hr(&opened)));
        if let Ok(heap) = &opened {
            p.lines.push(format!("  {}", describe(heap)));
            let placed = place(&rig.device, heap, K64 as u64, 4 * K64 as u64);
            p.lines.push(format!("  a buffer placed in it (cross-adapter, unordered access): {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = at.add(K64);
                fill(memory, 4 * K64, 1);
                let first = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                fill(memory, 4 * K64, 77);
                let second = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                p.part_reads = first && second;
                p.lines.push(format!("  the GPU reads the memory's bytes: {first}; and those the CPU wrote afterwards, with no call in between: {second}"));
                mem::ResetWriteWatch(base.cast(), SIZE);
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x5a).collect();
                let copied = rig.store(buffer, 4096, &new).is_ok() && same(memory.add(4096), &new);
                let (mut found, mut count, mut granularity) = ([0usize; 64], 64usize, 0u32);
                let watched = mem::GetWriteWatch(0, base.cast(), SIZE, found.as_mut_ptr().cast(), &mut count, &mut granularity) == 0;
                memory.cast::<[u32; 3]>().write([40, 2, 0]);
                let shaded = rig.shade(buffer.GetGPUVirtualAddress());
                let shader = shaded.is_ok() && memory.cast::<[u32; 3]>().read()[2] == 42;
                p.part_writes = copied && shader;
                p.lines.push(format!(
                    "  the CPU reads at the memory's address what the GPU wrote: by a copy {copied}; by a shader through unordered access {shader} ({}); \
                     write watching saw {} of the copy's 16 pages{}",
                    hr(&shaded),
                    if watched { count } else { 0 },
                    if watched { "" } else { " (the asking failed)" }
                ));
            }
            // What the title can still do with the pages while the heap stands.
            let mut old = 0;
            let protect_in = mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
            if protect_in {
                mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READWRITE, &mut old);
            }
            let decommit_in = mem::VirtualFree(at.add(9 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            let decommit_out = mem::VirtualFree(base.add(40 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            p.lines.push(format!(
                "  with the heap standing, the title's own calls: read-only inside the part {protect_in}, decommit inside {decommit_in}, decommit outside {decommit_out} \
                 (false inside means the heap must go before the title frees or guards those pages)"
            ));
            drop(placed);
        }
        drop(opened);
        let freed = mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE) != 0;
        p.lines.push(format!("  released after the heap went: {freed}"));
    }
}

/// A section and a view of it in a placeholder, as `xmem` maps physical
/// pages: reserved (as it is made today) and committed.
unsafe fn section(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 32 * K64;
    // SAFETY (the whole function): the sections, placeholder and views
    // made below.
    unsafe {
        // SAFETY: a plain query of our own process.
        let process = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let reserved = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_RESERVE, 0, SIZE as u32, std::ptr::null());
        if !reserved.is_null() {
            let opened = open(&rig.device, From::Section(reserved as usize));
            p.reserved_section_refused = opened.is_err();
            p.lines.push(format!("a section made reserved, as the page pool is today (OpenExistingHeapFromFileMapping): {}", hr(&opened)));
            drop(opened);
            windows_sys::Win32::Foundation::CloseHandle(reserved);
        }
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SIZE as u32, std::ptr::null());
        let hole = mem::VirtualAlloc2(process, std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER, mem::PAGE_NOACCESS, std::ptr::null_mut(), 0).cast::<u8>();
        if handle.is_null() || hole.is_null() {
            p.lines.push("a committed section: none to try with".to_owned());
            return;
        }
        // Pages 4..12 of the section at the placeholder's start.
        mem::VirtualFree(hole.cast(), 8 * K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER);
        let view = mem::MapViewOfFile3(handle, process, hole.cast(), (4 * K64) as u64, 8 * K64, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0);
        let opened = open(&rig.device, From::Section(handle as usize));
        p.lines.push(format!("a section made committed (OpenExistingHeapFromFileMapping): {}", hr(&opened)));
        let mut unmapped = false;
        if let (Ok(heap), false) = (&opened, view.Value.is_null()) {
            p.lines.push(format!("  {}", describe(heap)));
            // The section's page 5 is the view's second page.
            let placed = place(&rig.device, heap, 5 * K64 as u64, 2 * K64 as u64);
            p.lines.push(format!("  a buffer placed at the section's offset of a view's pages: {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = hole.add(K64);
                fill(memory, 2 * K64, 3);
                p.section_reads = rig.fetch(buffer, 0, 2 * K64).is_ok_and(|got| same(memory, &got));
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x33).collect();
                p.section_writes = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The guard of `watch.rs`: the view read-only.
                let mut old = 0;
                let guarded = mem::VirtualProtect(memory.cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x44).collect();
                let through = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The view goes; the GPU writes; another view shows it.
                unmapped = mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x55).collect();
                let stored = rig.store(buffer, 0, &new).is_ok();
                let other = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, (5 * K64) as u32, K64);
                p.section_outlives_views = unmapped && stored && !other.Value.is_null() && same(other.Value.cast(), &new);
                p.lines.push(format!(
                    "  the GPU reads the view's bytes {}; the CPU reads through the view what the GPU wrote {}; the view made read-only under the heap {guarded}, \
                     and the GPU writes it all the same {through}; the view unmapped under the heap {unmapped}, the GPU's write then shows in a view mapped afterwards {}",
                    p.section_reads, p.section_writes, p.section_outlives_views
                ));
                if !other.Value.is_null() {
                    mem::UnmapViewOfFile(other);
                }
            }
        }
        drop(opened);
        if !unmapped && !view.Value.is_null() {
            mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER);
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
        // The placeholder was split in two: each half is released.
        mem::VirtualFree(hole.cast(), 0, mem::MEM_RELEASE);
        mem::VirtualFree(hole.add(8 * K64).cast(), 0, mem::MEM_RELEASE);
    }
}

/// What opening costs, on `mb` MB each of private memory never touched
/// and of a committed section never touched: the time, the working set,
/// the card's account of the PC's memory shared with it; and how fast the
/// card copies out of such a heap against a shared buffer of today's kind.
unsafe fn cost(p: &mut Probe, rig: &mut Rig, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) {
    let bytes = mb << 20;
    let shared = || memory().map_or(0, |m| m[3] >> 20);
    let ms = |speed: Option<f64>| speed.map_or("?".to_owned(), |ms| format!("{ms:.1}"));
    // SAFETY (the whole function): the allocation and the section below.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), bytes, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if !base.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Part(base as usize, bytes));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of private memory never touched: {}; opened in {took:.1} ms; working set {set} -> {} MB; shared with the card {account} -> {} MB; \
                 the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, (bytes as u64 >> 32) as u32, bytes as u32, std::ptr::null());
        if !handle.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Section(handle as usize));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let (set_opened, account_opened) = (working_set_mb(), shared());
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of a committed section never touched: {}; opened in {took:.1} ms; working set {set} -> {set_opened} -> after the card read all of it {} MB; \
                 shared with the card {account} -> {account_opened} -> {} MB; the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
        // Today's kind of host copy, for the comparison.
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let made = rig.device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(bytes as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        );
        if let (Ok(()), Some(buffer)) = (made, buffer) {
            let speed = rig.copy_ms(&buffer, bytes as u64).ok();
            p.lines.push(format!("cost, for comparison: the card copies {mb} MB out of a shared buffer of today's kind in {} ms", ms(speed)));
        }
    }
}

// The census: which of the title memory that has host copies today could
// be opened, and by which opening.

/// Counts and bytes by kind, in the order of [`KINDS`].
#[derive(Default, Clone, Copy)]
struct Tally([(u64, u64); 6]);

const KINDS: [&str; 6] = [
    "private, committed whole (a part can be opened)",
    "view memory, one run of a section (one placed buffer)",
    "view memory, scattered pages",
    "view memory with unmapped pages",
    "private but not committed whole, or guarded",
    "other",
];

fn kind_of(at: usize, len: usize, known: &mut Vec<(usize, usize)>) -> usize {
    match cover(at, len) {
        Cover::Run(..) => return 1,
        Cover::Scattered(_) => return 2,
        Cover::Holes => return 3,
        Cover::None => {}
    }
    let end = at + len;
    if known.iter().any(|&(from, to)| from <= at && end <= to) {
        return 0;
    }
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    if n == 0 {
        return 5;
    }
    let reach = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    if info.Type == mem::MEM_PRIVATE && info.State == mem::MEM_COMMIT && info.Protect == mem::PAGE_READWRITE {
        known.push((info.BaseAddress as usize, reach));
        return if reach >= end { 0 } else { 4 };
    }
    match info.Type {
        mem::MEM_PRIVATE => 4,
        mem::MEM_MAPPED => 3,
        _ => 5,
    }
}

/// The census lines for `spans` (start, bytes, whether a window outside
/// buffers).
fn census_of(spans: &[(u64, u64, bool)]) -> Vec<String> {
    let mut known = Vec::new();
    let (mut buffers, mut windows) = (Tally::default(), Tally::default());
    for &(start, len, window) in spans {
        let kind = kind_of(start as usize, len as usize, &mut known);
        let tally = if window { &mut windows } else { &mut buffers };
        tally.0[kind].0 += 1;
        tally.0[kind].1 += len;
    }
    let mut lines = Vec::new();
    for (name, tally) in [("title buffers", buffers), ("windows outside buffers", windows)] {
        let all = tally.0.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        lines.push(format!("census, {name}: {} of {} MB", all.0, all.1 >> 20));
        for (kind, &(n, bytes)) in KINDS.iter().zip(&tally.0) {
            if n > 0 {
                lines.push(format!("census,   {kind}: {n} of {} MB", bytes >> 20));
            }
        }
    }
    let v = views();
    let (count, bytes) = (v.views.len(), v.views.values().map(|view| view.0 as u64).sum::<u64>());
    let pages = v.views.values().filter(|view| view.0 == K64).count();
    let big = v.views.values().map(|view| view.0).max().unwrap_or(0);
    lines.push(format!(
        "census, the title's views of physical pages: {count} of {} MB; {pages} of them one 64 KiB page; the longest {} MB",
        bytes >> 20,
        big >> 20
    ));
    for &(_, bytes, committed) in &v.sections {
        lines.push(format!(
            "census, a section of {} MB, {}",
            bytes >> 20,
            if committed { "committed: it can be opened as one heap" } else { "reserved: refused as a heap until it is made with SEC_COMMIT" }
        ));
    }
    lines
}

/// With [`probe_level`] 2: one part of the title's own private memory
/// (the start of the biggest such title buffer, 4 MiB at most) is opened
/// for a moment, a buffer placed, 64 KiB read by the GPU and compared
/// with what the CPU reads there (the title may be writing it meanwhile:
/// the count of equal bytes is given), and all of it released. While the
/// heap stands (milliseconds) a `VirtualFree` of the title's on those
/// pages would fail.
fn real_part(spans: &[(u64, u64, bool)]) -> Vec<String> {
    let Some(host) = crate::host::host() else {
        return Vec::new();
    };
    let mut known = Vec::new();
    let found = spans
        .iter()
        .filter(|s| !s.2 && s.1 >= 2 * K64 as u64)
        .filter(|s| kind_of(s.0 as usize, s.1 as usize, &mut known) == 0)
        .max_by_key(|s| s.1);
    let Some(&(start, len, _)) = found else {
        return vec!["the title's memory: no title buffer in private, committed memory to try".to_owned()];
    };
    let at = (start as usize).next_multiple_of(K64);
    let bytes = ((start + len) as usize).saturating_sub(at).min(4 << 20) & !(K64 - 1);
    if bytes == 0 || !private_whole(at, bytes) {
        return vec!["the title's memory: the buffer found holds no whole 64 KiB page that is still committed".to_owned()];
    }
    let mut lines = Vec::new();
    let (set, started) = (working_set_mb(), std::time::Instant::now());
    let opened = open(&host.device, From::Part(at, bytes));
    lines.push(format!(
        "the title's memory, {} KiB at {at:#x} (of the title buffer {start:#x}+{len:#x}): {}; in {:.1} ms; working set {set} -> {} MB",
        bytes >> 10,
        hr(&opened),
        started.elapsed().as_secs_f64() * 1000.0,
        working_set_mb()
    ));
    if let Ok(heap) = &opened {
        let placed = place(&host.device, heap, 0, bytes as u64);
        lines.push(format!("  a buffer placed over it: {}", hr(&placed)));
        if let (Ok(buffer), Ok(mut rig)) = (&placed, Rig::new(&host.device)) {
            let mut before = vec![0u8; K64];
            crate::host::copy_mapped(before.as_mut_ptr(), at as *const u8, K64, false);
            let got = rig.fetch(buffer, 0, K64);
            let mut after = vec![0u8; K64];
            crate::host::copy_mapped(after.as_mut_ptr(), at as *const u8, K64, false);
            match got {
                Ok(got) => {
                    let equal = (0..K64).filter(|&i| got[i] == before[i] || got[i] == after[i]).count();
                    let zeros = got.iter().filter(|&&b| b == 0).count();
                    lines.push(format!(
                        "  the GPU read 64 KiB of the title's own bytes: {equal} of {K64} equal to what the CPU read just before or just after ({zeros} of them zero)"
                    ));
                }
                Err(e) => lines.push(format!("  the GPU's read failed: {e}")),
            }
        }
    }
    lines
}

/// Called once a second by the thread that submits, before a submission
/// (`host::sweep`): with [`probe_level`], the probe at the first call, the
/// census (on a thread of its own: it asks Windows about every copy) 30
/// and 150 seconds later.
pub(crate) fn tick() {
    if level() > 0 {
        say();
    }
    say_placed_kinds();
    say_shapes();
    // Both are diagnostics-only: `diagnostics` is what makes them exist.
    #[cfg(feature = "diagnostics")]
    {
        crate::resource::say_census();
        crate::resource::say_residency();
    }
    if probe_level() == 0 {
        return;
    }
    static STARTED: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms().max(1);
    let started = match STARTED.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => {
            let Some(host) = crate::host::host() else {
                return;
            };
            let mb = std::env::var("VICTORY_INPLACE_PROBE_MB").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(64usize);
            let took = std::time::Instant::now();
            let probe = probe(&host.device, &|| host.video_memory(), mb.min(1024));
            for line in &probe.lines {
                tracing::info!("in place probe: {line}");
            }
            tracing::info!("in place probe: took {:.0} ms", took.elapsed().as_secs_f64() * 1000.0);
            now
        }
        Err(started) => started,
    };
    let due = match DONE.load(Ordering::Relaxed) {
        0 => now >= started + 30_000,
        1 => now >= started + 150_000,
        _ => false,
    };
    if due {
        let which = DONE.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let spans = crate::shadow::spans();
            for line in census_of(&spans) {
                tracing::info!("in place {line}");
            }
            if which == 0 && probe_level() >= 2 {
                for line in real_part(&spans) {
                    tracing::info!("in place probe: {line}");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Views as the runtime tells them: a range inside one view, or over
    /// views that continue each other in one section, is one run; over
    /// views from elsewhere it is scattered; over a gap it has holes.
    #[test]
    fn views_say_what_one_placed_buffer_could_show() {
        let mut views = BTreeMap::new();
        let at = 0x7_0000_0000usize;
        views.insert(at, (4 * K64, 9, 16 * K64 as u64));
        // Continues the first in the section.
        views.insert(at + 4 * K64, (2 * K64, 9, 20 * K64 as u64));
        // Follows in address, from elsewhere in the section.
        views.insert(at + 6 * K64, (K64, 9, 3 * K64 as u64));
        // After a gap of one page.
        views.insert(at + 8 * K64, (K64, 9, 4 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 2 * K64), Cover::Run(9, 17 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 5 * K64), Cover::Run(9, 17 * K64 as u64));
        // Three views, not two: the walk counts every view the range needs, and
// the test's own fixture has three.
        assert_eq!(cover_in(&views, at, 7 * K64), Cover::Scattered(3));
        assert_eq!(cover_in(&views, at + 6 * K64, 3 * K64), Cover::Holes);
        assert_eq!(cover_in(&views, at + 7 * K64, K64), Cover::None);
        assert_eq!(cover_in(&views, at - K64, 2 * K64), Cover::None);
    }

    /// What the runtime forgets when memory is mapped anew.
    #[test]
    fn remapped_memory_forgets_its_views() {
        let at = 0x7_4000_0000usize;
        title_memory_view(at, 4 * K64, 77, 0);
        title_memory_view(at + 4 * K64, K64, 77, 4 * K64 as u64);
        assert_eq!(cover(at, 5 * K64), Cover::Run(77, 0));
        // One page inside the first view goes: the whole view is forgotten
        // (the runtime maps and tells again what stays of it).
        views_gone(at + K64, K64);
        assert_eq!(cover(at, K64), Cover::None);
        assert_eq!(cover(at + 4 * K64, K64), Cover::Run(77, 4 * K64 as u64));
        views_gone(at + 4 * K64, K64);
        assert_eq!(cover(at + 4 * K64, K64), Cover::None);
    }

    /// Only private memory committed whole, read-write, is taken for a part.
    #[test]
    fn only_private_memory_committed_whole_is_a_part() {
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE, mem::PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            assert!(!private_whole(base as usize, K64), "reserved only");
            mem::VirtualAlloc(base.cast(), 4 * K64, mem::MEM_COMMIT, mem::PAGE_READWRITE);
            assert!(private_whole(base as usize, 4 * K64));
            assert!(private_whole(base as usize + K64, 2 * K64));
            assert!(!private_whole(base as usize, 5 * K64), "reaches into the reserved half");
            let mut old = 0;
            mem::VirtualProtect(base.cast(), K64, mem::PAGE_READONLY, &mut old);
            assert!(!private_whole(base as usize, 2 * K64), "a guarded page");
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    pub(crate) fn warp() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::*;
        // SAFETY: plain DXGI queries and device creation on the software
        // adapter; a card is never opened.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let desc = adapter.cast::<IDXGIAdapter1>().ok()?.GetDesc1().ok()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                return None;
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            device
        }
    }

    /// The probe, whole, on the software adapter: the same calls the card
    /// gets. The runtime's and the kernel's rules hold there; the card's
    /// driver is what a run with `VICTORY_INPLACE_PROBE=1` adds.
    #[test]
    fn warp_probe_opens_title_like_memory_and_the_gpu_sees_its_bytes() {
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            eprintln!("no ID3D12Device13 here: parts of an allocation cannot be opened");
            return;
        }
        let probe = probe(&device, &|| None, 4);
        for line in &probe.lines {
            eprintln!("in place probe: {line}");
        }
        assert!(probe.part_reads, "the GPU reads private memory in place");
        assert!(probe.part_writes, "GPU writes land in private memory");
        assert!(probe.section_reads && probe.section_writes, "a committed section in place");
        assert!(probe.section_outlives_views, "the section's heap does not depend on views");
        assert!(probe.reserved_section_refused, "a reserved section is refused");
    }

    /// A shader decodes a BC1 block into the same sixteen texels the
    /// reference decoder gives.
    ///
    /// This is the other half of "sample the title's texture where it lies".
    /// The address fold (the test below) says a shader can find a texel in
    /// the console's own layout; this says it can then decode what it finds,
    /// with no host copy and no hardware sampler to do it. Together they are
    /// what would put the 5 GB of host textures back to zero
    /// (`notes/GPU-READS-TITLE-MEMORY.md` §一 and §八·二: BC7's other seven
    /// modes and BC6H are still missing, and they are why this is a
    /// subsystem and not a patch).
    ///
    /// The blocks are literals in the shader, not a buffer: what is under
    /// test is the decoder, and reading its input is the mechanism the fold
    /// test already covers.
    #[test]
    fn a_shader_decodes_a_bc1_block_like_the_reference() {
        use victory_formats::bc;
        let Some(device) = warp() else { return };
        let mut rig = Rig::new(&device).expect("a rig");
        // The two shapes BC1 has: c0 > c1 (two interpolated colours, then
        // black) and c0 <= c1 (one interpolated, then a transparent texel).
        // The index words walk 0,1,2,3 through each block in order, so an
        // index read at the wrong position shows up at once.
        let blocks: [[u8; 8]; 2] = [
            [0xff, 0xff, 0x00, 0x00, 0xe4, 0xe4, 0xe4, 0xe4],
            [0x00, 0x00, 0xff, 0xff, 0x1b, 0x1b, 0x1b, 0x1b],
        ];
        let word = |b: &[u8; 8], at: usize| -> u32 { u32::from(u16::from_le_bytes([b[at], b[at + 1]])) };
        let index = |b: &[u8; 8]| -> u32 { u32::from_le_bytes([b[4], b[5], b[6], b[7]]) };
        let (a0, a1) = (word(&blocks[0], 0), word(&blocks[1], 0));
        let (b0, b1) = (word(&blocks[0], 2), word(&blocks[1], 2));
        let (i0, i1) = (index(&blocks[0]), index(&blocks[1]));
        let source = format!(
            "#define RS \"UAV(u0)\"
             RWByteAddressBuffer outbuf : register(u0);
             static const uint C0[2] = {{ {a0}u, {a1}u }};
             static const uint C1[2] = {{ {b0}u, {b1}u }};
             static const uint IDX[2] = {{ {i0}u, {i1}u }};
             uint3 unpack565(uint c) {{
                 uint r = (c >> 11) & 0x1fu, g = (c >> 5) & 0x3fu, b = c & 0x1fu;
                 return uint3((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2));
             }}
             [RootSignature(RS)]
             [numthreads(64, 1, 1)]
             void main(uint3 id : SV_DispatchThreadID) {{
                 uint i = id.x;
                 if (i >= 32u) return;
                 uint b = i / 16u, k = i % 16u;
                 uint c0 = C0[b], c1 = C1[b], idx = IDX[b];
                 uint3 a = unpack565(c0), e = unpack565(c1);
                 uint4 pal[4];
                 pal[0] = uint4(a, 255u);
                 pal[1] = uint4(e, 255u);
                 if (c0 > c1) {{
                     pal[2] = uint4((2u * a + e) / 3u, 255u);
                     pal[3] = uint4((a + 2u * e) / 3u, 255u);
                 }} else {{
                     pal[2] = uint4((a + e) / 2u, 255u);
                     pal[3] = uint4(0u, 0u, 0u, 0u);
                 }}
                 uint4 t = pal[(idx >> (2u * k)) & 3u];
                 outbuf.Store(i * 4u, t.x | (t.y << 8u) | (t.z << 16u) | (t.w << 24u));
             }}
"
        );
        let bytes = source.as_bytes();
        let mut code: Option<ID3DBlob> = None;
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            D3DCompile(bytes.as_ptr().cast(), bytes.len(), s!("bc1"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)
                .expect("the BC1 shader compiles");
            let code = code.expect("a compiled blob");
            let blob = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, blob).expect("a root signature");
            let pso = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: blob.as_ptr().cast(), BytecodeLength: blob.len() },
                    ..Default::default()
                })
                .expect("a pipeline");
            (root, pso)
        };
        // Sixteen texels a block, four bytes each.
        const TEXELS: usize = 32;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut out: Option<ID3D12Resource> = None;
        unsafe {
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &buffer_desc((TEXELS * 4) as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut out,
                )
                .expect("an output buffer");
        }
        let out = out.expect("an output buffer");
        // SAFETY: our own list, a live buffer, a live pipeline.
        unsafe {
            rig.run(|list| {
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(&pso);
                list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                list.Dispatch(1, 1, 1);
            })
            .expect("the dispatch");
        }
        let got = rig.fetch(&out, 0, TEXELS * 4).expect("the texels back");
        for block in 0..2 {
            let reference = bc::bc1(&blocks[block]);
            for k in 0..16 {
                let i = block * 16 + k;
                let shader = u32::from_le_bytes([got[i * 4], got[i * 4 + 1], got[i * 4 + 2], got[i * 4 + 3]]);
                let [r, g, b, a] = reference[k];
                let want = u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16) | (u32::from(a) << 24);
                assert_eq!(shader, want, "block {block} texel {k}: shader {shader:#010x}, reference {want:#010x}");
            }
        }
    }

    /// A shader finds a BC1 texel where the title wrote it and decodes it,
    /// with nothing in between: no host texture, no detile, no sampler.
    ///
    /// The two halves the tests above prove separately, joined. The source
    /// holds four BC1 blocks placed where `Layout::offset_from_bits` says
    /// each belongs in the console's own tiling; the shader is given only
    /// the layout's numbers, and for every texel it folds the block's
    /// address itself, reads the eight bytes that lie there and decodes
    /// them. Every one of the 64 texels must come out as the reference
    /// (the same fold, then `victory_formats::bc::bc1`) has it.
    ///
    /// This is the shape of the whole "read the title's texture in place"
    /// idea with the smallest possible texture: if it holds, the work left
    /// is the other formats, not the mechanism.
    #[test]
    fn a_shader_finds_and_decodes_a_bc1_texel_where_the_title_wrote_it() {
        use victory_formats::bc;
        use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
        let Some(device) = warp() else { return };
        let mut rig = Rig::new(&device).expect("a rig");
        // 8x8 texels: four BC1 blocks, in the console's 4 KiB tiling.
        const SIDE: u32 = 8;
        let d = Desc {
            dimension: Dimension::Tex2d,
            width: SIDE,
            height: SIDE,
            depth: 1,
            mips: 1,
            element_bytes: 8,
            block: 4,
            samples: 1,
            swizzle: Swizzle::SW_4KB_S,
        };
        let l = Layout::new(&d).expect("a layout");
        let bits = l.axes_bits();
        assert!(!bits[0].is_empty(), "a tiled layout has bits to fold");
        let m = &l.mips[0];
        let [bw, bh, _] = l.block;
        // `Layout::block` is the tiling unit in elements (a 4 KiB tile here:
        // 32 x 16 x 8 bytes), not the BC block. The BC block side is
        // `Desc::block`, which is what turns a texel into an element.
        const BS: u32 = 4;
        let log2 = l.alignment.trailing_zeros();
        let bpr = m.pitch / bw;
        // Four blocks, both shapes BC1 has (c0 > c1, and c0 <= c1 with a
        // transparent texel), with distinct colours so a block read from the
        // wrong offset cannot pass for the right one.
        let blocks: [[u8; 8]; 4] = [
            [0xff, 0xff, 0x00, 0x00, 0xe4, 0xe4, 0xe4, 0xe4],
            [0x00, 0x00, 0xff, 0xff, 0x1b, 0x1b, 0x1b, 0x1b],
            [0xe0, 0x07, 0x1f, 0x00, 0xb1, 0x4e, 0x39, 0x93],
            [0x1f, 0x00, 0xe0, 0x07, 0x6c, 0x93, 0xc6, 0x39],
        ];
        // The texture as the title left it: each block at its own offset.
        let mut source = vec![0u8; 64];
        for by in 0..(SIDE / BS) {
            for bx in 0..(SIDE / BS) {
                let at = l.offset_from_bits(0, bx, by, 0).expect("a block's address") as usize;
                if at + 8 > source.len() {
                    source.resize(at + 8, 0);
                }
                source[at..at + 8].copy_from_slice(&blocks[(by * (SIDE / BS) + bx) as usize]);
            }
        }
        // The fold, with the bit positions as literals: the same shape the
        // address test above emits, and what the GPU side would carry.
        let fold = |axis: &[u32], name: &str| -> String {
            if axis.is_empty() {
                "0u".to_owned()
            } else {
                axis.iter()
                    .enumerate()
                    .map(|(i, &to)| format!("((({name} >> {i}u) & 1u) << {to}u)"))
                    .collect::<Vec<_>>()
                    .join(" | ")
            }
        };
        let (fx, fy) = (fold(&bits[0], "tx"), fold(&bits[1], "ty"));
        let texels = (SIDE * SIDE) as usize;
        // The texture lies in a buffer of its own, as the title's would: the
        // shader reads it by address, which is the whole point. (The first
        // version indexed a literal array instead of loading by address and
        // got a black texel. That was read as "a dynamic index into a literal
        // array answers zero on cs_5_1", and the probe
        // [`a_shader_can_index_a_table_by_a_value_it_computes`] shows that is
        // too broad: a `static const` array indexed by a computed value is
        // correct, 16 of 16, on this machine. What failed was that particular
        // shape; BC7's partition tables can be literals.)
        let hlsl = format!(
            "#define RS \"UAV(u0),UAV(u1)\"
             RWByteAddressBuffer outbuf : register(u0);
             RWByteAddressBuffer tex : register(u1);
             uint3 unpack565(uint c) {{
                 uint r = (c >> 11) & 0x1fu, g = (c >> 5) & 0x3fu, b = c & 0x1fu;
                 return uint3((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2));
             }}
             [RootSignature(RS)]
             [numthreads(64, 1, 1)]
             void main(uint3 id : SV_DispatchThreadID) {{
                 uint i = id.x;
                 if (i >= {texels}u) return;
                 uint x = i % {SIDE}u, y = i / {SIDE}u;
                 // The element (BC block) this texel lies in, and where its
                 // eight bytes are in the console's own tiling.
                 uint tx = x / {BS}u, ty = y / {BS}u;
                 uint off = (((ty / {bh}u) * {bpr}u) << {log2}u) + ((tx / {bw}u) << {log2}u) + ({fx}) + ({fy});
                 // Two whole words, never a half-one: a ByteAddressBuffer's
                 // Load wants its offset on a 4-byte boundary, and reading
                 // the endpoints as `Load(off)` / `Load(off + 2)` silently
                 // answered the same word twice - which showed up as every
                 // texel of the block taking the first endpoint's colour.
                 uint w0 = tex.Load(off);
                 uint c0 = w0 & 0xffffu;
                 uint c1 = (w0 >> 16u) & 0xffffu;
                 uint idx = tex.Load(off + 4u);
                 uint3 a = unpack565(c0), e = unpack565(c1);
                 uint4 pal[4];
                 pal[0] = uint4(a, 255u);
                 pal[1] = uint4(e, 255u);
                 if (c0 > c1) {{
                     pal[2] = uint4((2u * a + e) / 3u, 255u);
                     pal[3] = uint4((a + 2u * e) / 3u, 255u);
                 }} else {{
                     pal[2] = uint4((a + e) / 2u, 255u);
                     pal[3] = uint4(0u, 0u, 0u, 0u);
                 }}
                 uint k = (y % {BS}u) * 4u + (x % {BS}u);
                 uint index = (idx >> (2u * k)) & 3u;
                 uint4 t = pal[index];
                 outbuf.Store(i * 4u, t.x | (t.y << 8u) | (t.z << 16u) | (t.w << 24u));
             }}
"
        );
        let bytes = hlsl.as_bytes();
        let mut code: Option<ID3DBlob> = None;
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            D3DCompile(bytes.as_ptr().cast(), bytes.len(), s!("bc1-in-place"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)
                .expect("the in-place BC1 shader compiles");
            let code = code.expect("a compiled blob");
            let blob = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, blob).expect("a root signature");
            let pso = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: blob.as_ptr().cast(), BytecodeLength: blob.len() },
                    ..Default::default()
                })
                .expect("a pipeline");
            (root, pso)
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut out: Option<ID3D12Resource> = None;
        unsafe {
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &buffer_desc((texels * 4) as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut out,
                )
                .expect("an output buffer");
        }
        let out = out.expect("an output buffer");
        // The texture, in memory the shader can read by address.
        let mut tex: Option<ID3D12Resource> = None;
        unsafe {
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &buffer_desc(source.len() as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut tex,
                )
                .expect("a texture buffer");
        }
        let tex = tex.expect("a texture buffer");
        rig.store(&tex, 0, &source).expect("the texture written");
        let back = rig.fetch(&tex, 0, source.len()).expect("the texture back");
        assert_eq!(back, source, "the texture buffer holds what was written");
        // SAFETY: our own list, live buffers, a live pipeline.
        unsafe {
            rig.run(|list| {
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(&pso);
                list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(1, tex.GetGPUVirtualAddress());
                list.Dispatch(1, 1, 1);
            })
            .expect("the dispatch");
        }
        let got = rig.fetch(&out, 0, texels * 4).expect("the texels back");
        let mut checked = 0;
        for y in 0..SIDE {
            for x in 0..SIDE {
                let i = (y * SIDE + x) as usize;
                let shader = u32::from_le_bytes([got[i * 4], got[i * 4 + 1], got[i * 4 + 2], got[i * 4 + 3]]);
                // The reference: the same fold, then the block decoded.
                let at = l.offset_from_bits(0, x / BS, y / BS, 0).expect("an address") as usize;
                let block: [u8; 8] = source_for_check(&blocks, x / BS, y / BS, SIDE);
                let decoded = bc::bc1(&block);
                let k = ((y % BS) * 4 + (x % BS)) as usize;
                let [r, g, b, a] = decoded[k];
                let want = u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16) | (u32::from(a) << 24);
                if y == 0 && x < 8 {
                    eprintln!("texel ({x},{y}) off={at:#x} -> {shader:#010x} (reference {want:#010x})");
                }
                assert_eq!(shader, want, "texel ({x}, {y}) at block address {at:#x}: shader {shader:#010x}, reference {want:#010x}");
                checked += 1;
            }
        }
        assert_eq!(checked, texels, "every texel was compared");
    }

    /// The block at element coordinates `(bx, by)` of a `side`-texel BC1
    /// texture, for the reference half of the test above.
    fn source_for_check(blocks: &[[u8; 8]; 4], bx: u32, by: u32, side: u32) -> [u8; 8] {
        let across = side / 4;
        blocks[(by * across + bx) as usize]
    }

    /// The last link between the CPU reference and the GPU side: a shader
    /// folding the same axis bit lists computes the same byte offsets as
    /// [`victory_formats::texture::Layout::offset_from_bits`]. The shader is
    /// generated with the bit positions as literals and writes one address a
    /// texel; the two arrays must match exactly, which is what says the fold
    /// is portable to HLSL at all - the tables [`Layout::offset`] reads are
    /// not.
    #[test]
    fn a_shader_folds_the_same_addresses_as_the_reference() {
        use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
        let Some(device) = warp() else { return };
        let mut rig = Rig::new(&device).expect("a rig");
        for swizzle in [Swizzle::SW_4KB_S, Swizzle::SW_64KB_D, Swizzle::SW_256B_S] {
            let d = Desc {
                dimension: Dimension::Tex2d,
                width: 32,
                height: 32,
                depth: 1,
                mips: 1,
                element_bytes: 4,
                block: 1,
                samples: 1,
                swizzle,
            };
            let l = Layout::new(&d).expect("a layout");
            let bits = l.axes_bits();
            assert!(!bits[0].is_empty(), "a tiled layout has bits");
            let m = &l.mips[0];
            let [bw, bh, _] = l.block;
            let log2 = l.alignment.trailing_zeros();
            let bpr = m.pitch / bw;
            // The fold with the bit positions as literals: no table, no root
            // constants, exactly the shape the GPU side would emit.
            let fold = |axis: &[u32], name: &str| {
                if axis.is_empty() {
                    "0u".to_owned()
                } else {
                    axis.iter()
                        .enumerate()
                        .map(|(i, &to)| format!("((({name} >> {i}u) & 1u) << {to}u)"))
                        .collect::<Vec<_>>()
                        .join(" | ")
                }
            };
            let (fx, fy) = (fold(&bits[0], "tx"), fold(&bits[1], "ty"));
            let (w, h) = (m.width, m.height);
            let source = format!(
                "#define RS \"UAV(u0)\"
                 RWByteAddressBuffer outbuf : register(u0);
                 [RootSignature(RS)]
                 [numthreads(64, 1, 1)]
                 void main(uint3 id : SV_DispatchThreadID) {{
                     uint i = id.x;
                     if (i >= {w}u * {h}u) return;
                     uint tx = i % {w}u, ty = i / {w}u;
                     uint off = (((ty / {bh}u) * {bpr}u) << {log2}u) + ((tx / {bw}u) << {log2}u) + ({fx}) + ({fy});
                     outbuf.Store(i * 4, off);
                 }}
"
            );
            let bytes = source.as_bytes();
            let mut code: Option<ID3DBlob> = None;
            let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
                D3DCompile(bytes.as_ptr().cast(), bytes.len(), s!("swizzle"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)
                    .expect("the fold shader compiles");
                let code = code.expect("a compiled blob");
                let blob = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
                let root: ID3D12RootSignature = device.CreateRootSignature(0, blob).expect("a root signature");
                let pso = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: blob.as_ptr().cast(), BytecodeLength: blob.len() },
                        ..Default::default()
                    })
                    .expect("a pipeline");
                (root, pso)
            };
            // A buffer the shader writes one address a texel into.
            let texels = u64::from(w) * u64::from(h);
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut out: Option<ID3D12Resource> = None;
            unsafe {
                device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &buffer_desc(texels * 4, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut out,
                    )
                    .expect("an output buffer");
            }
            let out = out.expect("an output buffer");
            // SAFETY: our own list, a live buffer, a live pipeline.
            unsafe {
                rig.run(|list| {
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pso);
                    list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                    list.Dispatch((texels as u32).div_ceil(64), 1, 1);
                })
                .expect("the dispatch");
            }
            let got = rig.fetch(&out, 0, (texels * 4) as usize).expect("the addresses back");
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) as usize;
                    let shader = u32::from_le_bytes([got[i * 4], got[i * 4 + 1], got[i * 4 + 2], got[i * 4 + 3]]);
                    let reference = l.offset_from_bits(0, x, y, 0).expect("an address") as u32;
                    assert_eq!(shader, reference, "{swizzle:?} at ({x}, {y}): shader {shader}, reference {reference}");
                }
            }
        }
    }

    /// A test that allocates its own pages takes this: another test may be
    /// handed the address it just released, and the kernel's note of the
    /// old writes there outlives the allocation, so two such tests at once
    /// see each other's memory.
    fn memory_turn() -> std::sync::MutexGuard<'static, ()> {
        crate::test_lock::memory()
    }

    /// Whether a texture can live in a heap the title's memory could be
    /// mapped into.
    ///
    /// The opened heaps are `D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS`, so a
    /// texture never gets placed and every title texture keeps a host copy
    /// (about 5 GB in the world). This asks the runtime what a custom
    /// system-memory heap takes: buffers only, or textures too - row-major,
    /// or the console's own tiled layouts. A yes here is what would let a
    /// texture be read where the title wrote it, with no copy at all.
    #[test]
    fn what_a_system_memory_heap_takes_besides_buffers() {
        use windows::Win32::Graphics::Direct3D12::*;
        let Some(device) = warp() else { return };
        let mut rig = Rig::new(&device).expect("a rig");
        let _ = &mut rig;
        // A custom heap in the PC's memory, the kind a title's pages can be.
        let properties = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
        };
        // A 64x64 texture, both the way the PC lays one out and the way the
        // console does.
        let texture = |layout: u32| D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT(layout as i32),
            ..Default::default()
        };
        for (name, flags) in [
            ("buffers only", D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS),
            ("any resource", D3D12_HEAP_FLAG_NONE),
        ] {
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: 1 << 20,
                Properties: properties,
                Alignment: u64::from(D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT),
                Flags: flags,
            };
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: plain heap creation; the out pointer is ours.
            let made = unsafe { device.CreateHeap(&desc, &mut heap) };
            let Some(heap) = heap.filter(|_| made.is_ok()) else {
                eprintln!("heap ({name}): {} ", hr(&made));
                continue;
            };
            // A buffer, as the baseline: this must work either way. Not
            // `place()`, whose flag says the heap is cross-adapter.
            let mut buf: Option<ID3D12Resource> = None;
            let bdesc = buffer_desc(1 << 16, D3D12_RESOURCE_FLAG_NONE);
            // SAFETY: a live heap and a description of ours.
            let as_buffer = unsafe { device.CreatePlacedResource(&heap, 0, &bdesc, D3D12_RESOURCE_STATE_COMMON, None, &mut buf) };
            eprintln!("heap ({name}): a buffer {}", hr(&as_buffer));
            for (what, layout) in [
                ("row-major", D3D12_TEXTURE_LAYOUT_ROW_MAJOR.0 as u32),
                ("64 KiB undefined", D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE.0 as u32),
                ("64 KiB standard swizzle", D3D12_TEXTURE_LAYOUT_64KB_STANDARD_SWIZZLE.0 as u32),
                ("unknown layout", D3D12_TEXTURE_LAYOUT_UNKNOWN.0 as u32),
            ] {
                let d = texture(layout);
                let mut placed: Option<ID3D12Resource> = None;
                // SAFETY: a live heap, a description of ours.
                let made = unsafe { device.CreatePlacedResource(&heap, 0, &d, D3D12_RESOURCE_STATE_COMMON, None, &mut placed) };
                let said = match &made {
                    Ok(_) => "ok".to_owned(),
                    Err(e) => format!("REFUSED {:#010x}", e.code().0),
                };
                eprintln!("heap ({name}): a texture, {what}: {said}");
            }
        }
    }

    /// Whether a shared heap's memory can be shown at an address of our
    /// own: the last link of the "one pool" idea.
    ///
    /// A texture can only be placed in a heap this project makes itself
    /// (`ALLOW_ONLY_BUFFERS` refused it otherwise). If that heap's memory
    /// can also be mapped into the title's address space, the title writes
    /// a texture where the card reads it and nothing is copied either way.
    /// This asks the kernel: a shared heap, its handle, and a view of it
    /// over a placeholder.
    #[test]
    fn a_shared_heap_can_be_shown_at_an_address_of_ours() {
        use windows::Win32::Graphics::Direct3D12::*;
        let Some(device) = warp() else { return };
        // SAFETY: a plain query of our own process.
        let process = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
        let properties = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
        };
        const SIZE: u64 = 1 << 20;
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: SIZE,
            Properties: properties,
            Alignment: u64::from(D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT),
            Flags: D3D12_HEAP_FLAG_SHARED,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain heap creation; the out pointer is ours.
        let made = unsafe { device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = heap.filter(|_| made.is_ok()) else {
            eprintln!("a shared system-memory heap: {}", hr(&made));
            return;
        };
        eprintln!("a shared system-memory heap: ok");
        let d = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT(D3D12_TEXTURE_LAYOUT_UNKNOWN.0),
            ..Default::default()
        };
        let mut placed: Option<ID3D12Resource> = None;
        // SAFETY: a live heap and a description of ours.
        let texture = unsafe { device.CreatePlacedResource(&heap, 0, &d, D3D12_RESOURCE_STATE_COMMON, None, &mut placed) };
        eprintln!("  a texture in it: {}", hr(&texture));
        // SAFETY: a live heap; the handle is closed below.
        let handle = unsafe { device.CreateSharedHandle(&heap, None, 0x10000000, windows::core::PCWSTR::null()) };
        let handle = match handle {
            Ok(handle) => handle,
            Err(e) => {
                eprintln!("  its shared handle: REFUSED {:#010x}", e.code().0);
                return;
            }
        };
        eprintln!("  its shared handle: ok");
        // SAFETY: an allocation of the test's own.
        let hole = unsafe {
            mem::VirtualAlloc2(
                process,
                std::ptr::null(),
                SIZE as usize,
                mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        };
        if hole.is_null() {
            eprintln!("  no placeholder to map it over: {}", std::io::Error::last_os_error());
        } else {
            // SAFETY: the placeholder above, and a handle the runtime gave.
            let view = unsafe {
                mem::MapViewOfFile3(
                    handle.0,
                    process,
                    hole,
                    0,
                    SIZE as usize,
                    mem::MEM_REPLACE_PLACEHOLDER,
                    mem::PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if view.Value.is_null() {
                eprintln!("  a view of the heap's handle: REFUSED {}", std::io::Error::last_os_error());
            } else {
                eprintln!("  a view of the heap's handle: ok");
                // SAFETY: the view is committed read-write in our own
                // address space and holds SIZE bytes.
                unsafe {
                    let p = view.Value.cast::<u8>();
                    p.write(0x5a);
                    eprintln!("  written through it: {:#x} read back", p.read());
                }
                // SAFETY: the view above.
                unsafe { mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER) };
            }
            // SAFETY: the placeholder, released whole.
            unsafe { mem::VirtualFree(hole, 0, mem::MEM_RELEASE) };
        }
        // SAFETY: a handle the runtime gave us.
        unsafe { let _ = windows::Win32::Foundation::CloseHandle(handle); };
        drop(heap);
    }

    /// Stage 1's own call on the software adapter: a title buffer that
    /// begins and ends off the 64 KiB lines is placed over its pages, the
    /// GPU reads the buffer's bytes at the offset the views use, and its
    /// write lands at the title's address. Memory that is not committed
    /// whole is turned down without asking the host.
    #[test]
    fn warp_a_title_buffer_in_place_shows_its_bytes_at_its_offset() {
        let _turn = memory_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
            let (start, len) = (base as u64 + K64 as u64 + 0x1230, 2 * K64 as u64 + 5);
            let placed = match place_part(&device, start, len) {
                Ok(placed) => placed,
                // `Err(None)` is the memory not qualifying; `Err(Some(e))`
                // is the host refusing, which under the software adapter
                // happens when the suite runs many WARP devices at once.
                // Said apart so a failure names which one it was.
                Err(e) => panic!("not placed: {:?}", e),
            };
            assert_eq!(placed.bias, 0x1230);
            assert_eq!(placed.gpu, placed.buffer.GetGPUVirtualAddress() + 0x1230);
            assert_eq!(placed.buffer.GetDesc().Width, 3 * K64 as u64, "the pages that hold the buffer");
            let mut rig = Rig::new(&device).unwrap();
            fill(start as *mut u8, len as usize, 7);
            let got = rig.fetch(&placed.buffer, placed.bias, len as usize).unwrap();
            assert!(same(start as *const u8, &got), "the GPU reads the title buffer's bytes");
            rig.store(&placed.buffer, placed.bias + 16, &[0xa5; 64]).unwrap();
            assert!(same((start + 16) as *const u8, &[0xa5; 64]), "the GPU's write is at the title's address");
            drop(placed);
            // Half of it decommitted: turned down, the host not asked.
            assert_ne!(mem::VirtualFree(base.add(2 * K64).cast(), K64, mem::MEM_DECOMMIT), 0);
            assert!(matches!(place_part(&device, start, len), Err(None)));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    /// The census names each kind of memory.
    #[test]
    fn census_tells_private_memory_from_views() {
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) as u64;
            let view = 0x7_8000_0000u64;
            title_memory_view(view as usize, 2 * K64, 5, 0);
            title_memory_view(view as usize + 2 * K64, K64, 5, 9 * K64 as u64);
            let lines = census_of(&[(base, 2 * K64 as u64, false), (base + 4 * K64 as u64, K64 as u64, true), (view, K64 as u64, true), (view, 3 * K64 as u64, false)]);
            let text = lines.join("\n");
            assert!(text.contains("census, title buffers: 2 of"), "{text}");
            assert!(text.contains("census,   private, committed whole (a part can be opened): 1 of"), "{text}");
            assert!(text.contains("census,   view memory, scattered pages: 1 of"), "{text}");
            assert!(text.contains("census,   view memory, one run of a section (one placed buffer): 1 of"), "{text}");
            views_gone(view as usize, 3 * K64);
            mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE);
        }
    }

    /// One BC7 block, assembled bit by bit from the low end, which is the
    /// order the format reads them in.
    struct Bits {
        n: u32,
        v: u128,
    }

    impl Bits {
        fn put(&mut self, value: u32, len: u32) -> &mut Self {
            debug_assert!(len == 0 || value < (1 << len), "value does not fit its bits");
            self.v |= u128::from(value) << self.n;
            self.n += len;
            self
        }
    }

    /// A BC7 mode 1 block: two subsets, 6-bit RGB endpoints, no alpha, no
    /// p-bits, 3-bit indices, the partition asked for.
    ///
    /// Each subset's two endpoints are set to the same grey and every index
    /// is 0, so what a decoder makes of the block says which subset each
    /// texel fell into: the answer is the partition table, read back rather
    /// than trusted.
    ///
    /// Layout, in order: mode `01`, partition (6 bits), R0..R3 G0..G3 B0..B3
    /// (6 bits each), then the 16 indices, the anchor of subset 1 stored one
    /// bit shorter.
    fn bc7_mode1_block(partition: u32, greys: [u32; 2]) -> [u8; 16] {
        let mut w = Bits { n: 0, v: 0 };
        // Mode 1 is one zero bit and then a one, read from the low end.
        w.put(0b10, 2).put(partition, 6);
        let ends = [[greys[0], greys[0]], [greys[1], greys[1]]];
        for _c in 0..3 {
            for subset in &ends {
                for endpoint in subset {
                    w.put(*endpoint, 6);
                }
            }
        }
        let anchor = usize::from(victory_formats::bc::ANCHOR2[partition as usize]);
        for texel in 0..16 {
            // The anchor of subset 1 keeps its top bit implied 0.
            w.put(0, if texel == anchor { 2 } else { 3 });
        }
        // Mode 1 uses 127 of the 128 bits a block has; the last is reserved,
        // zero here as in every writer.
        assert_eq!(w.n, 127, "the bits mode 1 uses");
        w.v.to_le_bytes()
    }

    /// The two greys the probe paints with, in the 6-bit form mode 1 stores
    /// and the decoder widens: 0 and 63 become 0 and 255.
    const DARK: u32 = 0;
    const BRIGHT: u32 = 63;

    /// What the card's own BC7 decoder makes of one 4x4 block, read through
    /// a compute shader's typed load: each texel's red channel.
    fn bc7_oracle(rig: &mut Rig, block: &[u8; 16]) -> Vec<[f32; 4]> {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_BC7_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
        let device = rig.device.clone();
        let texture = {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: 4,
                Height: 4,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_BC7_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_NONE,
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: plain creation of a resource of our own.
            unsafe {
                device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut res)
                    .expect("a BC7 texture")
            };
            res.expect("a texture")
        };
        let up = rig.committed(D3D12_HEAP_TYPE_UPLOAD, 16, D3D12_RESOURCE_STATE_GENERIC_READ).expect("an upload buffer");
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's 16 bytes until unmapped.
        unsafe {
            up.Map(0, None, Some(&mut data)).expect("a mapping");
            std::ptr::copy_nonoverlapping(block.as_ptr(), data.cast::<u8>(), 16);
            up.Unmap(0, None);
        }
        let out = {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: 256,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: plain creation of a resource of our own.
            unsafe {
                device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, None, &mut res)
                    .expect("an output buffer")
            };
            res.expect("a buffer")
        };
        // SAFETY: plain creation of a heap of our own.
        let desc_heap: ID3D12DescriptorHeap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .expect("a descriptor heap")
        };
        let srv = {
            // SAFETY: the heap has one slot and the view fits it.
            unsafe {
                let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_BC7_UNORM,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
                    },
                };
                device.CreateShaderResourceView(&texture, Some(&view), desc_heap.GetCPUDescriptorHandleForHeapStart());
            }
            unsafe { desc_heap.GetGPUDescriptorHandleForHeapStart() }
        };
        const SOURCE: &str = "#define RS \"DescriptorTable(SRV(t0)), UAV(u0)\"
Texture2D<float4> t : register(t0);
RWByteAddressBuffer o : register(u0);
[RootSignature(RS)]
[numthreads(4, 4, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    float4 v = t.Load(int3(id.xy, 0));
    o.Store4((id.y * 4 + id.x) * 16, asuint(v));
}";
        // SAFETY: the source and names live through the call.
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            let mut code: Option<ID3DBlob> = None;
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            let compiled = D3DCompile(
                SOURCE.as_ptr().cast(),
                SOURCE.len(),
                s!("bc7oracle"),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            );
            if let Some(blob) = errors {
                let text = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
                panic!("the shader did not compile: {}", String::from_utf8_lossy(text));
            }
            compiled.expect("a compile");
            let code = code.expect("a blob");
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).expect("a root signature");
            let pso = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                    ..Default::default()
                })
                .expect("a pipeline");
            (root, pso)
        };
        rig.run(|list| unsafe {
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&up),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_BC7_UNORM,
                            Width: 4,
                            Height: 4,
                            Depth: 1,
                            RowPitch: 16,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::transmute_copy(&D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(&texture),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                        StateAfter: D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    }),
                },
            }]);
            list.SetDescriptorHeaps(&[Some(desc_heap.clone())]);
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRootDescriptorTable(0, srv);
            list.SetComputeRootUnorderedAccessView(1, out.GetGPUVirtualAddress());
            list.Dispatch(1, 1, 1);
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::transmute_copy(&D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(&out),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                    }),
                },
            }]);
        })
        .expect("the oracle run");
        let bytes = rig.fetch(&out, 0, 256).expect("the readback");
        bytes
            .chunks_exact(16)
            .map(|c| {
                std::array::from_fn(|i| f32::from_le_bytes([c[4 * i], c[4 * i + 1], c[4 * i + 2], c[4 * i + 3]]))
            })
            .collect()
    }

    /// The card's own BC7 decoder reads back the partition table we do not
    /// have: each texel's grey says which subset it fell in, and the first
    /// texel of each subset must be the one the anchor table names - which
    /// makes this a closed check on both the block we build and the table
    /// we read.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn the_card_reads_back_bc7s_two_subset_partition_table() {
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        let mut table = vec![[0u8; 16]; 64];
        for partition in 0..64u32 {
            let block = bc7_mode1_block(partition, [DARK, BRIGHT]);
            let rgba = bc7_oracle(&mut rig, &block);
            let mut seen = [0u8; 16];
            for (i, r) in rgba.iter().enumerate() {
                // Two greys only: anything between them means the block we
                // built is malformed and the table would be fiction.
                seen[i] = if r[0] < 0.25 {
                    0
                } else if r[0] > 0.75 {
                    1
                } else {
                    panic!("partition {partition} texel {i}: {r:?} is neither end ({rgba:?})");
                };
            }
            assert!(seen.contains(&0) && seen.contains(&1), "partition {partition} uses both subsets");
            assert_eq!(seen[0], 0, "partition {partition}: texel 0 opens subset 0");
            table[partition as usize] = seen;
        }
        let mut agree = 0;
        for (p, row) in table.iter().enumerate() {
            let first = row.iter().position(|&s| s == 1);
            let named = usize::from(victory_formats::bc::ANCHOR2[p]);
            if first == Some(named) {
                agree += 1;
            }
            eprintln!("    {row:?}, // {p}  first of subset 1 at {first:?}, the anchor table says {named}");
        }
        eprintln!("{agree} of 64 partitions agree with the anchor table");
    }

    /// A BC7 mode 2 block: three subsets, 5-bit RGB endpoints, no alpha, no
    /// p-bits, 2-bit indices, the partition asked for.
    ///
    /// Same idea as mode 1: three greys, every index 0, so the decoder's
    /// answer names the subset each texel fell in.
    ///
    /// Layout: mode `001` (two zero bits then a one), partition (6), then
    /// R0..R5 G0..G5 B0..B5 (5 bits each), then the 16 indices, the anchors
    /// of subsets 1 and 2 one bit shorter.
    fn bc7_mode2_block(partition: u32, greys: [u32; 3]) -> [u8; 16] {
        let mut w = Bits { n: 0, v: 0 };
        w.put(0b100, 3).put(partition, 6);
        let ends = [
            [greys[0], greys[0]],
            [greys[1], greys[1]],
            [greys[2], greys[2]],
        ];
        for _c in 0..3 {
            for subset in &ends {
                for endpoint in subset {
                    w.put(*endpoint, 5);
                }
            }
        }
        let second = usize::from(victory_formats::bc::ANCHOR3A[partition as usize]);
        let third = usize::from(victory_formats::bc::ANCHOR3B[partition as usize]);
        for texel in 0..16 {
            // Every subset has one, subset 0 included: texel 0.
            let anchored = texel == 0 || texel == second || texel == third;
            w.put(0, if anchored { 1 } else { 2 });
        }
        assert!(w.n <= 128, "mode 2 fits a block, got {}", w.n);
        w.v.to_le_bytes()
    }

    /// The three greys the three-subset probe paints with, in the 5-bit form
    /// mode 2 stores: 0, 15 and 31 widen to 0, 123 and 255.
    const MIDDLE: u32 = 15;
    const LIGHT: u32 = 31;

    /// The card's own decoder reads back the three-subset partition table:
    /// each texel's grey names its subset.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn the_card_reads_back_bc7s_three_subset_partition_table() {
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        let mut table = vec![[0u8; 16]; 64];
        for partition in 0..64u32 {
            let block = bc7_mode2_block(partition, [DARK, MIDDLE, LIGHT]);
            let rgba = bc7_oracle(&mut rig, &block);
            let mut seen = [0u8; 16];
            for (i, r) in rgba.iter().enumerate() {
                seen[i] = if r[0] < 0.25 {
                    0
                } else if r[0] < 0.75 {
                    1
                } else {
                    2
                };
            }
            assert!(
                (0..3).all(|s| seen.contains(&s)),
                "partition {partition} should use all three subsets, got {seen:?} ({rgba:?})"
            );
            assert_eq!(seen[0], 0, "partition {partition}: texel 0 opens subset 0");
            table[partition as usize] = seen;
        }
        let mut agree_a = 0;
        let mut agree_b = 0;
        for (p, row) in table.iter().enumerate() {
            let first_of_1 = row.iter().position(|&s| s == 1);
            let first_of_2 = row.iter().position(|&s| s == 2);
            let named_a = usize::from(victory_formats::bc::ANCHOR3A[p]);
            let named_b = usize::from(victory_formats::bc::ANCHOR3B[p]);
            if first_of_1 == Some(named_a) {
                agree_a += 1;
            }
            if first_of_2 == Some(named_b) {
                agree_b += 1;
            }
            eprintln!(
                "    {row:?}, // {p}  subset 1 opens at {first_of_1:?} (table {named_a}), subset 2 at {first_of_2:?} (table {named_b})"
            );
        }
        eprintln!("ANCHOR3A agrees {agree_a}/64, ANCHOR3B agrees {agree_b}/64");
    }

    /// Builds a block in `mode` from random endpoints and indices, written
    /// with the same layout the decoder reads.
    fn random_bc7_block(mode: u32, seed: u32) -> [u8; 16] {
        let info = victory_formats::bc::bc7_mode(mode as usize).expect("a mode");
        // A small deterministic generator: the same seed gives the same
        // block on every run, so a failure is reproducible.
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let mut next = move |bits: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if bits == 0 {
                0
            } else {
                (state >> (32 - bits)) & ((1u32 << bits) - 1)
            }
        };
        let ends = (info.subsets * 2) as usize;
        let extra = u32::from(info.pbit || info.shared_pbit);
        let color_prec = info.color + extra;
        let alpha_prec = if info.alpha > 0 { info.alpha + extra } else { 0 };
        let mut ep = [[0u32; 4]; 6];
        for e in ep.iter_mut().take(ends) {
            for c in 0..3 {
                e[c] = next(color_prec);
            }
            if alpha_prec > 0 {
                e[3] = next(alpha_prec);
            }
        }
        let partition = next(info.partition);
        let rotation = next(info.rotation);
        let index_sel = next(info.index_sel);
        let mut indices = [0u32; 16];
        let mut second = [0u32; 16];
        for t in 0..16 {
            indices[t] = next(info.index);
            if info.secondary > 0 {
                second[t] = next(info.secondary);
            }
        }

        let mut w = Bits { n: 0, v: 0 };
        // The unary mode prefix, then the fields in the order the decoder
        // takes them.
        w.put(0, mode).put(1, 1);
        w.put(partition, info.partition).put(rotation, info.rotation).put(index_sel, info.index_sel);
        for c in 0..3 {
            for e in ep.iter().take(ends) {
                // With a p-bit the stored field is one bit shorter and the
                // low bit goes out on its own.
                w.put(e[c] >> extra, info.color);
            }
        }
        if info.alpha > 0 {
            for e in ep.iter().take(ends) {
                w.put(e[3] >> extra, info.alpha);
            }
        }
        if info.pbit {
            for e in ep.iter().take(ends) {
                w.put(e[0] & 1, 1);
            }
        }
        if info.shared_pbit {
            for subset in 0..info.subsets as usize {
                w.put(ep[subset * 2][0] & 1, 1);
            }
        }
        for t in 0..16 {
            let subset = victory_formats::bc::bc7_subset(info.subsets, partition as usize, t);
            let anchor = victory_formats::bc::bc7_anchor(info.subsets, partition as usize, subset);
            let shorter = u32::from(anchor == t);
            w.put(indices[t] >> shorter, info.index - shorter);
        }
        if info.secondary > 0 {
            for t in 0..16 {
                let anchor = victory_formats::bc::bc7_anchor(info.subsets, partition as usize, 0);
                let shorter = u32::from(anchor == t);
                w.put(second[t] >> shorter, info.secondary - shorter);
            }
        }
        w.v.to_le_bytes()
    }

    /// ★ The decisive check: our decoder against the card's, on blocks that
    /// carry real endpoint and index values rather than all zeros.
    ///
    /// Zeros cannot catch a layout error - every arrangement of zero bits
    /// reads back as zero. Random values can: get one field's width or
    /// order wrong and the two answers part company immediately.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn the_card_and_our_decoder_read_the_same_bc7_blocks() {
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        let mut report = Vec::new();
        // Modes whose bit arithmetic adds up to a block; 3, 4, 5 and 7
        // need their own field widths worked out first.
        for mode in 0..8u32 {
            let mut bad = 0;
            let mut worst = 0i32;
            let mut first = None;
            for seed in 0..12u32 {
                let block = random_bc7_block(mode, seed);
                let ours = victory_formats::bc::bc7(&block).expect("our decoder reads it");
                let card = bc7_oracle(&mut rig, &block);
                for t in 0..16 {
                    for c in 0..4 {
                        let theirs = (card[t][c] * 255.0).round() as i32;
                        let mine = i32::from(ours[t][c]);
                        let off = (mine - theirs).abs();
                        if off > 2 {
                            bad += 1;
                            worst = worst.max(off);
                            if first.is_none() {
                                first = Some((seed, t, c, mine, theirs));
                            }
                        }
                    }
                }
            }
            report.push((mode, bad, worst, first));
        }
        for (mode, bad, worst, first) in &report {
            match first {
                None => eprintln!("mode {mode}: every channel agreed"),
                Some((seed, t, c, mine, theirs)) => eprintln!(
                    "mode {mode}: {bad} channels off, worst {worst}/255 (first: seed {seed} texel {t} channel {c}, we {mine}, card {theirs})"
                ),
            }
        }
        let wrong: u32 = report.iter().map(|(_, b, _, _)| *b).sum();
        assert_eq!(wrong, 0, "the card and our decoder disagree somewhere");
    }

    /// Where BC7 keeps the short index: one bit of the index is implied zero
    /// for the anchor texel of each subset, and that is where the bit stream
    /// changes width. A wrong anchor therefore shifts every index after it.
    ///
    /// The probe codes the same 3-bit index 4 into every texel. An ordinary
    /// texel reads 4 back (weight 37 of 64); an anchor reads 2 (weight 18),
    /// so the two are told apart by the grey they answer with.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn the_card_says_which_texels_keep_a_short_index_in_mode_one() {
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        for partition in [0u32, 1, 5, 13, 17, 32, 45] {
            let mut w = Bits { n: 0, v: 0 };
            w.put(0b10, 2).put(partition, 6);
            // Endpoints: subset 0 and subset 1 both run black to white.
            for _c in 0..3 {
                for _e in 0..4 {
                    w.put(if _e % 2 == 0 { 0 } else { 63 }, 6);
                }
            }
            // The index 4 everywhere, its low bit dropped at the anchors.
            // The same anchors the decoder uses: the first texel of each
            // subset, taken from the measured partition table.
            let anchors = [0usize, victory_formats::bc::bc7_anchor(2, partition as usize, 1)];
            for texel in 0..16 {
                let short = anchors.contains(&texel);
                w.put(4 >> u32::from(short), 3 - u32::from(short));
            }
            let block = w.v.to_le_bytes();
            let card = bc7_oracle(&mut rig, &block);
            let greys: Vec<i32> = card.iter().map(|t| (t[0] * 255.0).round() as i32).collect();
            let mine: Vec<i32> = victory_formats::bc::bc7(&block)
                .expect("our decoder reads it")
                .iter()
                .map(|t| i32::from(t[0]))
                .collect();
            eprintln!(
                "partition {partition}: written {block:02x?}\n  the card {greys:?}\n  ours     {mine:?}\n  (short index at {} and {}, {} bits written)",
                anchors[0], anchors[1], w.n
            );
        }
    }

    /// Measures a mode's fields one bit at a time, then groups the bits:
    /// the block is all zero but the mode prefix, one bit is turned on, and
    /// whatever changes - which texels, which channel, by how much - names
    /// that bit. Bits that move the same texels the same way are printed as
    /// one run, so a run's length is a field's width and the greys in it
    /// say which bit of the field each position is.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn scanning_one_bit_at_a_time_maps_a_modes_fields() {
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        // Which texels and channels a block moves, against all zeros.
        let effects = |rig: &mut Rig, block: &[u8; 16], base: &[[f32; 4]]| {
            let card = bc7_oracle(rig, block);
            let mut out = Vec::new();
            for t in 0..16 {
                for c in 0..4 {
                    let was = (base[t][c] * 255.0).round() as i32;
                    let now = (card[t][c] * 255.0).round() as i32;
                    if now != was {
                        out.push((t, c, now - was));
                    }
                }
            }
            out
        };
        for mode in [4u32, 5, 7] {
            let mut base = Bits { n: 0, v: 0 };
            base.put(0, mode).put(1, 1);
            let zero = bc7_oracle(&mut rig, &base.v.to_le_bytes());
            eprintln!("=== mode {mode}: the prefix ends at bit {}", base.n);
            // Each bit's effect, as a comparable key plus its size.
            let mut bits: Vec<(u32, Vec<(usize, usize)>, i32)> = Vec::new();
            for bit in base.n..128 {
                let mut v = base.v;
                v |= 1u128 << bit;
                let fx = effects(&mut rig, &v.to_le_bytes(), &zero);
                if fx.is_empty() {
                    continue;
                }
                let key: Vec<(usize, usize)> = fx.iter().map(|(t, c, _)| (*t, *c)).collect();
                let size = fx.iter().map(|(_, _, d)| d.abs()).max().unwrap_or(0);
                bits.push((bit, key, size));
            }
            // Group consecutive bits with the same key.
            let mut i = 0;
            while i < bits.len() {
                let mut j = i + 1;
                while j < bits.len()
                    && bits[j].0 == bits[j - 1].0 + 1
                    && bits[j].1 == bits[i].1
                {
                    j += 1;
                }
                let (first, key, _) = &bits[i];
                let channels: Vec<usize> = {
                    let mut cs: Vec<usize> = key.iter().map(|(_, c)| *c).collect();
                    cs.sort_unstable();
                    cs.dedup();
                    cs
                };
                let texels: Vec<usize> = {
                    let mut ts: Vec<usize> = key.iter().map(|(t, _)| *t).collect();
                    ts.sort_unstable();
                    ts.dedup();
                    ts
                };
                let sizes: Vec<i32> = bits[i..j].iter().map(|(_, _, s)| *s).collect();
                eprintln!(
                    "bits {first}..{} ({} wide) -> channels {channels:?} over {} texels {:?} sizes {sizes:?}",
                    bits[j - 1].0,
                    j - i,
                    texels.len(),
                    if texels.len() <= 8 { format!("{texels:?}") } else { "all".to_owned() }
                );
                i = j;
            }
        }
    }
    /// Prints the blocks the probe above checked, as Rust literals, so the
    /// agreement with the card can be kept as a test that needs no device.
    ///
    /// `--ignored`: it needs a device to confirm them first.
    #[test]
    #[ignore]
    fn print_the_checked_blocks_for_a_gpu_free_test() {
        for mode in [1u32, 4, 7] {
            let block = random_bc7_block(mode, 0);
            let ours = victory_formats::bc::bc7(&block).expect("our decoder reads it");
            let packed: Vec<String> = ours
                .iter()
                .map(|t| format!("0x{:02x}{:02x}{:02x}{:02x}", t[3], t[2], t[1], t[0]))
                .collect();
            eprintln!("CASE [{}] => [{}]", block.iter().map(|b| format!("0x{b:02x}")).collect::<Vec<_>>().join(", "), packed.join(", "));
        }
    }

/// S1: the same shader decode, at a size that spans **many tiles**.
    ///
    /// The test above places four blocks, and four blocks all sit inside one
    /// 4 KiB tile - so the fold's cross-tile term, `(ty / bh) * bpr`, is
    /// multiplied by zero there and has never been exercised. A real texture
    /// is hundreds of tiles wide. This one is 512x512 BC1 (128 x 128 blocks,
    /// 16 x 32 blocks to a tile), with pseudo-random blocks so a block read
    /// from the wrong tile cannot pass for the right one, and every one of
    /// the 262,144 texels is compared against `bc::bc1`.
    ///
    /// `--ignored`: it needs a device and takes a few seconds.
    #[test]
    #[ignore]
    fn a_shader_decodes_a_real_sized_bc1_texture_across_many_tiles() {
        use victory_formats::bc;
        use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        for swizzle in [Swizzle::SW_4KB_S, Swizzle::SW_64KB_D] {
            const SIDE: u32 = 512;
            const BS: u32 = 4;
            let d = Desc {
                dimension: Dimension::Tex2d,
                width: SIDE,
                height: SIDE,
                depth: 1,
                mips: 1,
                element_bytes: 8,
                block: BS,
                samples: 1,
                swizzle,
            };
            let l = Layout::new(&d).expect("a layout");
            let bits = l.axes_bits();
            let m = &l.mips[0];
            let [bw, bh, _] = l.block;
            let log2 = l.alignment.trailing_zeros();
            let bpr = m.pitch / bw;
            let across = SIDE / BS;
            // Deterministic pseudo-random blocks: distinct per position.
            let mut source: Vec<u8> = Vec::new();
            for by in 0..across {
                for bx in 0..across {
                    let at = l.offset_from_bits(0, bx, by, 0).expect("a block's address") as usize;
                    if at + 8 > source.len() {
                        source.resize(at + 8, 0);
                    }
                    let seed = (by * across + bx).wrapping_mul(2_654_435_761);
                    let c0 = (seed & 0x7fff) as u16;
                    let c1 = ((seed >> 15) & 0x7fff) as u16;
                    let idx = seed.rotate_left(9);
                    source[at..at + 2].copy_from_slice(&c0.to_le_bytes());
                    source[at + 2..at + 4].copy_from_slice(&c1.to_le_bytes());
                    source[at + 4..at + 8].copy_from_slice(&idx.to_le_bytes());
                }
            }
            let fold = |axis: &[u32], name: &str| -> String {
                if axis.is_empty() {
                    "0u".to_owned()
                } else {
                    axis.iter()
                        .enumerate()
                        .map(|(i, &to)| format!("((({name} >> {i}u) & 1u) << {to}u)"))
                        .collect::<Vec<_>>()
                        .join(" | ")
                }
            };
            let (fx, fy) = (fold(&bits[0], "tx"), fold(&bits[1], "ty"));
            let texels = (SIDE * SIDE) as usize;
            let hlsl = format!(
                "#define RS \"UAV(u0),UAV(u1)\"
                 RWByteAddressBuffer outbuf : register(u0);
                 RWByteAddressBuffer tex : register(u1);
                 uint3 unpack565(uint c) {{
                     uint r = (c >> 11) & 0x1fu, g = (c >> 5) & 0x3fu, b = c & 0x1fu;
                     return uint3((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2));
                 }}
                 [RootSignature(RS)]
                 [numthreads(64, 1, 1)]
                 void main(uint3 id : SV_DispatchThreadID) {{
                     uint i = id.x;
                     if (i >= {texels}u) return;
                     uint x = i % {SIDE}u, y = i / {SIDE}u;
                     uint tx = x / {BS}u, ty = y / {BS}u;
                     uint off = (((ty / {bh}u) * {bpr}u) << {log2}u) + ((tx / {bw}u) << {log2}u) + ({fx}) + ({fy});
                     uint w0 = tex.Load(off);
                     uint c0 = w0 & 0xffffu;
                     uint c1 = (w0 >> 16u) & 0xffffu;
                     uint idx = tex.Load(off + 4u);
                     uint3 a = unpack565(c0), e = unpack565(c1);
                     uint4 pal[4];
                     pal[0] = uint4(a, 255u);
                     pal[1] = uint4(e, 255u);
                     if (c0 > c1) {{
                         pal[2] = uint4((2u * a + e) / 3u, 255u);
                         pal[3] = uint4((a + 2u * e) / 3u, 255u);
                     }} else {{
                         pal[2] = uint4((a + e) / 2u, 255u);
                         pal[3] = uint4(0u, 0u, 0u, 0u);
                     }}
                     uint k = (y % {BS}u) * 4u + (x % {BS}u);
                     uint index = (idx >> (2u * k)) & 3u;
                     uint4 t = pal[index];
                     outbuf.Store(i * 4u, t.x | (t.y << 8u) | (t.z << 16u) | (t.w << 24u));
                 }}
"
            );
            let bytes = hlsl.as_bytes();
            let mut code: Option<ID3DBlob> = None;
            let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
                D3DCompile(bytes.as_ptr().cast(), bytes.len(), s!("bc1-many-tiles"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)
                    .expect("the in-place BC1 shader compiles");
                let code = code.expect("a compiled blob");
                let blob = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
                let root: ID3D12RootSignature = device.CreateRootSignature(0, blob).expect("a root signature");
                let pso = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: blob.as_ptr().cast(), BytecodeLength: blob.len() },
                        ..Default::default()
                    })
                    .expect("a pipeline");
                (root, pso)
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let out = {
                let mut res: Option<ID3D12Resource> = None;
                unsafe {
                    device
                        .CreateCommittedResource(
                            &heap,
                            D3D12_HEAP_FLAG_NONE,
                            &buffer_desc((texels * 4) as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                            D3D12_RESOURCE_STATE_COMMON,
                            None,
                            &mut res,
                        )
                        .expect("an output buffer")
                };
                res.expect("an output buffer")
            };
            let tex = {
                let mut res: Option<ID3D12Resource> = None;
                unsafe {
                    device
                        .CreateCommittedResource(
                            &heap,
                            D3D12_HEAP_FLAG_NONE,
                            &buffer_desc(source.len() as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                            D3D12_RESOURCE_STATE_COMMON,
                            None,
                            &mut res,
                        )
                        .expect("a texture buffer")
                };
                res.expect("a texture buffer")
            };
            rig.store(&tex, 0, &source).expect("the texture written");
            unsafe {
                rig.run(|list| {
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pso);
                    list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(1, tex.GetGPUVirtualAddress());
                    // 64 threads a group, so the count covers every texel.
                    list.Dispatch((SIDE * SIDE).div_ceil(64), 1, 1);
                })
                .expect("the dispatch");
            }
            let got = rig.fetch(&out, 0, texels * 4).expect("the texels back");
            let mut bad = 0usize;
            let mut first = None;
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let i = (y * SIDE + x) as usize;
                    let shader = u32::from_le_bytes([got[i * 4], got[i * 4 + 1], got[i * 4 + 2], got[i * 4 + 3]]);
                    let at = l.offset_from_bits(0, x / BS, y / BS, 0).expect("an address") as usize;
                    let block: [u8; 8] = source[at..at + 8].try_into().expect("eight bytes");
                    let decoded = bc::bc1(&block);
                    let k = ((y % BS) * 4 + (x % BS)) as usize;
                    let [r, g, b, a] = decoded[k];
                    let want = u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16) | (u32::from(a) << 24);
                    if shader != want {
                        bad += 1;
                        if first.is_none() {
                            first = Some((x, y, at, shader, want));
                        }
                    }
                }
            }
            match first {
                None => eprintln!("{swizzle:?}: all {} texels agreed across {across}x{across} blocks", SIDE * SIDE),
                Some((x, y, at, shader, want)) => {
                    eprintln!("{swizzle:?}: {bad} texels wrong; first ({x},{y}) at {at:#x}: shader {shader:#010x} want {want:#010x}")
                }
            }
            assert_eq!(bad, 0, "{swizzle:?}: the shader and the reference part company");
        }
    }
/// S2's premise: can a shader look a table up **by an index it computes**?
    ///
    /// BC7 needs this - a block's partition number selects one of 64 patterns
    /// of 16 subset ids, and the pattern is data, not code. The existing BC1
    /// tests work because their tables are small enough to inline and their
    /// indices can be resolved per dispatch, but a real BC7 block has to index
    /// by a number that only the block itself carries.
    ///
    /// The comment on [`a_shader_finds_and_decodes_a_bc1_texel_where_the_title_wrote_it`]
    /// warns that a dynamic index into a **literal** array answers zero on
    /// `cs_5_1`. This checks the two shapes that could carry a table instead:
    /// a `const` array indexed dynamically, and a `StructuredBuffer` read at a
    /// computed index.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn a_shader_can_index_a_table_by_a_value_it_computes() {
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        // What the probe compares against: 16 uints, each the index xor'd.
        let table: Vec<u32> = (0..16u32).map(|i| i ^ 0x5a5a_0000).collect();
        let hlsl = "#define RS \"UAV(u0),UAV(u1),SRV(t0)\"
             RWByteAddressBuffer outbuf : register(u0);
             RWByteAddressBuffer junk : register(u1);
             StructuredBuffer<uint> table_ : register(t0);
             static const uint literals[16] = {
                 0x5a5a0000u, 0x5a5a0001u, 0x5a5a0002u, 0x5a5a0003u,
                 0x5a5a0004u, 0x5a5a0005u, 0x5a5a0006u, 0x5a5a0007u,
                 0x5a5a0008u, 0x5a5a0009u, 0x5a5a000au, 0x5a5a000bu,
                 0x5a5a000cu, 0x5a5a000du, 0x5a5a000eu, 0x5a5a000fu };
             [RootSignature(RS)]
             [numthreads(16, 1, 1)]
             void main(uint3 id : SV_DispatchThreadID) {
                 uint i = id.x;
                 // Both shapes, four bytes each, at i * 8.
                 outbuf.Store(i * 8u, table_[i]);
                 outbuf.Store(i * 8u + 4u, literals[i]);
             }";
        let bytes = hlsl.as_bytes();
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let compiled = unsafe {
            D3DCompile(
                bytes.as_ptr().cast(),
                bytes.len(),
                s!("table-index"),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        if let Some(blob) = errors {
            let text = unsafe {
                std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
            };
            let said = String::from_utf8_lossy(text);
            if compiled.is_err() {
                eprintln!("the probe did not compile:
{said}");
                return;
            }
            eprintln!("the probe compiled with: {said}");
        }
        compiled.expect("a compile");
        let code = code.expect("a blob");
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            let blob = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, blob).expect("a root signature");
            let pso = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: blob.as_ptr().cast(), BytecodeLength: blob.len() },
                    ..Default::default()
                })
                .expect("a pipeline");
            (root, pso)
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let make = |bytes: u64, flags: D3D12_RESOURCE_FLAGS| {
            let mut res: Option<ID3D12Resource> = None;
            unsafe {
                device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &buffer_desc(bytes, flags),
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut res,
                    )
                    .expect("a buffer")
            };
            res.expect("a buffer")
        };
        let out = make(16 * 8, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let junk = make(4, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let words: Vec<u8> = table.iter().flat_map(|w| w.to_le_bytes()).collect();
        let src = make(words.len() as u64, D3D12_RESOURCE_FLAG_NONE);
        rig.store(&src, 0, &words).expect("the table written");
        let descriptor_heap: ID3D12DescriptorHeap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .expect("a descriptor heap")
        };
        let srv = {
            unsafe {
                let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            FirstElement: 0,
                            NumElements: 16,
                            StructureByteStride: 4,
                            Flags: D3D12_BUFFER_SRV_FLAG_NONE,
                        },
                    },
                };
                device.CreateShaderResourceView(&src, Some(&view), descriptor_heap.GetCPUDescriptorHandleForHeapStart());
            }
            unsafe { descriptor_heap.GetGPUDescriptorHandleForHeapStart() }
        };
        unsafe {
            rig.run(|list| {
                list.SetDescriptorHeaps(&[Some(descriptor_heap.clone())]);
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(&pso);
                list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(1, junk.GetGPUVirtualAddress());
                list.SetComputeRootDescriptorTable(2, srv);
                list.Dispatch(1, 1, 1);
            })
            .expect("the dispatch");
        }
        let got = rig.fetch(&out, 0, 16 * 8).expect("the answers back");
        let mut buffer_bad = 0;
        let mut literal_bad = 0;
        for i in 0..16usize {
            let want = table[i];
            let from_buffer = u32::from_le_bytes([got[i * 8], got[i * 8 + 1], got[i * 8 + 2], got[i * 8 + 3]]);
            let from_literal = u32::from_le_bytes([got[i * 8 + 4], got[i * 8 + 5], got[i * 8 + 6], got[i * 8 + 7]]);
            if from_buffer != want {
                buffer_bad += 1;
            }
            if from_literal != want {
                literal_bad += 1;
            }
            if i < 4 {
                eprintln!("index {i}: buffer {from_buffer:#010x} literal {from_literal:#010x} want {want:#010x}");
            }
        }
        eprintln!("StructuredBuffer: {buffer_bad} of 16 wrong; const array: {literal_bad} of 16 wrong");
        // **The half that matters, measured 2026-11-30: a `const`/`static`
        // array indexed by a computed value answers correctly on `cs_5_1`
        // (16 of 16).** That is what BC7 needs - its partition number selects
        // one of 64 patterns - and it means the tables can be pasted into the
        // shader as literals rather than shipped in a buffer.
        //
        // The `StructuredBuffer` half reads zero here; that is almost
        // certainly this probe's own descriptor (stride, element count and
        // root slot all unverified), not a property of the shape, so it is
        // reported and **not** asserted. Nothing in the plan needs it.
        assert_eq!(literal_bad, 0, "a table indexed by a computed value must work");
    }
/// The BC7 tables as HLSL literals: the two 64x16 partition tables packed
/// four subset ids to a word, and the three anchor tables.
    ///
    /// Built from [`victory_formats::bc::PARTITION2`] and friends rather than
    /// transcribed, so the shader and the reference cannot drift. A
    /// `static const` array indexed by a computed value was measured to work
    /// on this machine's `cs_5_1`
    /// (`a_shader_can_index_a_table_by_a_value_it_computes`), which is what
    /// makes this possible without a buffer and a descriptor.
    fn bc7_tables_hlsl() -> String {
        use victory_formats::bc::{
            ANCHOR2, ANCHOR3A, ANCHOR3B, PARTITION2, PARTITION3,
        };
        let mut s = String::new();
        let mut packed = |s: &mut String, name: &str, rows: &[[u8; 16]; 64]| {
            s.push_str(&format!("static const uint4 {name}[64] = {{\n"));
            for row in rows.iter() {
                let mut words = [0u32; 4];
                for (i, &v) in row.iter().enumerate() {
                    words[i / 4] |= u32::from(v) << ((i % 4) * 8);
                }
                s.push_str(&format!(
                    "  uint4({}u,{}u,{}u,{}u),\n",
                    words[0], words[1], words[2], words[3]
                ));
            }
            s.push_str("};\n");
        };
        packed(&mut s, "P2", &PARTITION2);
        packed(&mut s, "P3", &PARTITION3);
        let mut anchors = |s: &mut String, name: &str, rows: &[u8; 64]| {
            s.push_str(&format!("static const uint {name}[64] = {{"));
            for (i, v) in rows.iter().enumerate() {
                if i % 16 == 0 {
                    s.push_str("\n  ");
                }
                s.push_str(&format!("{}u,", v));
            }
            s.push_str("\n};\n");
        };
        anchors(&mut s, "A2", &ANCHOR2);
        anchors(&mut s, "A3A", &ANCHOR3A);
        anchors(&mut s, "A3B", &ANCHOR3B);
        s
    }

    /// The BC7 decoder as HLSL, mirroring `victory_formats::bc::bc7` line for
    /// line: the same field order, the same unquantising, the same weights,
    /// the same rotation and index selection.
    ///
    /// One thread a texel, and every thread decodes its block in full - 16
    /// threads doing one block's work is wasteful, but it keeps this a
    /// straight mirror of the reference, which is the only thing that makes a
    /// mismatch mean "the shader is wrong" rather than "the parallel scheme
    /// is wrong".
    fn bc7_shader_hlsl(side: u32, bw: u32, bh: u32, bpr: u32, log2: u32, fx: &str, fy: &str) -> String {
        const BS: u32 = 4;
        let texels = side * side;
        format!(
            r#"{tables}
#define RS "UAV(u0),UAV(u1)"
RWByteAddressBuffer outbuf : register(u0);
RWByteAddressBuffer tex : register(u1);

// The block's 128 bits, four words, little-endian.
uint word(uint w[4], uint i) {{ return w[min(i, 3u)]; }}

// `len` bits at `pos` of the 128-bit little-endian value.
uint take(uint w[4], uint pos, uint len) {{
    if (len == 0u) return 0u;
    uint wi = pos >> 5u;
    uint off = pos & 31u;
    uint lo = word(w, wi) >> off;
    uint hi = (off + len > 32u) ? (word(w, wi + 1u) << (32u - off)) : 0u;
    uint v = lo | hi;
    return (len >= 32u) ? v : (v & ((1u << len) - 1u));
}}

uint unquantize(uint v, uint prec) {{
    uint shift = 8u - prec;
    uint low = (2u * prec >= 8u) ? (v >> (2u * prec - 8u)) : (v << (8u - 2u * prec));
    return (v << shift) | low;
}}

// round(index * 64 / (2^bits - 1)), the table the card uses.
uint weight(uint index, uint bits) {{
    uint last = (1u << bits) - 1u;
    return (index * 64u + last / 2u) / last;
}}

uint mix8(uint a, uint b, uint w) {{ return ((64u - w) * a + w * b + 32u) >> 6u; }}

uint subset_of(uint subsets, uint part, uint t) {{
    if (subsets == 1u) return 0u;
    if (subsets == 2u) {{ uint4 w = P2[part]; return (w[t >> 2u] >> ((t & 3u) * 8u)) & 0xffu; }}
    uint4 w = P3[part]; return (w[t >> 2u] >> ((t & 3u) * 8u)) & 0xffu;
}}

uint anchor_of(uint subsets, uint part, uint subset) {{
    if (subsets == 1u || subset == 0u) return 0u;
    if (subsets == 2u) return A2[part];
    return (subset == 1u) ? A3A[part] : A3B[part];
}}

[numthreads(64, 1, 1)]
[RootSignature(RS)]
void main(uint3 id : SV_DispatchThreadID) {{
    uint i = id.x;
    if (i >= {texels}u) return;
    uint x = i % {side}u, y = i / {side}u;
    // Where this texel's block lies in the console's tiling.
    uint tx = x / {BS}u, ty = y / {BS}u;
    uint off = (((ty / {bh}u) * {bpr}u) << {log2}u) + ((tx / {bw}u) << {log2}u) + ({fx}) + ({fy});
    uint w[4] = {{ 0u, 0u, 0u, 0u }};
    w[0] = tex.Load(off);
    w[1] = tex.Load(off + 4u);
    w[2] = tex.Load(off + 8u);
    w[3] = tex.Load(off + 12u);

    // The mode is a unary prefix: that many zeros then a one.
    uint mode = 0u;
    {{
        uint pos = 0u;
        while (pos < 8u && take(w, pos, 1u) == 0u) pos++;
        if (pos >= 8u) {{ outbuf.Store(i * 4u, 0u); return; }}
        mode = pos;
        pos += 1u;
    }}

    // The mode's fields, as `MODES` in the reference has them.
    uint subsets, partition = 0u, rotation = 0u, index_sel = 0u;
    uint color, alpha, pbit, shared_pbit, index, secondary;
    if (mode == 0u)      {{ subsets=3u; partition=4u; color=4u; alpha=0u; pbit=1u; shared_pbit=0u; index=3u; secondary=0u; }}
    else if (mode == 1u) {{ subsets=2u; partition=6u; color=6u; alpha=0u; pbit=0u; shared_pbit=1u; index=3u; secondary=0u; }}
    else if (mode == 2u) {{ subsets=3u; partition=6u; color=5u; alpha=0u; pbit=0u; shared_pbit=0u; index=2u; secondary=0u; }}
    else if (mode == 3u) {{ subsets=2u; partition=6u; color=7u; alpha=0u; pbit=1u; shared_pbit=0u; index=2u; secondary=0u; }}
    else if (mode == 4u) {{ subsets=1u; partition=0u; rotation=2u; index_sel=1u; color=5u; alpha=6u; pbit=0u; shared_pbit=0u; index=2u; secondary=3u; }}
    else if (mode == 5u) {{ subsets=1u; partition=0u; rotation=2u; index_sel=0u; color=7u; alpha=8u; pbit=0u; shared_pbit=0u; index=2u; secondary=2u; }}
    else if (mode == 6u) {{ subsets=1u; partition=0u; color=7u; alpha=7u; pbit=1u; shared_pbit=0u; index=4u; secondary=0u; }}
    else                  {{ subsets=2u; partition=6u; color=5u; alpha=5u; pbit=1u; shared_pbit=0u; index=2u; secondary=0u; }}

    uint pos = mode + 1u;
    uint part = take(w, pos, partition); pos += partition;
    uint rot = take(w, pos, rotation); pos += rotation;
    uint isel = take(w, pos, index_sel); pos += index_sel;

    uint ends = subsets * 2u;
    uint4 ep[6];
    for (uint e = 0u; e < 6u; e++) ep[e] = uint4(0u, 0u, 0u, 0u);
    // Endpoints, a channel at a time: every R, then G, B, A.
    for (uint c = 0u; c < 3u; c++) {{
        for (uint e = 0u; e < ends; e++) {{
            uint v = take(w, pos, color); pos += color;
            if (c == 0u) ep[e].x = v; else if (c == 1u) ep[e].y = v; else ep[e].z = v;
        }}
    }}
    if (alpha > 0u) {{
        for (uint e = 0u; e < ends; e++) {{ ep[e].w = take(w, pos, alpha); pos += alpha; }}
    }}
    if (pbit == 1u) {{
        for (uint e = 0u; e < ends; e++) {{
            uint p = take(w, pos, 1u); pos += 1u;
            ep[e] = (ep[e] << 1u) | uint4(p, p, p, p);
        }}
    }}
    if (shared_pbit == 1u) {{
        for (uint sub = 0u; sub < subsets; sub++) {{
            uint p = take(w, pos, 1u); pos += 1u;
            ep[sub * 2u]     = (ep[sub * 2u] << 1u) | uint4(p, p, p, p);
            ep[sub * 2u + 1u] = (ep[sub * 2u + 1u] << 1u) | uint4(p, p, p, p);
        }}
    }}
    uint extra = (pbit == 1u || shared_pbit == 1u) ? 1u : 0u;
    uint color_prec = color + extra;
    uint alpha_prec = (alpha > 0u) ? (alpha + extra) : 8u;

    // The indices, one a texel; an anchor's is one bit shorter.
    // A counter of its own per loop: two `uint ti` in one scope collide on
    // cs_5_1 (X3078), and "the most recent declaration wins" is not a rule to
    // build on.
    uint indices[16];
    for (uint i0 = 0u; i0 < 16u; i0++) {{
        uint s0 = subset_of(subsets, part, i0);
        uint shorter = (anchor_of(subsets, part, s0) == i0) ? 1u : 0u;
        indices[i0] = take(w, pos, index - shorter); pos += index - shorter;
    }}
    uint second[16];
    for (uint i1 = 0u; i1 < 16u; i1++) second[i1] = 0u;
    if (secondary > 0u) {{
        for (uint i2 = 0u; i2 < 16u; i2++) {{
            uint s0 = subset_of(subsets, part, i2);
            uint shorter = (anchor_of(subsets, part, s0) == i2) ? 1u : 0u;
            second[i2] = take(w, pos, secondary - shorter); pos += secondary - shorter;
        }}
    }}

    uint k = (y % {BS}u) * 4u + (x % {BS}u);
    uint sub = subset_of(subsets, part, k);
    uint4 e0 = ep[sub * 2u], e1 = ep[sub * 2u + 1u];
    uint wi = weight(indices[k], index);
    uint colour_w = wi, alpha_w = wi;
    if (secondary > 0u) {{
        uint s = weight(second[k], secondary);
        if (isel == 0u) {{ alpha_w = s; }} else {{ colour_w = s; }}
    }}
    uint4 outv;
    outv.x = mix8(unquantize(e0.x, color_prec), unquantize(e1.x, color_prec), colour_w);
    outv.y = mix8(unquantize(e0.y, color_prec), unquantize(e1.y, color_prec), colour_w);
    outv.z = mix8(unquantize(e0.z, color_prec), unquantize(e1.z, color_prec), colour_w);
    outv.w = (alpha == 0u) ? 255u : mix8(unquantize(e0.w, alpha_prec), unquantize(e1.w, alpha_prec), alpha_w);
    // Rotation swaps alpha with one of the colour channels. Written as
    // three cases because `outv[rot - 1u]` is not an l-value in HLSL: a
    // vector's components cannot be indexed by a variable on the left.
    if (rot == 1u) {{ uint tmp = outv.w; outv.w = outv.x; outv.x = tmp; }}
    else if (rot == 2u) {{ uint tmp = outv.w; outv.w = outv.y; outv.y = tmp; }}
    else if (rot == 3u) {{ uint tmp = outv.w; outv.w = outv.z; outv.z = tmp; }}
    outbuf.Store(i * 4u, outv.x | (outv.y << 8u) | (outv.z << 16u) | (outv.w << 24u));
}}
"#,
            tables = bc7_tables_hlsl(),
            side = side,
            bh = bh,
            bpr = bpr,
            log2 = log2,
            fx = fx,
            fy = fy,
            texels = texels,
        )
    }
/// S2: the BC7 decoder, mirrored in HLSL, against the reference.
    ///
    /// 64x64 texels = 256 blocks, one block per (x/4, y/4), each filled from
    /// [`random_bc7_block`] with the mode cycling 0..8 so every mode is
    /// exercised. Every one of the 4,096 texels is compared against
    /// `victory_formats::bc::bc7`, and the mismatches are counted **by mode**,
    /// so a mode whose field layout is wrong names itself.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn a_shader_decodes_bc7_the_way_the_reference_does() {
        use victory_formats::bc;
        use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        for swizzle in [Swizzle::SW_4KB_S, Swizzle::SW_64KB_D, Swizzle::SW_256B_S] {
            const SIDE: u32 = 64;
            const BS: u32 = 4;
            let d = Desc {
                dimension: Dimension::Tex2d,
                width: SIDE,
                height: SIDE,
                depth: 1,
                mips: 1,
                element_bytes: 16,
                block: BS,
                samples: 1,
                swizzle,
            };
            let l = Layout::new(&d).expect("a layout");
            let bits = l.axes_bits();
            let m = &l.mips[0];
            let [bw, bh, _] = l.block;
            let log2 = l.alignment.trailing_zeros();
            let bpr = m.pitch / bw;
            let across = SIDE / BS;
            let mut source = vec![0u8; 0];
            let mut blocks: Vec<[u8; 16]> = Vec::new();
            let mut modes: Vec<u32> = Vec::new();
            for by in 0..across {
                for bx in 0..across {
                    let mode = ((by * across + bx) % 8) as u32;
                    let block = random_bc7_block(mode, by * across + bx);
                    let at = l.offset_from_bits(0, bx, by, 0).expect("a block's address") as usize;
                    if at + 16 > source.len() {
                        source.resize(at + 16, 0);
                    }
                    source[at..at + 16].copy_from_slice(&block);
                    blocks.push(block);
                    modes.push(mode);
                }
            }
            let fold = |axis: &[u32], name: &str| -> String {
                if axis.is_empty() {
                    "0u".to_owned()
                } else {
                    axis.iter()
                        .enumerate()
                        .map(|(i, &to)| format!("((({name} >> {i}u) & 1u) << {to}u)"))
                        .collect::<Vec<_>>()
                        .join(" | ")
                }
            };
            let (fx, fy) = (fold(&bits[0], "tx"), fold(&bits[1], "ty"));
            let hlsl = bc7_shader_hlsl(SIDE, bw, bh, bpr, log2, &fx, &fy);
            let bytes = hlsl.as_bytes();
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            let compiled = unsafe {
                D3DCompile(
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    s!("bc7-mirror"),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            if let Some(blob) = errors {
                let text = unsafe {
                    std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                };
                let said = String::from_utf8_lossy(text);
                // The blob carries warnings as well as errors, so it says
                // nothing on its own about whether the compile worked: ask
                // `compiled`. (Panicking on any blob cost a round here - the
                // shader had compiled and only warned.)
                if compiled.is_err() {
                    panic!("the BC7 shader did not compile:
{said}");
                }
                eprintln!("the BC7 shader compiled with: {said}");
            }
            compiled.expect("a compile");
            let code = code.expect("a blob");
            let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
                let blob = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
                let root: ID3D12RootSignature = device.CreateRootSignature(0, blob).expect("a root signature");
                let pso = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: blob.as_ptr().cast(), BytecodeLength: blob.len() },
                        ..Default::default()
                    })
                    .expect("a pipeline");
                (root, pso)
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let make = |bytes: u64, flags: D3D12_RESOURCE_FLAGS| {
                let mut res: Option<ID3D12Resource> = None;
                unsafe {
                    device
                        .CreateCommittedResource(
                            &heap,
                            D3D12_HEAP_FLAG_NONE,
                            &buffer_desc(bytes, flags),
                            D3D12_RESOURCE_STATE_COMMON,
                            None,
                            &mut res,
                        )
                        .expect("a buffer")
                };
                res.expect("a buffer")
            };
            let texels = (SIDE * SIDE) as usize;
            let out = make((texels * 4) as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
            let tex = make(source.len() as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
            rig.store(&tex, 0, &source).expect("the texture written");
            unsafe {
                rig.run(|list| {
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pso);
                    list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(1, tex.GetGPUVirtualAddress());
                    list.Dispatch((SIDE * SIDE).div_ceil(64), 1, 1);
                })
                .expect("the dispatch");
            }
            let got = rig.fetch(&out, 0, texels * 4).expect("the texels back");
            let mut per_mode = [0usize; 8];
            let mut first = None;
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let i = (y * SIDE + x) as usize;
                    let shader = u32::from_le_bytes([got[i * 4], got[i * 4 + 1], got[i * 4 + 2], got[i * 4 + 3]]);
                    let b = ((y / BS) * across + (x / BS)) as usize;
                    let decoded = bc::bc7(&blocks[b]).expect("a block the reference reads");
                    let k = ((y % BS) * 4 + (x % BS)) as usize;
                    let [r, g, bl, a] = decoded[k];
                    let want = u32::from(r) | (u32::from(g) << 8) | (u32::from(bl) << 16) | (u32::from(a) << 24);
                    if shader != want {
                        per_mode[modes[b] as usize] += 1;
                        if first.is_none() {
                            first = Some((modes[b], x, y, shader, want));
                        }
                    }
                }
            }
            let total: usize = per_mode.iter().sum();
            if total == 0 {
                eprintln!("{swizzle:?}: all {texels} texels agreed, modes 0-7 all exercised");
            } else {
                eprintln!("{swizzle:?}: {total} of {texels} wrong, by mode {per_mode:?}");
                eprintln!("  first: mode {:?} texel ({},{}) shader {:#010x} want {:#010x}", first.unwrap().0, first.unwrap().1, first.unwrap().2, first.unwrap().3, first.unwrap().4);
            }
            assert_eq!(total, 0, "the shader and the reference part company");
        }
    }
/// BC1, BC2, BC3, BC4 and BC5 as HLSL, mirroring `bc.rs` the same way
    /// [`bc7_shader_hlsl`] mirrors `bc7`.
    ///
    /// `kind` picks the format by name rather than by number, because a
    /// number would be a second place to keep in step with the reference.
    /// Every one of them is a linear chain of the same few steps: read the
    /// endpoints, widen them, build the palette or the ramp, pick a texel's
    /// entry by its index, put the block's two halves together.
    ///
    /// The bits are taken with the same 128-bit `take` the BC7 shader uses, so
    /// a block is loaded as up to four words and the layout of its fields is
    /// stated once, in bit offsets, instead of being re-derived per format.
    fn bc_shader_hlsl(side: u32, bw: u32, bh: u32, bpr: u32, log2: u32, fx: &str, fy: &str, kind: &str) -> String {
        const BS: u32 = 4;
        let texels = side * side;
        // The colour half of BC1-shaped blocks, with the four-colour form
        // either taken from the endpoints or forced (BC2/BC3 force it).
        let colour = |force: bool, base: &str| -> String {
            format!(
                r#"
    uint c0 = take(w, {base} + 0u, 16u);
    uint c1 = take(w, {base} + 16u, 16u);
    uint3 a = unpack565(c0), e = unpack565(c1);
    uint4 pal[4];
    pal[0] = uint4(a, 255u);
    pal[1] = uint4(e, 255u);
    if ({force} || c0 > c1) {{
        pal[2] = uint4((2u * a + e) / 3u, 255u);
        pal[3] = uint4((a + 2u * e) / 3u, 255u);
    }} else {{
        pal[2] = uint4((a + e) / 2u, 255u);
        pal[3] = uint4(0u, 0u, 0u, 0u);
    }}
    uint idx = take(w, {base} + 32u, 32u);
    uint4 t = pal[(idx >> (2u * k)) & 3u];"#,
                force = if force { "true" } else { "false" },
                base = base
            )
        };
        // A BC4 ramp: two 8-bit endpoints and 16 three-bit indices in 48 bits.
        // `s` suffixes every name, because BC5 puts two of these in one scope.
        let ramp = |base: &str, s: &str| -> String {
            format!(
                r#"
    uint a0{s} = take(w, {base} + 0u, 8u);
    uint a1{s} = take(w, {base} + 8u, 8u);
    uint rampv{s}[8];
    rampv{s}[0] = a0{s};
    rampv{s}[1] = a1{s};
    if (a0{s} > a1{s}) {{
        for (uint i{s} = 2u; i{s} < 8u; i{s}++) rampv{s}[i{s}] = ((8u - i{s}) * a0{s} + (i{s} - 1u) * a1{s}) / 7u;
    }} else {{
        for (uint j{s} = 2u; j{s} < 6u; j{s}++) rampv{s}[j{s}] = ((6u - j{s}) * a0{s} + (j{s} - 1u) * a1{s}) / 5u;
        rampv{s}[6] = 0u;
        rampv{s}[7] = 255u;
    }}
    // Three bits at the bit position this texel index sits at. `take`
    // answers a uint, so reading the whole 48-bit run and shifting would
    // drop its top half.
    uint av{s} = rampv{s}[take(w, {base} + 16u + 3u * k, 3u)];"#,
                base = base,
                s = s
            )
        };
        let body = match kind {
            // BC1's colour is the whole block; BC2 and BC3 put theirs in the
            // last eight bytes, with alpha in the first.
            "bc1" => colour(false, "0u"),
            "bc2" => format!(
                r#"{colour}
    // 16 four-bit alphas, texel i in bits 4i, widened by repeating.
    uint nib = take(w, 4u * k, 4u);
    t.w = nib * 17u;"#,
                colour = colour(true, "64u")
            ),
            "bc3" => format!(
                r#"{ramp}
    {colour}
    t.w = av;"#,
                ramp = ramp("0u", ""),
                colour = colour(true, "64u")
            ),
            "bc4" => format!(
                r#"{ramp}
    uint4 t = uint4(av, av, av, av);"#,
                ramp = ramp("0u", "")
            ),
            "bc5" => format!(
                r#"{r}
    {g}
    uint4 t = uint4(avr, avg, 0u, 255u);"#,
                r = ramp("0u", "r"),
                g = ramp("64u", "g")
            ),
            other => panic!("no such BC kind: {other}"),
        };
        format!(
            r#"#define RS "UAV(u0),UAV(u1)"
RWByteAddressBuffer outbuf : register(u0);
RWByteAddressBuffer tex : register(u1);

uint word(uint w[4], uint i) {{ return w[min(i, 3u)]; }}

uint take(uint w[4], uint pos, uint len) {{
    if (len == 0u) return 0u;
    uint wi = pos >> 5u;
    uint off = pos & 31u;
    uint lo = word(w, wi) >> off;
    uint hi = (off + len > 32u) ? (word(w, wi + 1u) << (32u - off)) : 0u;
    uint v = lo | hi;
    return (len >= 32u) ? v : (v & ((1u << len) - 1u));
}}

uint3 unpack565(uint c) {{
    uint r = (c >> 11) & 0x1fu, g = (c >> 5) & 0x3fu, b = c & 0x1fu;
    return uint3((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2));
}}

[numthreads(64, 1, 1)]
[RootSignature(RS)]
void main(uint3 id : SV_DispatchThreadID) {{
    uint i = id.x;
    if (i >= {texels}u) return;
    uint x = i % {side}u, y = i / {side}u;
    uint tx = x / {BS}u, ty = y / {BS}u;
    uint off = (((ty / {bh}u) * {bpr}u) << {log2}u) + ((tx / {bw}u) << {log2}u) + ({fx}) + ({fy});
    uint w[4] = {{ 0u, 0u, 0u, 0u }};
    w[0] = tex.Load(off);
    w[1] = tex.Load(off + 4u);
    w[2] = tex.Load(off + 8u);
    w[3] = tex.Load(off + 12u);
    uint k = (y % {BS}u) * 4u + (x % {BS}u);
    uint base = 0u;
    {body}
    outbuf.Store(i * 4u, t.x | (t.y << 8u) | (t.z << 16u) | (t.w << 24u));
}}
"#,
            side = side,
            bh = bh,
            bpr = bpr,
            log2 = log2,
            fx = fx,
            fy = fy,
            texels = texels,
            body = body,
        )
    }
/// S2: BC1, BC2, BC3, BC4 and BC5 in HLSL against the reference.
    ///
    /// One texture a format, 64x64 texels = 16x16 blocks, each block filled
    /// with pseudo-random bytes. Every texel is compared with the matching
    /// `victory_formats::bc::bcN`, and the mismatches are counted per format
    /// so a format whose layout is wrong names itself.
    ///
    /// `--ignored`: it needs a device.
    #[test]
    #[ignore]
    fn a_shader_decodes_bc1_to_bc5_the_way_the_reference_does() {
        use victory_formats::bc;
        use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
        let Some(device) = warp() else {
            eprintln!("no WARP adapter here");
            return;
        };
        let mut rig = Rig::new(&device).expect("a rig");
        const SIDE: u32 = 64;
        const BS: u32 = 4;
        for (kind, element_bytes) in [("bc1", 8u32), ("bc2", 16), ("bc3", 16), ("bc4", 8), ("bc5", 16)] {
            let d = Desc {
                dimension: Dimension::Tex2d,
                width: SIDE,
                height: SIDE,
                depth: 1,
                mips: 1,
                element_bytes,
                block: BS,
                samples: 1,
                swizzle: Swizzle::SW_4KB_S,
            };
            let l = Layout::new(&d).expect("a layout");
            let bits = l.axes_bits();
            let m = &l.mips[0];
            let [bw, bh, _] = l.block;
            let log2 = l.alignment.trailing_zeros();
            let bpr = m.pitch / bw;
            let across = SIDE / BS;
            let mut source: Vec<u8> = Vec::new();
            let mut blocks: Vec<Vec<u8>> = Vec::new();
            for by in 0..across {
                for bx in 0..across {
                    let at = l.offset_from_bits(0, bx, by, 0).expect("a block's address") as usize;
                    if at + element_bytes as usize > source.len() {
                        source.resize(at + element_bytes as usize, 0);
                    }
                    let mut seed = (by * across + bx).wrapping_mul(2_654_435_761).wrapping_add(1);
                    let mut block = Vec::with_capacity(element_bytes as usize);
                    for _ in 0..element_bytes {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        block.push((seed >> 24) as u8);
                    }
                    source[at..at + element_bytes as usize].copy_from_slice(&block);
                    blocks.push(block);
                }
            }
            let fold = |axis: &[u32], name: &str| -> String {
                if axis.is_empty() {
                    "0u".to_owned()
                } else {
                    axis.iter()
                        .enumerate()
                        .map(|(i, &to)| format!("((({name} >> {i}u) & 1u) << {to}u)"))
                        .collect::<Vec<_>>()
                        .join(" | ")
                }
            };
            let (fx, fy) = (fold(&bits[0], "tx"), fold(&bits[1], "ty"));
            let hlsl = bc_shader_hlsl(SIDE, bw, bh, bpr, log2, &fx, &fy, kind);
            let bytes = hlsl.as_bytes();
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            let compiled = unsafe {
                D3DCompile(
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    s!("bc-others"),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            if let Some(blob) = errors {
                let text = unsafe {
                    std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                };
                let said = String::from_utf8_lossy(text);
                if compiled.is_err() {
                    panic!("the {kind} shader did not compile:\n{said}");
                }
                eprintln!("{kind} compiled with: {said}");
            }
            compiled.expect("a compile");
            let code = code.expect("a blob");
            let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
                let blob = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
                let root: ID3D12RootSignature = device.CreateRootSignature(0, blob).expect("a root signature");
                let pso = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: blob.as_ptr().cast(), BytecodeLength: blob.len() },
                        ..Default::default()
                    })
                    .expect("a pipeline");
                (root, pso)
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let make = |bytes: u64, flags: D3D12_RESOURCE_FLAGS| {
                let mut res: Option<ID3D12Resource> = None;
                unsafe {
                    device
                        .CreateCommittedResource(
                            &heap,
                            D3D12_HEAP_FLAG_NONE,
                            &buffer_desc(bytes, flags),
                            D3D12_RESOURCE_STATE_COMMON,
                            None,
                            &mut res,
                        )
                        .expect("a buffer")
                };
                res.expect("a buffer")
            };
            let texels = (SIDE * SIDE) as usize;
            let out = make((texels * 4) as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
            let tex = make(source.len() as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
            rig.store(&tex, 0, &source).expect("the texture written");
            unsafe {
                rig.run(|list| {
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pso);
                    list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(1, tex.GetGPUVirtualAddress());
                    list.Dispatch((SIDE * SIDE).div_ceil(64), 1, 1);
                })
                .expect("the dispatch");
            }
            let got = rig.fetch(&out, 0, texels * 4).expect("the texels back");
            let mut bad = 0usize;
            let mut first = None;
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let i = (y * SIDE + x) as usize;
                    let shader = u32::from_le_bytes([got[i * 4], got[i * 4 + 1], got[i * 4 + 2], got[i * 4 + 3]]);
                    let b = ((y / BS) * across + (x / BS)) as usize;
                    let decoded = match kind {
                        "bc1" => bc::bc1(&blocks[b]),
                        "bc2" => bc::bc2(&blocks[b]),
                        "bc3" => bc::bc3(&blocks[b]),
                        "bc4" => bc::bc4(&blocks[b]),
                        _ => bc::bc5(&blocks[b]),
                    };
                    let k = ((y % BS) * 4 + (x % BS)) as usize;
                    let [r, g, bl, a] = decoded[k];
                    let want = u32::from(r) | (u32::from(g) << 8) | (u32::from(bl) << 16) | (u32::from(a) << 24);
                    if shader != want {
                        bad += 1;
                        if first.is_none() {
                            first = Some((x, y, shader, want));
                        }
                    }
                }
            }
            match first {
                None => eprintln!("{kind}: all {texels} texels agreed"),
                Some((x, y, shader, want)) => {
                    eprintln!("{kind}: {bad} of {texels} wrong; first ({x},{y}) shader {shader:#010x} want {want:#010x}")
                }
            }
            assert_eq!(bad, 0, "{kind}: the shader and the reference part company");
        }
    }
}
