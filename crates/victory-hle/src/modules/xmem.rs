//! `xmem.dll`: console memory, served from host memory. The GPU side works
//! from CPU addresses (unified memory), so memory types and bandwidth
//! classes change nothing here; what constrains addresses (alignment,
//! 2 MiB pages, address-bit limits) is honoured.
#![allow(non_snake_case)]
// Title code calls these through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::alloc::{Layout, alloc, dealloc};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_COMMITMENT_LIMIT, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MEM_ADDRESS_REQUIREMENTS, MEM_COMMIT, MEM_DECOMMIT, MEM_EXTENDED_PARAMETER,
    MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE,
    MEM_RESERVE_PLACEHOLDER, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile3,
    MemExtendedParameterAddressRequirements, PAGE_NOACCESS, PAGE_READWRITE, SEC_COMMIT,
    SEC_RESERVE, UnmapViewOfFile2, VirtualAlloc, VirtualAlloc2, VirtualFree, VirtualQueryEx,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetPerformanceInfo, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
    PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::core::BOOL;

use crate::{HleModule, hle_export};

const MIB: usize = 1 << 20;

/// Whether we run under Wine (its ntdll exports `wine_get_version`).
pub(crate) fn on_wine() -> bool {
    static WINE: LazyLock<bool> = LazyLock::new(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: plain lookups in ntdll, always loaded.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
        }
    });
    *WINE
}

/// Standard memory the title has handed to the system.
static TRANSFERRED: AtomicUsize = AtomicUsize::new(0);

/// Bytes this module has committed for the title, in total.
///
/// The memory line never accounted for these: `copystat` knows the GPU layer's
/// own structures (host textures, host copies, staging) and the title's pages
/// were simply "the rest" — measured 10.5 GB of a 21 GB process with no owner
/// named. That is the number to watch when asking whether a title allocation is
/// being kept once or twice, so it is counted here.
///
/// Committed in [`XMemVirtualAlloc`] and in the 2 MiB/64 KiB page paths, released
/// where the title frees.
static TITLE_COMMITTED: AtomicUsize = AtomicUsize::new(0);

/// Bytes the title has committed through this module, for the memory line.
pub fn title_committed() -> usize {
    TITLE_COMMITTED.load(Ordering::Relaxed)
}

// Console additions to the host's flags.
/// 2 MiB pages; the host reads this bit as large pages, which need a
/// privilege.
const PAGES_2M: u32 = 0x2000_0000;
/// With `PAGES_2M`: 64 KiB pages; the host reads it as AWE memory.
const PAGES_64K_BIT: u32 = 0x40_0000;
const PAGES_64K: u32 = PAGES_2M | PAGES_64K_BIT;
/// The host's protection constants and `PAGE_GUARD`. Above them the console
/// adds GPU access bits (0x800-0x40000). Write-combining and uncached are
/// dropped too: our GPU side reads this memory through the CPU.
const HOST_PROTECTION: u32 = 0x1ff;
/// XMem flags of memory both processors reach: all of ours.
const GRAPHICS: u64 = 3;
/// XMem flag bit of 32-bit graphics memory.
const ADDRESS_32BIT: u64 = 4;
/// The host's write watching (not in windows-sys' memory module).
const MEM_WRITE_WATCH: u32 = 0x20_0000;

/// The addresses XMem `flags` allow, first and last: the low 4 GiB for
/// 32-bit memory; else from 4 GiB (kept for 32-bit requests, which the
/// title's big pools would otherwise crowd out) up to 46 down to 40 bits
/// from the field at bit 12, or 40 bits without one: the console keeps
/// title memory there, and its ray-tracing structures must be (
/// the title's BVH builder refuses one above; the title asks for its GPU heap
/// with no field). Decision 0001.
fn address_range(flags: u64) -> (usize, usize) {
    let bits = match (flags & ADDRESS_32BIT, flags >> 12 & 7) {
        (0, 0) => 40,
        (0, field) => 47 - field,
        _ => return (0, u32::MAX as usize),
    };
    (1 << 32, (1 << bits) - 1)
}

pub extern "system" fn XMemVirtualAlloc(
    base: *mut c_void,
    size: usize,
    kind: u32,
    flags: u64,
    protect: u32,
) -> *mut c_void {
    note_paging(6);
    say_paging_doors();
    if kind & (MEM_RELEASE | MEM_DECOMMIT) != 0 {
        // Released memory comes back as bytes, not pages; count it in the
        // same place, in page-sized units so the two add up.
        note_pages_back((size as u64).div_ceil(PAGE as u64), "released or decommitted");
        crate::alloclog::note(crate::alloclog::Kind::Release, size as u64);
    } else {
        // The two kinds differ where it matters: a reservation is address space
        // and costs nothing resident, a commit has memory behind it. Measuring
        // a run with these apart is the whole point of the line.
        let kind_of_ask = if kind & MEM_COMMIT != 0 {
            crate::alloclog::Kind::Commit
        } else {
            crate::alloclog::Kind::Reserve
        };
        crate::alloclog::note(kind_of_ask, size as u64);
    }
    virtual_alloc(
        base,
        size,
        kind,
        flags,
        protect,
        victory_gpu::title_memory_committed,
    )
}

fn virtual_alloc(
    base: *mut c_void,
    size: usize,
    kind: u32,
    flags: u64,
    protect: u32,
    on_commit: impl FnOnce(usize, usize),
) -> *mut c_void {
    let (lowest, highest) = address_range(flags);
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: lowest as *mut c_void,
        HighestEndingAddress: highest as *mut c_void,
        Alignment: if kind & (PAGES_2M | PAGES_64K_BIT) == PAGES_2M {
            2 * MIB
        } else {
            0
        },
    };
    let mut protect = match protect & HOST_PROTECTION {
        0 => PAGE_NOACCESS,
        p => p,
    };
    // A reservation of 64 KiB pages takes physical pages later
    // (`XMemMapPhysicalPages`); on the host only a placeholder can.
    // shortcut: committing part of such a reservation later would fail
    // (the title's 23 calls never do); replace that part of the
    // placeholder then.
    // `VICTORY_NO_PLACEHOLDER=1`: reserve these 64 KiB-page requests as plain
    // reservations instead of placeholders.
    //
    // Why this is worth asking: a placeholder cannot be committed with
    // `VirtualAlloc(MEM_COMMIT)` - it fails with 487 (ERROR_INVALID_ADDRESS) -
    // and that is what stops in-place placement of textures. Measured
    // 2026-12-01: 113 of 135 commit attempts failed with 487, all on
    // placeholders, so placing stopped at 640 MB of a 3,758 MB holding.
    //
    // The placeholder exists so `XMemMapPhysicalPages` can put page views there
    // ("on the host only a placeholder can"). That function measures **0 calls
    // in every run so far** (`alloclog`), so these reservations are being made
    // placeholder-shaped for a use that never comes - and the shape is what
    // blocks the placement.
    //
    // Off by default: it changes what the title is given, and a placeholder it
    // meant to map later would fail to map. One run says whether that happens.
    let placeholder = kind & PAGES_64K == PAGES_64K && kind & MEM_COMMIT == 0 && !no_placeholder();
    if placeholder {
        if kind & MEM_REPLACE_PLACEHOLDER != 0 {
            // Part of a placeholder the title split: it stays one.
            return base;
        }
        protect = PAGE_NOACCESS;
    }
    let mut kind = kind & !(PAGES_2M | PAGES_64K_BIT);
    if placeholder {
        kind |= MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
    }
    // `VICTORY_COMMIT_ALL=1`: commit a reservation now rather than waiting
    // for the title's own commit calls, so no page under a window is ever
    // `MEM_RESERVE` and the whole window can be placed. Placeholders are
    // left alone: their pages are given physical memory by
    // `XMemMapPhysicalPages`, which a committed placeholder would lose.
    if commit_all() && kind & MEM_COMMIT == 0 && kind & MEM_RESERVE_PLACEHOLDER == 0 {
        use std::sync::atomic::Ordering::Relaxed;
        let before = COMMIT_ALL_DONE[0].fetch_add(size as u64, Relaxed);
        COMMIT_ALL_DONE[1].fetch_add(1, Relaxed);
        if before / (1 << 30) != (before + size as u64) / (1 << 30) {
            tracing::info!(
                mb = (before + size as u64) >> 20,
                "VICTORY_COMMIT_ALL: committed on the title's behalf so far"
            );
        }
        kind |= MEM_COMMIT;
    }
    let mut parameter = MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // Address requirements apply to reservations at an address of our choice.
    let constrained = base.is_null();
    if constrained {
        kind |= MEM_RESERVE;
        // The GPU side copies only the pages the title wrote since its last
        // copy (`victory_gpu`, decision 0007); placeholders cannot be
        // watched (their physical-page views are copied whole).
        if kind & MEM_RESERVE_PLACEHOLDER == 0 {
            kind |= MEM_WRITE_WATCH;
        }
    }
    // SAFETY: the title's own arguments, cleaned of console bits; the
    // parameter points at `requirements`, which outlives the call.
    let at = unsafe {
        VirtualAlloc2(
            GetCurrentProcess(),
            base,
            size,
            kind,
            protect,
            if constrained {
                &mut parameter
            } else {
                std::ptr::null_mut()
            },
            constrained.into(),
        )
    };
    if base.is_null() {
        tracing::debug!(
            size,
            kind = format_args!("{kind:#x}"),
            flags = format_args!("{flags:#x}"),
            at = format_args!("{at:p}"),
            "XMemVirtualAlloc"
        );
    }
    // Memory committed for the title: the GPU side's notes that blocks there
    // are uncommitted go (`VICTORY_ABSENT_ONCE`).
    if !at.is_null() && kind & MEM_COMMIT != 0 {
        // Windows rounds a fixed commit's address down to a page. The
        // caller's last byte can be in the next 64 KiB watch block.
        let start = if base.is_null() { at } else { base };
        TITLE_COMMITTED.fetch_add(size, Ordering::Relaxed);
        on_commit(start as usize, size);
    }
    at
}

/// `MEMORY_BASIC_INFORMATION` (the console's first 0x30 bytes are the
/// same), then the XMem flags and tag.
#[repr(C)]
pub struct BasicInformation {
    host: MEMORY_BASIC_INFORMATION,
    flags: u64,
    tag_code: u32,
    tag: [u8; 4],
}

// shortcut: every committed page reports graphics memory and no tag, since
// all of it is GPU-reachable here (the title's BVH builder, the
// only caller, wants graphics memory); remember the flags of
// `XMemVirtualAlloc` regions if a title tells CPU-only memory apart.
pub extern "system" fn XMemVirtualQuery(
    process: HANDLE,
    address: *const c_void,
    out: *mut BasicInformation,
) -> BOOL {
    let size = size_of::<MEMORY_BASIC_INFORMATION>();
    // SAFETY: the title passes room for the whole structure; the host
    // fails on a null one.
    unsafe {
        if VirtualQueryEx(process, address, out.cast(), size) == 0 {
            return 0;
        }
        let info = &mut *out;
        info.flags = if info.host.State == MEM_COMMIT {
            GRAPHICS
        } else {
            0
        };
        info.tag_code = 0;
        info.tag = [0; 4];
    }
    1
}

// `XMemAlloc` attributes: alignment as log2 (5 bits at 24, 4 bytes and up
// from 2), then the memory type, then bit 33: a 32-bit address.
const ALIGNMENT_SHIFT: u64 = 24;
const ALLOC_32BIT: u64 = 1 << 33;
/// Our block header: the block's size and alignment, just below the
/// pointer handed out.
const HEADER: usize = 2 * size_of::<usize>();

fn layout(size: usize, attributes: u64) -> Option<Layout> {
    // An alignment of at least 16 leaves room for the header.
    let align = 1usize << (attributes >> ALIGNMENT_SHIFT & 0x1f).max(4);
    Layout::from_size_align(size.checked_add(align)?, align).ok()
}

type AllocRoutine = extern "system" fn(usize, u64) -> *mut c_void;
type FreeRoutine = extern "system" fn(*mut c_void, u64);

/// The allocation and free routines the title's exe exports as
/// `__XMemAllocationHooks__` (the title does): `XMemAlloc` and
/// `XMemFree` call them, for the title's own calls and its middleware's;
/// the `…Default` exports do not.
fn hooks() -> [usize; 2] {
    static AT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let at = match AT.get() {
        Some(&at) => at,
        // Looked up once the title is mapped, which is before it runs.
        None => match crate::runtime::main_image() {
            Some(base) => *AT.get_or_init(|| {
                use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
                // SAFETY: a mapped image and a NUL-terminated name.
                let at = unsafe {
                    GetProcAddress(base as _, c"__XMemAllocationHooks__".as_ptr().cast())
                }
                .map_or(0, |f| f as usize);
                tracing::info!(found = at != 0, "xmem allocation hooks");
                at
            }),
            None => 0,
        },
    };
    if at == 0 {
        return [0; 2];
    }
    // SAFETY: the export is two routine pointers.
    unsafe { (at as *const [usize; 2]).read() }
}

/// The title's general allocator, for middleware too: its hook if it has
/// one, else [`XMemAllocDefault`].
pub extern "system" fn XMemAlloc(size: usize, attributes: u64) -> *mut c_void {
    match hooks()[0] {
        0 => XMemAllocDefault(size, attributes),
        hook => {
            // SAFETY: the title's own routine of this type.
            let alloc: AllocRoutine = unsafe { std::mem::transmute(hook) };
            alloc(size, attributes)
        }
    }
}

/// See [`XMemAlloc`].
pub extern "system" fn XMemFree(address: *mut c_void, attributes: u64) {
    match hooks()[1] {
        0 => XMemFreeDefault(address, attributes),
        hook => {
            // SAFETY: the title's own routine of this type.
            let free: FreeRoutine = unsafe { std::mem::transmute(hook) };
            free(address, attributes)
        }
    }
}

/// The system allocator behind [`XMemAlloc`].
pub extern "system" fn XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void {
    if attributes & ALLOC_32BIT != 0 {
        return XMemVirtualAlloc(
            std::ptr::null_mut(),
            size,
            MEM_RESERVE | MEM_COMMIT,
            GRAPHICS | ADDRESS_32BIT,
            PAGE_READWRITE,
        );
    }
    let Some(layout) = layout(size, attributes) else {
        return std::ptr::null_mut();
    };
    // shortcut: the host heap's addresses lie above 2^40, unlike the
    // console's; nothing seen builds ray-tracing structures in this memory
    // (the title uses its GPU heap). Sub-allocate from a
    // reservation below 2^40 if one does.
    // SAFETY: the layout has a non-zero size.
    let block = unsafe { alloc(layout) };
    if block.is_null() {
        return block.cast();
    }
    // SAFETY: the block holds the alignment (at least the header) and then
    // `size` bytes.
    unsafe {
        let user = block.add(layout.align());
        user.sub(HEADER)
            .cast::<[usize; 2]>()
            .write([layout.size(), layout.align()]);
        user.cast()
    }
}

/// Frees what [`XMemAllocDefault`] returned, given the same attributes.
pub extern "system" fn XMemFreeDefault(address: *mut c_void, attributes: u64) {
    if address.is_null() {
        return;
    }
    // SAFETY: the address came from `XMemAlloc` with these attributes: a
    // whole reservation, or a header-prefixed block.
    unsafe {
        if attributes & ALLOC_32BIT != 0 {
            VirtualFree(address, 0, MEM_RELEASE);
            return;
        }
        let user = address.cast::<u8>();
        let [size, align] = user.sub(HEADER).cast::<[usize; 2]>().read();
        dealloc(
            user.sub(align),
            Layout::from_size_align_unchecked(size, align),
        );
    }
}

/// A retail console has no tools memory.
pub extern "system" fn XMemIsToolsMemAvailable() -> BOOL {
    0
}

// Physical pages: on the console, 64 KiB frames a title maps into its own
// reservations, at more than one address if it likes. Here each allocation
// is a pagefile-backed section, its pages are 64 KiB slices of it, and a
// mapping is a view of consecutive slices in place of a host placeholder.

const PAGE: usize = 64 << 10;

struct Section(HANDLE);

// SAFETY: a section handle may be used from any thread.
unsafe impl Send for Section {}
// SAFETY: as above.
unsafe impl Sync for Section {}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: our handle; views keep the section alive on their own.
        unsafe { CloseHandle(self.0) };
    }
}

/// Where a page lives, or what a view starts with: a section and a page
/// index in it.
#[derive(Clone)]
struct Slice {
    section: Arc<Section>,
    index: usize,
}

impl Slice {
    /// The key in `Physical::shown` of the page `k` pages after this one.
    fn key(&self, k: usize) -> (usize, usize) {
        (Arc::as_ptr(&self.section) as usize, self.index + k)
    }
}

#[derive(Default)]
struct Physical {
    next_page: usize,
    pages: HashMap<usize, Slice>,
    /// Mapped views by address: their length and what they show.
    views: BTreeMap<usize, (usize, Slice)>,
    /// Where each page shows: by its section and its index there, the
    /// address of that page in every view that shows it now ([`shown_at`];
    /// as upstream's c75fdba keeps it). The title maps pages where the
    shown: HashMap<(usize, usize), Vec<usize>>,
    /// Every page ever mapped, by section and index there: what
    /// [`say_pool`] holds against the pages handed out.
    ///
    /// The pool is made committed whole (`VICTORY_SECTION_CHUNK_MB`), so
    /// every page of it is commit charge the moment the section is made,
    /// whether or not the title ever asks for it. A submitted build keeps
    /// the same pages reserved and makes them real only on use, and its
    /// memory is far lower for it - this says whether that is because the
    /// title never touches most of what it asks for. `VICTORY_POOL_WHY=1`
    /// prints the two figures.
    ever_mapped: std::collections::HashSet<(usize, usize)>,
}

/// `VICTORY_POOL_WHY=1`: [`say_pool`] prints.
/// `VICTORY_NO_PLACEHOLDER=1`: make 64 KiB-page reservations plain ones, so
/// they can be committed later. See the call site for why.
/// Which of the paging entry points the title actually uses, and how often.
///
/// Why: the in-place placement of textures needs the title's 64 KiB-page
/// reservations to be placeholders, because "on the host only a placeholder can"
/// be mapped (`XMemMapPhysicalPages`). Measured 2026-12-01, that function was
/// called **0 times** in a whole run - but only that one entry point was
/// counted. If the title maps pages through another door (the scatter form, or a
/// transfer), the placeholder shape is being used and the road stays open; if
/// none of them is ever called, those reservations never carry a view, and
/// `MapViewOfFile3` has nothing to replace.
///
/// Index: 0 pages allocated, 1 map, 2 map scatter, 3 map scatter pages,
/// 4 free physical pages, 5 transfer memory, 6 virtual alloc.
pub(crate) static PAGING: [std::sync::atomic::AtomicU64; 7] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 7];

/// Says which paging entry points the title uses, once every ten seconds.
///
/// Called from `XMemVirtualAlloc`, which is the one entry point a run calls
/// constantly - `say_pool` cannot do this job because it hangs off
/// `XMemAllocatePhysicalPages`, and that function measures **0 calls**, so its
/// line never appears at all (which is itself how that was discovered).
pub(crate) fn say_paging_doors() {
    use std::sync::atomic::Ordering::Relaxed;
    if !pool_why_on() {
        return;
    }
    // u64::MAX means "never said": the title's own calls all come in the first
    // seconds of a start, so a plain ten-second throttle would swallow the only
    // ones there are (measured 2026-12-01: the line never appeared, and the
    // counters behind it were the thing being asked for).
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
    let now = now_ms();
    let last = LAST.load(Relaxed);
    if last != u64::MAX && now < last.saturating_add(10_000) {
        return;
    }
    if LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let g: Vec<u64> = PAGING.iter().map(|c| c.load(Relaxed)).collect();
    tracing::info!(
        "the title's paging doors: {} XMemAllocatePhysicalPages, {} XMemMapPhysicalPages,          {} XMemMapPhysicalPagesScatter ({} pages), {} XMemFreePhysicalPages, {} XMemTransferMemory,          {} XMemVirtualAlloc",
        g[0], g[1], g[2], g[3], g[4], g[5], g[6]
    );
}

/// One arrival at a paging entry point, by index.
pub(crate) fn note_paging(which: usize) {
    PAGING[which].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// `VICTORY_SECTION_LAZY=1`: the pool's sections are `SEC_RESERVE`, so pages are
/// committed as the title fills them, and a heap opened over one commits just its
/// first page (`inplace::commit_section_first_page`). Off: `SEC_COMMIT`, as
/// before. See `make_section`.
fn section_lazy() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SECTION_LAZY").is_some_and(|v| v == "1"))
}

fn no_placeholder() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NO_PLACEHOLDER").is_some_and(|v| v == "1"))
}

fn pool_why_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_POOL_WHY").is_some_and(|v| v == "1"))
}

/// Milliseconds since the process started, for the once-every-ten-seconds
/// lines of this module.
fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Pages handed out and pages ever mapped, once every ten seconds while
/// [`pool_why_on`]: the difference is the part of the pool that is
/// committed and never used.
/// How many places each page of the title's pool is shown at, once every five
/// seconds. Called from `XMemMapPhysicalPages`, which is the only frequent
/// caller: `say_pool` hangs off `XMemAllocatePhysicalPages`, and that is called
/// three times in a whole run, so a census put there never printed at all.
///
/// Why it matters: 2026-12-01, `views` reached 128,319 while `pages` stayed
/// 113,446 and `XMemFreePhysicalPages` was never called. If one page is shown at
/// several addresses, one physical page is charged several times against the
/// working set - which is what "memory only ever grows" would look like.
pub fn say_duplication(physical: &Physical) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = now_ms();
    let last = LAST.load(Relaxed);
    if now < last + 5_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let total: usize = physical.shown.values().map(|v| v.len()).sum();
    let many = physical.shown.values().filter(|v| v.len() > 1).count();
    let most = physical.shown.values().map(|v| v.len()).max().unwrap_or(0);
    tracing::info!(
        pages_shown = physical.shown.len(),
        address_total = total,
        pages_at_more_than_one = many,
        most_addresses_one_page = most,
        views = physical.views.len(),
        "how many places each page of the title's pool is shown at"
    );
}

pub fn say_pool() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    if !pool_why_on() {
        return;
    }
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = now_ms();
    let last = LAST.load(Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let physical = physical();
    // Whether one page is shown at more than one address: a page the title has
    // already mapped somewhere and maps again is one physical page charged twice
    // (or more) against the working set. Measured 2026-12-01: `views` grew to
    // 128,319 while `pages` stayed 113,446 and `XMemFreePhysicalPages` was called
    // 0 times - the shape of "the same pages, shown in more and more places".
    say_duplication(&physical);
    let handed = physical.pages.len() as u64;
    let mapped = physical.ever_mapped.len() as u64;
    let bytes = physical.pages.len() as u64 * PAGE as u64;
    let mapped_bytes = physical.ever_mapped.len() as u64 * PAGE as u64;
    tracing::info!(
        "the title's page pool: {} pages handed out ({} MB), {} of them ever mapped ({} MB); \
         never mapped {} MB, which is committed and unused",
        handed,
        bytes >> 20,
        mapped,
        mapped_bytes >> 20,
        bytes.saturating_sub(mapped_bytes) >> 20
    );
    // Which paging door the title actually uses. The in-place placement needs
    // the 64 KiB-page reservations to be placeholders because only a placeholder
    // can be mapped; if none of these is ever called, they never carry a view.
    say_paging_doors();
}

static PHYSICAL: LazyLock<Mutex<Physical>> = LazyLock::new(|| {
    Mutex::new(Physical {
        // Page numbers are opaque to titles; 0 stays unused.
        next_page: 0x10_0000,
        ..Default::default()
    })
});

fn physical() -> MutexGuard<'static, Physical> {
    PHYSICAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// `count` is in and out (pages wanted, pages given); all or nothing here.
pub extern "system" fn XMemAllocatePhysicalPages(
    flags: u64,
    count: *mut usize,
    pages: *mut usize,
) -> BOOL {
    if count.is_null() || pages.is_null() {
        return 0;
    }
    // SAFETY: checked non-null.
    let n = unsafe { *count };
    let Some(size) = n.checked_mul(PAGE).filter(|&s| s > 0) else {
        return 0;
    };
    // A pagefile-backed section of `size` bytes, its pages committed when
    // first mapped or written (`commit`): the title asks for 6.1
    // GiB at once, which a busy host often cannot commit (error 1450).
    // `VICTORY_SECTION_COMMIT=1` commits it whole anyway: only a committed
    // section can be opened as a host heap (`OpenExistingHeapFromFileMapping`
    // refuses a reserved one), which is what an in-place mapping of the
    // title's page pool would need. The commit limit here is 56.6 GB and the
    // title's private memory peaks near 20, so 6.1 more fits - the run says
    // whether the host agrees.
    let commit_whole = on_wine()
        || std::env::var_os("VICTORY_SECTION_COMMIT").is_some_and(|v| v == "1");
    // `VICTORY_SECTION_CHUNK_MB`: the pool in sections of that many MiB,
    // every one made committed, handed out page by page ([`take_page`]).
    // A committed section can be opened as a host heap
    // (`OpenExistingHeapFromFileMapping` refuses a reserved one), which is
    // what an in-place mapping of the title's page pool needs
    // (`victory_gpu::inplace`, `VICTORY_INPLACE_SECTION`); and a committed
    // section is committed whole when it is made, so 6.1 GiB at once is
    // what a busy host may not have - small ones are.
    let chunk = chunk_bytes();
    let slices: Vec<Slice> = if chunk == 0 {
        // One section for this call, reserved (the runtime's own way).
        // SAFETY: plain section creation.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE
                    | if commit_whole {
                        SEC_COMMIT
                    } else {
                        SEC_RESERVE
                    },
                (size as u64 >> 32) as u32,
                size as u32,
                std::ptr::null(),
            )
        };
        if handle.is_null() {
            let error = std::io::Error::last_os_error();
            tracing::warn!(n, %error, "XMemAllocatePhysicalPages failed");
            // SAFETY: checked non-null.
            unsafe { count.write(0) };
            return 0;
        }
        tracing::debug!(
            n,
            flags = format_args!("{flags:#x}"),
            "XMemAllocatePhysicalPages"
        );
        victory_gpu::title_memory_section(handle as usize, size as u64, commit_whole);
        let section = Arc::new(Section(handle));
        (0..n)
            .map(|index| Slice {
                section: section.clone(),
                index,
            })
            .collect()
    } else {
        // Pages out of the pool's sections, a run at a time.
        //
        // `VICTORY_POOL_RUN=1` takes the whole ask out of one section instead,
        // so a window over it is one run of one section. **Measured
        // 2026-11-30 (`guard-20261130-125905`): it makes things worse.** The
        // "views scattered" refusal barely moved (804 -> 707 MB) and the
        // "view with holes" one grew 1,403 -> 1,898 MB, because abandoning a
        // section's remainder to keep an ask whole leaves more gaps behind
        // than it closes. Off; the pages go out one at a time as before.
        let mut slices = Vec::with_capacity(n);
        for _ in 0..n {
            let Some((section, index)) = take_page() else {
                // SAFETY: checked non-null.
                unsafe { count.write(0) };
                return 0;
            };
            slices.push(Slice { section, index });
        }
        tracing::debug!(
            n,
            flags = format_args!("{flags:#x}"),
            "XMemAllocatePhysicalPages"
        );
        slices
    };
    // The pool's census, at the same once-every-ten-seconds pace as the
    // GPU side's lines (`VICTORY_POOL_WHY=1`). Before the lock below: it
    // takes the same one.
    say_pool();
    let mut physical = physical();
    let first = physical.next_page;
    physical.next_page += n * FRAMES;
    // Pages handed out, which is the only place the title takes memory it will
    // later map. Counted here, after the slices were made, so a failed ask is
    // not in the total.
    crate::alloclog::note(crate::alloclog::Kind::Pages, (n * PAGE) as u64);
        note_paging(0);
    for (index, slice) in slices.into_iter().enumerate() {
        let number = first + index * FRAMES;
        physical.pages.insert(number, slice);
        // SAFETY: the title passes room for `n` page numbers.
        unsafe { pages.add(index).write(number) };
    }
    1
}

/// `VICTORY_COMMIT_ALL=1`: commit every page the title reserves, the
/// moment it reserves it, instead of leaving it to its own commit calls.
///
/// Why: a range can only be handed to the card in place when every page
/// under it is committed (`victory_gpu::inplace`'s `section_run` walks the
/// pages and gives up the whole run at the first one that is not). The
/// title reserves its heaps once and commits them as it fills them, so a
/// window over a page it has not reached yet finds `MEM_RESERVE` and the
/// layer makes a copy it keeps up to date for the rest of the run. Measured
/// 2026-11-30, that is where the "view memory, scattered pages" refusals
/// come from - 1,356 MB of them in one census.
///
/// The cost is commit charge paid early: pages the title would have
/// committed in its own time are committed now. Untouched they cost no
/// physical memory, only room in the page file (the commit limit here is
/// 56.6 GB and the title peaks near 20), which is why this is a switch:
/// the run says whether the host agrees.
///
/// **Measured 2026-11-30 (`guard-20261130-122633`): this door is never
/// reached.** With the switch on and `VICTORY_INPLACE_PROBE=1`, no
/// `VICTORY_COMMIT_ALL` line was printed and the census was unchanged
/// (625 MB in private memory, 896 MB over one run of a section, 2,416 MB
/// refused) - so the title does not reserve through `XMemVirtualAlloc` on
/// this build's path at all. The holes the census reports are **not**
/// uncommitted reservations: the pool's own sections are already made
/// `SEC_COMMIT` by `make_section` whenever `VICTORY_SECTION_CHUNK_MB` is
/// set, and a window that is still refused is one that **crosses a
/// section boundary** (with 256 MiB sections a 4 MiB window only fails
/// when it straddles an edge). The fix is therefore in the page pool's
/// layout, not in the commit flags.
///
/// Off: the title's own commit calls are the only ones, as before.
fn commit_all() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COMMIT_ALL").is_some_and(|v| v == "1"))
}

/// Bytes committed by [`commit_all`] on the title's behalf, and how many
/// reservations it was asked about: the census that says whether this
/// switch is worth its commit charge.
static COMMIT_ALL_DONE: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// [`COMMIT_ALL_DONE`] as (bytes, reservations), for a report elsewhere.
pub fn commit_all_totals() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (COMMIT_ALL_DONE[0].load(Relaxed), COMMIT_ALL_DONE[1].load(Relaxed))
}

/// `VICTORY_SECTION_CHUNK_MB`: 0 (unset) one section for the whole pool,
/// as it always was. Otherwise that many MiB a section, each committed
/// (`VICTORY_SECTION_CHUNK_MB=256` is the size the in-place mapping was
/// planned around).
fn chunk_bytes() -> usize {
    static CHUNK: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let mb = *CHUNK.get_or_init(|| {
        std::env::var("VICTORY_SECTION_CHUNK_MB")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0)
    });
    mb.saturating_mul(1 << 20).max(if mb == 0 { 0 } else { PAGE })
}

/// The sections pages are cut from, handed out one page at a time.
///
/// Cutting a section per call (`VICTORY_SECTION_CHUNK_MB` unset) makes a
/// one-page allocation its own 64 KiB section, and the title allocates
/// single pages all the time: a 4 MiB window then lies in 64 sections,
/// and no buffer can be placed over it (a placed buffer is one run of one
/// section). Handing pages out of a section of `chunk` bytes until it is
/// full keeps a run of allocations in one section, which is what a window
/// needs.
struct Pool {
    /// The section pages are being handed out of, and how many it has
    /// taken.
    current: Option<(Arc<Section>, usize)>,
    /// Pages one section holds.
    per: usize,
    /// Bytes one section holds.
    bytes: usize,
    /// Every section made, so the pages keep their memory.
    all: Vec<Arc<Section>>,
}

static POOL: std::sync::Mutex<Option<Pool>> = std::sync::Mutex::new(None);

/// Runs of pages the pool could not keep in one section because a single
/// ask was longer than a whole section (counted, and said with the pool's
/// census).
static SPLIT_ASKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`SPLIT_ASKS`] for a report elsewhere.
pub fn split_asks() -> u64 {
    SPLIT_ASKS.load(std::sync::atomic::Ordering::Relaxed)
}

impl Pool {
    /// A page of the pool: the section it is in and its index there.
    /// `make` makes a section of `bytes` when another one is needed.
    fn take(&mut self, make: impl FnOnce(usize) -> Option<Arc<Section>>) -> Option<(Arc<Section>, usize)> {
        let full = self.current.as_ref().is_none_or(|(_, used)| *used >= self.per);
        if full {
            let section = make(self.bytes)?;
            self.all.push(section.clone());
            self.current = Some((section, 0));
        }
        let (section, used) = self.current.as_mut()?;
        let index = *used;
        *used += 1;
        Some((section.clone(), index))
    }

    /// `n` pages that are **consecutive inside one section**, which is what a
    /// window over them needs: `cover` in the GPU side requires every page of
    /// a range to be the same section at a consecutive index, and a run that
    /// straddles two sections is reported as "views scattered" and refused.
    ///
    /// Taking the pages one at a time did exactly that: an ask that started
    /// with `k` pages left in the current section put `k` there and the rest
    /// in a fresh one. Measured 2026-11-30 (`guard-20261130-125005`), 804 MB
    /// of the title's texture memory was refused for this reason.
    ///
    /// So when the current section cannot hold all `n`, its remainder is
    /// abandoned (it stays mapped and usable, just not for this run) and a
    /// fresh section is started. Only an ask longer than a whole section -
    /// `n > per`, which cannot be kept in one by any means - is split, and
    /// that is counted.
    fn take_run(&mut self, n: usize, mut make: impl FnMut(usize) -> Option<Arc<Section>>) -> Option<Vec<(Arc<Section>, usize)>> {
        if n == 0 {
            return Some(Vec::new());
        }
        let room = |current: &Option<(Arc<Section>, usize)>, per: usize| {
            current.as_ref().map_or(0, |(_, used)| per.saturating_sub(*used))
        };
        if n <= self.per && room(&self.current, self.per) < n {
            // Not enough left here for the whole ask: start a fresh section
            // rather than straddle two.
            let section = make(self.bytes)?;
            self.all.push(section.clone());
            self.current = Some((section, 0));
        }
        if n > self.per {
            SPLIT_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                out.push(self.take(&mut make)?);
            }
            return Some(out);
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.take(&mut make)?);
        }
        Some(out)
    }
}

/// A committed section of `bytes`, registered for the GPU side's in-place
/// census (only such a section can be opened as a host heap).
fn make_section(bytes: usize) -> Option<Arc<Section>> {
    // `SEC_RESERVE` when the pool is to stay lazy (`VICTORY_SECTION_LAZY=1`).
    //
    // Two things were tied together and should not have been:
    //   1. cutting the pool into small sections, so that opening one as a heap
    //      maps only that much (`OpenExistingHeapFromFileMapping` maps the WHOLE
    //      section - my first fix mapped a 6.2 GB one and 6.9 GB appeared under
    //      "files and other mappings");
    //   2. making them `SEC_COMMIT`, which was the only way vkd3d would take them
    //      until 2026-12-01, when its source showed it only needs the FIRST PAGE
    //      to read `MEM_COMMIT`.
    //
    // `SEC_COMMIT` also stops the title loading: it reads "committed" where it
    // expects "reserved" and `draws` fell 940 -> 3. Small sections plus
    // `SEC_RESERVE` plus `inplace::commit_section_first_page` is what both sides
    // need at once.
    let committed = !section_lazy();
    // SAFETY: plain section creation.
    let handle = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE | if committed { SEC_COMMIT } else { SEC_RESERVE },
            (bytes as u64 >> 32) as u32,
            bytes as u32,
            std::ptr::null(),
        )
    };
    if handle.is_null() {
        tracing::warn!(
            bytes,
            error = %std::io::Error::last_os_error(),
            "no section for the title's page pool"
        );
        return None;
    }
    let section = Arc::new(Section(handle));
    // For the GPU side's in-place census: only a committed section can be
    // opened as a host heap.
    victory_gpu::title_memory_section(handle as usize, bytes as u64, committed);
    Some(section)
}

/// A page out of the pool's sections.
fn take_page() -> Option<(Arc<Section>, usize)> {
    let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let pool = guard.get_or_insert_with(|| {
        let bytes = chunk_bytes();
        Pool {
            current: None,
            per: (bytes / PAGE).max(1),
            bytes,
            all: Vec::new(),
        }
    });
    pool.take(make_section)
}

/// Page numbers count 4 KiB frames, so a 64 KiB page's is a multiple of
/// 16: the title keeps them as 21-bit `number >> 4` and rebuilds
/// them with `<< 4` (128 GiB of pages at most).
const FRAMES: usize = PAGE >> 12;

/// Pages still mapped stay readable through their views until unmapped.
pub extern "system" fn XMemFreePhysicalPages(n: usize, pages: *const usize) -> BOOL {
    note_paging(4);
    if pages.is_null() {
        return 0;
    }
    let mut physical = physical();
    for i in 0..n {
        // SAFETY: the title passes `n` page numbers.
        physical.pages.remove(&unsafe { *pages.add(i) });
    }
    note_pages_back(n as u64, "physical pages handed back");
    1
}

/// Pages and bytes the title has given back or taken away since the start,
/// in total and by what it was doing.
///
/// This is the question a plan to pin the title's memory has to answer: a
/// page we have pinned cannot be decommitted or released, so if the title
/// hands pages back in the gigabytes, such a plan would hold its memory
/// hostage. Counted at the two calls where it can happen.
static HANDED_BACK: [std::sync::atomic::AtomicU64; 3] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// `n` pages (or the bytes of one release) given back; says so about every
/// thousand pages, so the log shows the rate rather than every call.
fn note_pages_back(n: u64, what: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    let before = HANDED_BACK[0].fetch_add(1, Relaxed);
    let pages = HANDED_BACK[1].fetch_add(n, Relaxed) + n;
    let bytes = HANDED_BACK[2].fetch_add(n * (PAGE as u64), Relaxed) + n * (PAGE as u64);
    if before % 25 == 0 {
        tracing::info!(
            calls = before + 1,
            pages,
            mb = bytes >> 20,
            "memory the title gave back: {what}"
        );
    }
}

/// The three figures above, for a report that is printed elsewhere.
pub fn handed_back() -> (u64, u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (
        HANDED_BACK[0].load(Relaxed),
        HANDED_BACK[1].load(Relaxed),
        HANDED_BACK[2].load(Relaxed),
    )
}

/// A view of our own on consecutive slices of one section, committed and
/// writable, unmapped when dropped.
struct View {
    at: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl View {
    /// Maps `n` slices from `slice` on.
    fn map(slice: &Slice, n: usize) -> Option<View> {
        use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, MapViewOfFile};
        let (offset, len) = ((slice.index * PAGE) as u64, n * PAGE);
        // SAFETY: slices of a section we own; the view is ours until dropped.
        let at = unsafe {
            MapViewOfFile(
                slice.section.0,
                FILE_MAP_WRITE,
                (offset >> 32) as u32,
                offset as u32,
                len,
            )
        };
        if at.Value.is_null() {
            return None;
        }
        let view = View { at, len };
        commit(at.Value as usize, len).then_some(view)
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the view holds `len` committed read-write bytes, ours
        // alone while `self` lives (other views of the slices only alias
        // them, as the console's do).
        unsafe { std::slice::from_raw_parts_mut(self.at.Value.cast(), self.len) }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Memory::UnmapViewOfFile;
        // SAFETY: our view.
        unsafe { UnmapViewOfFile(self.at) };
    }
}

/// The pages behind bytes `[offset, offset + len)` of `pages` (64 KiB
/// each), as runs of consecutive slices of one section: each run's first
/// slice and its length in pages. One look at the page table, which the
/// title's own mapping calls share with every DirectStorage worker. `None`
/// if a page is unknown or `pages` ends early.
fn runs(pages: &[usize], offset: usize, len: usize) -> Option<Vec<(Slice, usize)>> {
    let end = offset.checked_add(len)?;
    let pages = pages.get(offset / PAGE..end.div_ceil(PAGE))?;
    let physical = physical();
    let mut runs: Vec<(Slice, usize)> = Vec::new();
    for page in pages {
        let slice = physical.pages.get(page)?;
        match runs.last_mut() {
            Some((first, n))
                if Arc::ptr_eq(&first.section, &slice.section)
                    && slice.index == first.index + *n =>
            {
                *n += 1;
            }
            _ => runs.push((slice.clone(), 1)),
        }
    }
    Some(runs)
}

/// Whether every page under `[offset, offset + len)` is known (a write that
/// fails with them known is a host failure).
pub(crate) fn pages_known(pages: &[usize], offset: usize, len: usize) -> bool {
    runs(pages, offset, len).is_some()
}

/// Copies `data` into physical pages, from `offset` bytes into the first,
/// whether or not they are mapped anywhere (DirectStorage destinations).
/// One view per run of consecutive pages, not one per page: each view
/// costs a map, a commit and an unmap (which flushes every core's TLB).
/// False if a page is unknown or the host fails.
pub(crate) fn write_physical(pages: &[usize], offset: usize, data: &[u8]) -> bool {
    let Some(runs) = runs(pages, offset, data.len()) else {
        return false;
    };
    let (mut within, mut done) = (offset % PAGE, 0);
    for (slice, n) in &runs {
        let Some(mut view) = View::map(slice, *n) else {
            return false;
        };
        let k = (n * PAGE - within).min(data.len() - done);
        view.bytes()[within..within + k].copy_from_slice(&data[done..done + k]);
        (within, done) = (0, done + k);
    }
    true
}

/// Bytes `[offset, offset + len)` of physical pages, writable in place
/// until dropped: DirectStorage decodes into it instead of a buffer it
/// would then copy.
pub(crate) struct PageWindow {
    view: View,
    within: usize,
    len: usize,
}

impl PageWindow {
    pub(crate) fn bytes(&mut self) -> &mut [u8] {
        let (within, len) = (self.within, self.len);
        &mut self.view.bytes()[within..within + len]
    }
}

/// A window on bytes `[offset, offset + len)` of `pages` when they are
/// consecutive pages of one allocation (how titles usually hand them out);
/// `None` otherwise (pages of several allocations, out of order, or
/// unknown, or a host failure), which `write_physical` then handles or
/// reports.
pub(crate) fn page_window(pages: &[usize], offset: usize, len: usize) -> Option<PageWindow> {
    let runs = runs(pages, offset, len)?;
    let [(slice, n)] = runs.as_slice() else {
        return None;
    };
    Some(PageWindow {
        view: View::map(slice, *n)?,
        within: offset % PAGE,
        len,
    })
}

/// The title addresses that show bytes `[offset, offset + len)` of `pages`
/// now, byte for byte, as runs (address, bytes) in address order: a write
/// to the pages through a view of our own ([`page_window`],
/// [`write_physical`]) lands there too, and nothing that watches those
/// addresses sees it (the GPU side's guards fault only on a write at the
/// guarded address itself). Empty if no view shows them. Byte for byte,
/// not by whole pages: the title packs several small textures into one
/// page and fills each with a request of its own.
pub(crate) fn shown_at(pages: &[usize], offset: usize, len: usize) -> Vec<(usize, usize)> {
    let Some(end) = offset.checked_add(len) else {
        return Vec::new();
    };
    let first = offset / PAGE;
    let Some(touched) = pages.get(first..end.div_ceil(PAGE)) else {
        return Vec::new();
    };
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    {
        let physical = physical();
        for (i, page) in touched.iter().enumerate() {
            let Some(addresses) = physical.pages.get(page).and_then(|slice| physical.shown.get(&slice.key(0))) else {
                continue;
            };
            // The bytes of this page that the write covers.
            let lo = if i == 0 { offset % PAGE } else { 0 };
            let hi = (end - (first + i) * PAGE).min(PAGE);
            pieces.extend(addresses.iter().map(|&at| (at + lo, hi - lo)));
        }
    }
    pieces.sort_unstable();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (at, bytes) in pieces {
        match runs.last_mut() {
            Some((start, n)) if *start + *n == at => *n += bytes,
            _ => runs.push((at, bytes)),
        }
    }
    runs
}

/// Bytes `[offset, offset + len)` of `pages` have been written through a
/// view of our own: the GPU side is told at every title address that
/// shows them (`victory_gpu::title_memory_written`; what it does with it
/// is `VICTORY_PAGE_WRITES`' to say, and it counts either way). Call when
/// the bytes are there, and without the page table's lock ([`shown_at`]
/// takes and leaves it).
pub(crate) fn pages_written(pages: &[usize], offset: usize, len: usize) {
    for (at, bytes) in shown_at(pages, offset, len) {
        victory_gpu::title_memory_written(at, bytes, true);
    }
}

/// Maps `n` pages at `address`, in place of what is mapped there; null
/// `pages` unmaps. Returns `address`, or null if a page or the host fails.
///
/// `VICTORY_MAP_RATE_MB_PER_S` may refuse the call: see [`super::map_rate`].
/// It refuses **before** anything is unmapped, so a refused ask leaves the
/// mapping exactly as it was - no gap for a reader to fall into.
pub extern "system" fn XMemMapPhysicalPages(
    address: *mut c_void,
    n: usize,
    pages: *const usize,
) -> *mut c_void {
    note_paging(1);
    // Said here and not only from `XMemVirtualAlloc`: that one is called once, at
    // the start, and every map call comes after it - so a census hung off it
    // read every door as zero. Measured 2026-12-01: `alloclog` showed 69,763 map
    // calls while that census said 0, which is how the mistake was caught.
    say_paging_doors();
    if !pages.is_null() && !super::map_rate::allow(n * PAGE) {
        return std::ptr::null_mut();
    }
    let base = address as usize;
    let mut physical = physical();
    say_duplication(&physical);
    // Until the pages are mapped again: `unmap` takes whole views away and
    // maps what stays of them again, and a mapped view is a reservation
    // until it is committed. A read of title memory in place must not fall
    // into that gap (`victory_gpu::title_memory_remapping`).
    let _changing = victory_gpu::title_memory_remapping();
    unmap(&mut physical, base, n * PAGE);
    if pages.is_null() {
        return address;
    }
    // SAFETY: the title passes `n` page numbers.
    let pages = unsafe { std::slice::from_raw_parts(pages, n) };
    // Where this range of the title's memory came from, for a crash report:
    // without symbols for the title, an offset it died at says nothing about
    // which of our calls made the structure it was walking
    // (`victory_loader::allocs`).
    victory_loader::allocs::note(base, n * PAGE, "XMemMapPhysicalPages");
    // How big a window the title maps, and when: the page views are the largest
    // category in the memory map (13 GB of them in run-20261130-223906) and this
    // is the call that makes them.
    crate::alloclog::note(crate::alloclog::Kind::Map, (n * PAGE) as u64);
    let mut i = 0;
    while i < n {
        let Some(first) = physical.pages.get(&pages[i]).cloned() else {
            tracing::warn!(page = pages[i], "XMemMapPhysicalPages: unknown page");
            return std::ptr::null_mut();
        };
        // One view per run of consecutive slices of one section.
        let run = 1 + pages[i + 1..]
            .iter()
            .zip(1..)
            .take_while(|&(page, k)| {
                physical.pages.get(page).is_some_and(|s| {
                    Arc::ptr_eq(&s.section, &first.section) && s.index == first.index + k
                })
            })
            .count();
        if !map(&mut physical, base + i * PAGE, run * PAGE, first) {
            return std::ptr::null_mut();
        }
        i += run;
    }
    address
}

/// One page at each address; null `pages`, or a page number 0, unmaps
/// (the title passes 0 for addresses to clear).
pub extern "system" fn XMemMapPhysicalPagesScatter(
    addresses: *const *mut c_void,
    n: usize,
    pages: *const usize,
) -> BOOL {
    crate::alloclog::note(crate::alloclog::Kind::Map, (n * PAGE) as u64);
    note_paging(2);
    PAGING[3].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
    if addresses.is_null() {
        return 0;
    }
    for i in 0..n {
        // SAFETY: the title passes `n` addresses and, unless null, `n` pages.
        let (address, page) = unsafe {
            (
                *addresses.add(i),
                if pages.is_null() || *pages.add(i) == 0 {
                    std::ptr::null()
                } else {
                    pages.add(i)
                },
            )
        };
        if XMemMapPhysicalPages(address, 1, page).is_null() {
            return 0;
        }
    }
    1
}

/// Maps the physical pages shown at `[from, from + len)` at `to` as well,
/// in place of what `to` shows; `from` 0 unmaps. The GPU's page-mapping
/// copies (`victory_gpu`, queue `CopyPageMappingsBatchX`):
/// the title maps pages into a pool view, then has the GPU map them into its tiled
/// heap. Page by page; false if a source page is not mapped physical memory.
pub fn map_alias(to: u64, from: u64, len: u64) -> bool {
    let (to, from, len) = (to as usize, from as usize, len as usize);
    let mut physical = physical();
    // As in `XMemMapPhysicalPages`: no read in place meets the gap.
    let _changing = victory_gpu::title_memory_remapping();
    unmap(&mut physical, to, len);
    for k in (0..len).step_by(PAGE) {
        if from == 0 {
            break;
        }
        let at = from + k;
        let Some(slice) = physical
            .views
            .range(..=at)
            .next_back()
            .filter(|(base, (size, _))| at < *base + size)
            .map(|(base, (_, s))| Slice {
                index: s.index + (at - base) / PAGE,
                section: s.section.clone(),
            })
        else {
            return false;
        };
        if !map(&mut physical, to + k, PAGE, slice) {
            return false;
        }
    }
    true
}

/// Maps `slice` and the slices after it over `[base, base + len)`, which
/// must lie in one placeholder.
fn map(physical: &mut Physical, base: usize, len: usize, slice: Slice) -> bool {
    victory_gpu::crumb(10);
    // SAFETY: splits the placeholder around the range (failing harmlessly
    // when the range is the whole placeholder), then maps the section
    // there; both act only on placeholders.
    let view = unsafe {
        VirtualFree(
            base as *mut c_void,
            len,
            MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
        );
        MapViewOfFile3(
            slice.section.0,
            GetCurrentProcess(),
            base as *const c_void,
            (slice.index * PAGE) as u64,
            len,
            MEM_REPLACE_PLACEHOLDER,
            PAGE_READWRITE,
            std::ptr::null_mut(),
            0,
        )
    };
    if view.Value as usize != base {
        tracing::warn!(
            address = format_args!("{base:#x}"),
            len,
            error = %std::io::Error::last_os_error(),
            "mapping physical pages failed (not a placeholder?)"
        );
        return false;
    }
    if !commit(base, len) {
        // SAFETY: the view just mapped, back to a placeholder.
        unsafe { UnmapViewOfFile2(GetCurrentProcess(), view, MEM_PRESERVE_PLACEHOLDER) };
        return false;
    }
    // New contents, read-write: the GPU side's copies no longer guard it.
    victory_gpu::title_memory_remapped(base, len);
    // What the range shows now, for the GPU side's in-place census.
    victory_gpu::title_memory_view(base, len, slice.section.0 as usize, (slice.index * PAGE) as u64);
    for k in 0..len.div_ceil(PAGE) {
        let key = slice.key(k);
        let here = base + k * PAGE;
        // The title maps ONE physical page where it wants it; the console has
        // no second address for it. Ours did keep the old ones: `unmap` only
        // takes away the range being remapped, so a page the title moved to a
        // new address stayed shown at every address it had ever used - and one
        // physical page was charged against the working set once per address.
        //
        // Measured 2026-12-01: `pages` held at 113,446 while the addresses in
        // `shown` grew 104,757 -> 213,481, with 53,152 pages at more than one
        // address and one at 9. That is the growth no console title could have
        // (it has 13.5 GB and stays inside it), so it is this layer's, not the
        // title's.
        //
        // So the other places this page is shown are taken down here, before it
        // is shown at `here`. Only addresses outside the range being mapped:
        // those inside are the ones this call is (re)establishing.
        // NOT taken down: a page may be shown at more than one address at the
        // same time, and `shown` is what keeps that (`upstream's c75fdba`). An
        // earlier version of this code DID take the other addresses down,
        // assuming one page / one address; the picture came out solid green,
        // then black, then scrambled (2026-12-01, user's screenshots), because
        // the title went on reading the page through the address that had been
        // unmapped - back to a PAGE_NOACCESS placeholder - while `map` still
        // returned success, so nothing was logged. `views` fell 7,030 -> 2,692 MB
        // and that was taken as a saving; it was the title's own mappings.
        physical.shown.entry(key).or_default().push(here);
        // What the pool's census holds the pages handed out against.
        physical.ever_mapped.insert(key);
    }
    physical.views.insert(base, (len, slice));
    true
}

/// Takes away the view that begins at `at`, if one does: the section's pages
/// there go back to being shown by nothing, and the address becomes a
/// placeholder again. Used by [`map`] to keep one page from being shown in more
/// than one place.
///
/// `at` is a view boundary that `physical.views` knows (a page boundary, since
/// the GPU's page mappings make one view per page).
fn drop_view_at(physical: &mut Physical, at: usize) {
    let Some((size, slice)) = physical.views.remove(&at) else {
        return;
    };
    for k in 0..size.div_ceil(PAGE) {
        let key = slice.key(k);
        if let Some(addresses) = physical.shown.get_mut(&key) {
            addresses.retain(|&a| a != at + k * PAGE);
            if addresses.is_empty() {
                physical.shown.remove(&key);
            }
        }
    }
    victory_gpu::title_memory_remapped(at, size);
    // SAFETY: a view this layer mapped, put back to a placeholder.
    unsafe {
        UnmapViewOfFile2(
            GetCurrentProcess(),
            MEMORY_MAPPED_VIEW_ADDRESS {
                Value: at as *mut c_void,
            },
            MEM_PRESERVE_PLACEHOLDER,
        );
    }
}

/// Commits the section pages a view shows (once per page, whichever view).
fn commit(base: usize, len: usize) -> bool {
    if on_wine() {
        return true; // sections are committed whole there
    }
    // SAFETY: `[base, base + len)` is a view of a reserved section.
    if !unsafe { VirtualAlloc(base as *const c_void, len, MEM_COMMIT, PAGE_READWRITE) }.is_null() {
        return true;
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_COMMITMENT_LIMIT as i32) {
        let mut info = PERFORMANCE_INFORMATION {
            cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
            ..Default::default()
        };
        // SAFETY: the buffer and size describe a writable PERFORMANCE_INFORMATION.
        let queried = unsafe { K32GetPerformanceInfo(&mut info, info.cb) } != 0;
        victory_loader::log_crash(&commit_limit_message(len, &error, queried.then_some(&info)));
    } else {
        tracing::warn!(len, %error, "committing physical pages failed");
    }
    false
}

fn commit_limit_message(
    len: usize,
    error: &std::io::Error,
    info: Option<&PERFORMANCE_INFORMATION>,
) -> String {
    let mut message = format!(
        "VIctory: Windows commit limit reached while committing {len} bytes of physical pages: {error}.\n"
    );
    if let Some(info) = info {
        use std::fmt::Write;

        let committed = info.CommitTotal * info.PageSize / MIB;
        let limit = info.CommitLimit * info.PageSize / MIB;
        let _ = writeln!(
            message,
            "System commit: {committed} MiB of {limit} MiB in use."
        );
    }
    message.push_str(
        "Close other applications or increase the Windows paging file size, then retry.\n",
    );
    message
}

/// Returns `[base, base + len)` to placeholders; views reaching past it
/// are mapped again outside it.
fn unmap(physical: &mut Physical, base: usize, len: usize) {
    victory_gpu::crumb(11);
    // No bytes: no view to return. The search below would still find the
    // view holding `base` and cut it in two there, and its range of views
    // starting inside would run backwards (which `BTreeMap` panics on).
    if len == 0 {
        return;
    }
    let end = base + len;
    // Views do not overlap: the one holding `base`, then those starting
    // inside (the GPU's page mappings make one view per page).
    let first = physical
        .views
        .range(..=base)
        .next_back()
        .filter(|(at, (size, _))| *at + size > base)
        .map(|(at, _)| *at);
    let hit: Vec<usize> = first
        .into_iter()
        .chain(physical.views.range(base + 1..end).map(|(at, _)| *at))
        .collect();
    for at in hit {
        let Some((size, slice)) = physical.views.remove(&at) else {
            continue;
        };
        for k in 0..size.div_ceil(PAGE) {
            let key = slice.key(k);
            if let Some(addresses) = physical.shown.get_mut(&key) {
                addresses.retain(|&a| a != at + k * PAGE);
                if addresses.is_empty() {
                    physical.shown.remove(&key);
                }
            }
        }
        victory_gpu::title_memory_remapped(at, size);
        // SAFETY: a view we mapped; it becomes a placeholder again.
        unsafe {
            UnmapViewOfFile2(
                GetCurrentProcess(),
                MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: at as *mut c_void,
                },
                MEM_PRESERVE_PLACEHOLDER,
            )
        };
        if at < base {
            map(physical, at, base - at, slice.clone());
        }
        if at + size > end {
            let index = slice.index + (end - at) / PAGE;
            map(physical, end, at + size - end, Slice { index, ..slice });
        }
    }
}

/// The oldest layout we know; newer titles pass other flag values (Minecraft
/// 0x20000001) and read the same leading fields.
#[repr(C)]
#[derive(Debug, Default)]
pub struct WorkingSet {
    pub title_limit: usize,
    pub title_used: usize,
    pub tools_limit: usize,
    pub tools_used: usize,
    pub stack_used: u32,
    pub physical_pages: u32,
    pub gpu_optimal_limit: usize,
    pub gpu_optimal_used: usize,
    pub tools_gpu_optimal_limit: usize,
    pub tools_gpu_optimal_used: usize,
    pub kernel_pool_used: u32,
    pub kernel_pool_limit: u32,
}

/// The title's budget and our process's commit as what it uses. No tools
/// memory: a retail console.
// shortcut: all fields are filled whatever the flags ask for, and use is
// not split by bandwidth class (GPU-optimal use reads 0); track
// allocations per class if a title budgets from that field.
pub extern "system" fn XMemGetWorkingSetStatistics(_which: u32, out: *mut WorkingSet) -> BOOL {
    if out.is_null() {
        return 0;
    }
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    let (gpu_optimal, standard) = victory_gpu::console::current().title_memory();
    let stats = WorkingSet {
        title_limit: gpu_optimal + standard - TRANSFERRED.load(Ordering::Relaxed),
        title_used: counters.PagefileUsage,
        gpu_optimal_limit: gpu_optimal,
        ..Default::default()
    };
    // What the title is told, logged at the first asking and at every
    // 1,024th: "used" is all the process has committed, the layer's own
    // memory and the card's included (27 GB in run 60's gameplay against a
    // limit of 13.5 GB). A title that budgets its streaming from these two
    // figures believes it is far over its limit.
    // shortcut: the figure is not yet the title's own memory alone (its
    // heaps and the pages it mapped); count those if this line shows the
    // title asking.
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let asked = ASKED.fetch_add(1, Ordering::Relaxed);
    if asked.is_multiple_of(1024) {
        tracing::info!(
            asked = asked + 1,
            which = _which,
            limit_mb = stats.title_limit >> 20,
            used_mb = stats.title_used >> 20,
            "the title asks how much memory it uses"
        );
    }
    // SAFETY: checked non-null; the title passes room for the structure.
    unsafe { out.write(stats) };
    1
}

/// Hands title memory (standard, in 2 MiB pages) to the system. The other
/// transfers involve tools memory, which a retail console has none of.
pub extern "system" fn XMemTransferMemory(kind: u32, size: usize) -> BOOL {
    note_paging(5);
    const TITLE_TO_SYSTEM: u32 = 0;
    tracing::info!(kind, size, "XMemTransferMemory");
    if size == 0 {
        return 1;
    }
    let Some(size) = size.checked_next_multiple_of(2 * MIB) else {
        return 0;
    };
    let standard = victory_gpu::console::current().title_memory().1;
    let moved = kind == TITLE_TO_SYSTEM
        && TRANSFERRED
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |t| {
                t.checked_add(size).filter(|&t| t <= standard)
            })
            .is_ok();
    moved.into()
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "xmem",
        dlls: &["xmem.dll"],
        exports: vec![
            hle_export!(XMemAlloc),
            hle_export!(XMemFree),
            hle_export!(XMemAllocDefault),
            hle_export!(XMemFreeDefault),
            hle_export!(XMemIsToolsMemAvailable),
            hle_export!(XMemAllocatePhysicalPages),
            hle_export!(XMemFreePhysicalPages),
            hle_export!(XMemMapPhysicalPages),
            hle_export!(XMemMapPhysicalPagesScatter),
            hle_export!(XMemVirtualAlloc),
            hle_export!(XMemVirtualQuery),
            hle_export!(XMemGetWorkingSetStatistics),
            hle_export!(XMemTransferMemory),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_notifications_cover_both_blocks_of_an_unaligned_request() {
        let reservation = XMemVirtualAlloc(
            std::ptr::null_mut(),
            2 * PAGE,
            MEM_RESERVE,
            0,
            PAGE_NOACCESS,
        );
        assert!(!reservation.is_null());
        let first = reservation as usize;
        let boundary = first + PAGE;
        let mut notified = None;
        let at = virtual_alloc(
            (boundary - 1) as _,
            2,
            MEM_COMMIT,
            0,
            PAGE_READWRITE,
            |start, size| {
                notified = Some(start..start + size);
            },
        );
        assert!(!at.is_null());
        assert!((at as usize) < boundary - 1);
        assert_eq!(query((boundary - 1) as _).host.State, MEM_COMMIT);
        assert_eq!(query(boundary as _).host.State, MEM_COMMIT);
        // SAFETY: this test owns the entire reservation.
        assert_ne!(unsafe { VirtualFree(reservation, 0, MEM_RELEASE) }, 0);
        let range = notified.expect("a successful commit notifies the GPU watch");
        assert_eq!(
            range.start / PAGE..range.end.div_ceil(PAGE),
            first / PAGE..first / PAGE + 2
        );
    }

    #[test]
    fn commit_notification_uses_the_chosen_address_for_a_null_request() {
        let mut notified = None;
        let at = virtual_alloc(
            std::ptr::null_mut(),
            PAGE,
            MEM_COMMIT,
            0,
            PAGE_READWRITE,
            |start, size| {
                notified = Some((start, size));
            },
        );
        assert!(!at.is_null());
        // SAFETY: this test owns the entire reservation.
        assert_ne!(unsafe { VirtualFree(at, 0, MEM_RELEASE) }, 0);
        assert_eq!(notified, Some((at as usize, PAGE)));
    }

    fn query(address: *const c_void) -> BasicInformation {
        // SAFETY: plain data; zero is a valid value.
        let mut info: BasicInformation = unsafe { std::mem::zeroed() };
        // SAFETY: a pseudo handle needs no closing.
        let process = unsafe { GetCurrentProcess() };
        assert_eq!(XMemVirtualQuery(process, address, &mut info), 1);
        info
    }

    #[test]
    fn alloc_honours_alignment_and_frees() {
        for (field, align) in [(0, 16), (4, 16), (0xc, 4096), (0x10, 64 * 1024)] {
            let attributes = field << ALIGNMENT_SHIFT | 1 << 29; // a graphics type
            let p = XMemAlloc(100, attributes);
            assert!(!p.is_null());
            assert_eq!(p as usize % align, 0, "field {field:#x}");
            // SAFETY: 100 bytes were allocated.
            unsafe { p.cast::<u8>().write_bytes(0xab, 100) };
            XMemFree(p, attributes);
        }
        let p = XMemAlloc(4096, ALLOC_32BIT);
        assert!(!p.is_null() && (p as usize) < 1 << 32);
        XMemFree(p, ALLOC_32BIT);
    }

    #[test]
    fn virtual_alloc_meets_console_constraints() {
        const GPU_READ_WRITE: u32 = 0x2000;
        let p = XMemVirtualAlloc(
            std::ptr::null_mut(),
            4 * MIB,
            PAGES_2M | MEM_RESERVE | MEM_COMMIT,
            GRAPHICS | 7 << 12, // 40-bit addresses
            PAGE_READWRITE | GPU_READ_WRITE,
        );
        assert!(!p.is_null());
        assert_eq!(p as usize % (2 * MIB), 0);
        assert!((p as usize) < 1 << 40);
        let info = query(p);
        assert_eq!(info.host.State, MEM_COMMIT);
        assert_eq!(info.host.Protect, PAGE_READWRITE);
        assert_eq!(info.flags & GRAPHICS, GRAPHICS);
        // Write-watched, for the GPU side's copies.
        let (mut found, mut count, mut granularity) = ([0usize; 4], 4, 0);
        // SAFETY: room for `count` addresses.
        let watched = unsafe {
            windows_sys::Win32::System::Memory::GetWriteWatch(
                0,
                p,
                4 * MIB,
                found.as_mut_ptr().cast(),
                &mut count,
                &mut granularity,
            )
        };
        assert_eq!(watched, 0);
        // SAFETY: our own reservation.
        assert_ne!(unsafe { VirtualFree(p, 0, MEM_RELEASE) }, 0);
        assert_eq!(query(p).flags, 0);
        // No address field: above the 32-bit range and below 2^40, where
        // the console keeps it.
        let p = XMemVirtualAlloc(
            std::ptr::null_mut(),
            16 << 30,
            MEM_RESERVE,
            GRAPHICS,
            PAGE_NOACCESS,
        );
        assert!(!p.is_null() && (p as usize) >= 1 << 32, "{p:p}");
        assert!((p as usize) + (16 << 30) <= 1 << 40, "{p:p}");
        // SAFETY: our own reservation.
        assert_ne!(unsafe { VirtualFree(p, 0, MEM_RELEASE) }, 0);
    }

    #[test]
    fn transfers_shrink_the_title_budget() {
        let mut before = WorkingSet::default();
        assert_eq!(XMemGetWorkingSetStatistics(0x2000_0001, &mut before), 1);
        assert!(before.title_used > 0);
        assert_eq!(XMemTransferMemory(0, 128 * MIB - 1), 1);
        assert_eq!(XMemTransferMemory(2, MIB), 0, "no tools memory");
        let standard = victory_gpu::console::current().title_memory().1;
        assert_eq!(XMemTransferMemory(0, standard), 0, "over budget");
        let mut after = WorkingSet::default();
        XMemGetWorkingSetStatistics(0x2000_0001, &mut after);
        assert_eq!(before.title_limit - after.title_limit, 128 * MIB);
    }

    #[test]
    fn statistics_have_the_console_layout() {
        assert_eq!(size_of::<WorkingSet>(), 0x50);
        assert_eq!(size_of::<BasicInformation>(), 0x40);
        assert_eq!(std::mem::offset_of!(WorkingSet, gpu_optimal_limit), 0x28);
    }

    #[test]
    fn commit_limit_report_includes_request_and_system_commit() {
        let error = std::io::Error::from_raw_os_error(ERROR_COMMITMENT_LIMIT as i32);
        let info = PERFORMANCE_INFORMATION {
            CommitTotal: 512,
            CommitLimit: 768,
            PageSize: 4096,
            ..Default::default()
        };
        let report = commit_limit_message(4 * MIB, &error, Some(&info));
        assert!(report.contains("4194304 bytes"));
        assert!(report.contains("2 MiB of 3 MiB in use"));
        let fallback = commit_limit_message(4 * MIB, &error, None);
        for report in [&report, &fallback] {
            assert!(report.contains("os error 1455"));
            assert!(report.contains("Windows paging file size"));
        }
        assert!(!fallback.contains("System commit:"));
    }

    #[test]
    fn physical_pages_map_alias_and_unmap() {
        let mut pages = [0usize; 3];
        let mut n = 3;
        assert_eq!(XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()), 1);
        assert_eq!(n, 3);
        // Packed into 21 bits as `number >> 4`, as the title keeps them.
        for p in pages {
            assert_eq!((p >> 4 & 0x1f_ffff) << 4, p);
        }
        // Reservations of 64 KiB pages, as titles make them for mapping.
        let reserve = || {
            XMemVirtualAlloc(
                std::ptr::null_mut(),
                3 * PAGE,
                MEM_RESERVE | PAGES_64K,
                0,
                PAGE_READWRITE,
            )
        };
        let (a, b) = (reserve(), reserve());
        assert!(!a.is_null() && !b.is_null());
        let at = |p: *mut c_void, page: usize| p.wrapping_byte_add(page * PAGE);
        assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);

        // The same page at a second address shows the same bytes.
        assert_eq!(
            XMemMapPhysicalPages(at(b, 1), 1, pages[2..].as_ptr()),
            at(b, 1)
        );
        // SAFETY: both pages are mapped read-write.
        unsafe {
            at(a, 2).cast::<u8>().write(7);
            assert_eq!(at(b, 1).cast::<u8>().read(), 7);
            a.cast::<u8>().write(1);
        }
        // Writes into pages (DirectStorage's) show through their views.
        assert!(write_physical(&pages[2..], 1, &[9]));
        // SAFETY: mapped read-write.
        assert_eq!(unsafe { at(b, 1).cast::<u8>().add(1).read() }, 9);

        // Unmapping the middle page keeps its neighbours.
        assert_eq!(
            XMemMapPhysicalPages(at(a, 1), 1, std::ptr::null()),
            at(a, 1)
        );
        assert_eq!(query(at(a, 1)).host.State, MEM_RESERVE);
        assert_eq!(query(a).host.State, MEM_COMMIT);
        assert_eq!(query(at(a, 2)).host.State, MEM_COMMIT);
        // SAFETY: still mapped.
        assert_eq!(unsafe { at(a, 2).cast::<u8>().read() }, 7);

        // A scattered page lands in the hole.
        let addresses = [at(a, 1)];
        assert_eq!(
            XMemMapPhysicalPagesScatter(addresses.as_ptr(), 1, pages.as_ptr()),
            1
        );
        // SAFETY: page 0 is now mapped at both `a` and `a + PAGE`.
        assert_eq!(unsafe { at(a, 1).cast::<u8>().read() }, 1);
        // Page number 0 unmaps.
        assert_eq!(
            XMemMapPhysicalPagesScatter(addresses.as_ptr(), 1, [0usize].as_ptr()),
            1
        );
        assert_eq!(query(at(a, 1)).host.State, MEM_RESERVE);
        // The GPU's page-mapping copy: what `a + 2 pages` shows, at `b`.
        assert!(map_alias(b as u64, at(a, 2) as u64, PAGE as u64));
        // SAFETY: mapped read-write.
        assert_eq!(unsafe { b.cast::<u8>().read() }, 7);
        assert!(map_alias(b as u64, 0, PAGE as u64));
        assert_eq!(query(b).host.State, MEM_RESERVE);
        assert!(!map_alias(b as u64, at(a, 1) as u64, PAGE as u64));
        assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
        assert_eq!(XMemIsToolsMemAvailable(), 0);
    }

    /// A thread that reads a mapped page in place, as the GPU side reads a
    /// texture, never meets the moment in which the runtime has taken the
    /// page's view away to map it again: mapping the same pages at the same
    /// address unmaps the view and maps a new one, and without the lock the
    /// reader faults on a page "reserved, never committed" (the crashes of
    /// runs 71 and 74).
    #[test]
    fn a_read_in_place_never_meets_the_gap_of_a_remapping() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut pages = [0usize; 3];
        let mut n = 3;
        assert_eq!(XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()), 1);
        let a = XMemVirtualAlloc(
            std::ptr::null_mut(),
            3 * PAGE,
            MEM_RESERVE | PAGES_64K,
            0,
            PAGE_READWRITE,
        );
        assert!(!a.is_null());
        assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);
        // SAFETY: mapped read-write.
        unsafe { a.cast::<u8>().write(1) };
        let first = a as usize;
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let reader = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut reads = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let _reading = victory_gpu::title_memory_reading();
                    // SAFETY: the page is mapped whenever no change of
                    // mapping is under way, and none is while `_reading`
                    // is held.
                    assert_eq!(unsafe { (first as *const u8).read_volatile() }, 1);
                    reads += 1;
                }
                reads
            })
        };
        for _ in 0..2000 {
            // The same pages at the same address: the view goes and comes
            // back, with the same bytes.
            assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);
        }
        stop.store(true, Ordering::Relaxed);
        assert!(reader.join().expect("the reader never faulted") > 0);
        assert_eq!(XMemMapPhysicalPages(a, 3, std::ptr::null()), a);
        assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
    }

    /// The pool hands pages out of one section until it is full, so
    /// consecutive pages of an allocation stay consecutive inside a
    /// section. That is what a run of a view needs (`runs`) and what lets
    /// a 4 MiB window be one placed buffer (`victory_gpu::inplace`): with
    /// a section per call, the same window lay in 64 sections and could
    /// not be placed at all. Only a section's last page is followed by the
    /// first page of the next.
    #[test]
    fn the_pool_keeps_pages_consecutive_inside_one_section() {
        let (per, n) = (4usize, 14usize);
        let bytes = per * PAGE;
        let mut pool = Pool {
            current: None,
            per,
            bytes,
            all: Vec::new(),
        };
        // A section of the test's own per pool section: made here rather
        // than by `make_section`, whose census entry is the GPU side's.
        let make = |bytes: usize| {
            // SAFETY: plain section creation; the handle goes with the
            // last `Arc`.
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    PAGE_READWRITE | SEC_COMMIT,
                    (bytes as u64 >> 32) as u32,
                    bytes as u32,
                    std::ptr::null(),
                )
            };
            (!handle.is_null()).then(|| Arc::new(Section(handle)))
        };
        let mut places = Vec::new();
        for _ in 0..n {
            places.push(pool.take(make).expect("a section"));
        }
        // Pages fill a section before the next one is begun.
        let which: Vec<usize> = places
            .iter()
            .map(|(section, _)| {
                pool.all
                    .iter()
                    .position(|s| Arc::ptr_eq(s, section))
                    .expect("a section of the pool")
            })
            .collect();
        assert_eq!(
            which,
            [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3],
            "pages fill one section before the next is begun"
        );
        // And each page's index in its section counts from zero: that is
        // what makes a run of the title's pages a run of the section.
        for (k, (_, index)) in places.iter().enumerate() {
            assert_eq!(*index, k % per, "page {k} is not page {} of its section", k % per);
        }
    }

    #[test]
    fn mapping_no_pages_changes_nothing() {
        let pages = allocate(2);
        let a = XMemVirtualAlloc(
            std::ptr::null_mut(),
            2 * PAGE,
            MEM_RESERVE | PAGES_64K,
            0,
            PAGE_READWRITE,
        );
        assert!(!a.is_null());
        assert_eq!(XMemMapPhysicalPages(a, 2, pages.as_ptr()), a);
        // SAFETY: both pages are mapped read-write.
        unsafe { a.cast::<u8>().write(5) };
        let second = a.wrapping_byte_add(PAGE);

        // A count of 0 at the start of a view, inside it and past it: with
        // pages, without (an unmap), and as the GPU's page-mapping copy.
        for at in [a, second, a.wrapping_byte_add(2 * PAGE)] {
            assert_eq!(XMemMapPhysicalPages(at, 0, pages.as_ptr()), at);
            assert_eq!(XMemMapPhysicalPages(at, 0, std::ptr::null()), at);
            assert!(map_alias(at as u64, a as u64, 0));
            assert!(map_alias(at as u64, 0, 0));
        }

        // The view is still the one view it was.
        let view = physical().views.get(&(a as usize)).map(|v| v.0);
        assert_eq!(view, Some(2 * PAGE));
        assert_eq!(query(a).host.State, MEM_COMMIT);
        assert_eq!(query(second).host.State, MEM_COMMIT);
        // SAFETY: still mapped.
        assert_eq!(unsafe { a.cast::<u8>().read() }, 5);

        // A count of 1 still unmaps that page alone.
        assert_eq!(XMemMapPhysicalPages(second, 1, std::ptr::null()), second);
        assert_eq!(query(second).host.State, MEM_RESERVE);
        assert_eq!(query(a).host.State, MEM_COMMIT);
        assert_eq!(XMemMapPhysicalPages(a, 1, std::ptr::null()), a);
        assert_eq!(XMemFreePhysicalPages(2, pages.as_ptr()), 1);
    }

    /// `n` pages of one new allocation.
    fn allocate(n: usize) -> Vec<usize> {
        let (mut pages, mut given) = (vec![0; n], n);
        assert_eq!(
            XMemAllocatePhysicalPages(0, &mut given, pages.as_mut_ptr()),
            1
        );
        assert_eq!(given, n);
        pages
    }

    /// The bytes of one page, through a view of our own.
    fn page_bytes(page: usize) -> Vec<u8> {
        let slice = physical().pages.get(&page).cloned().expect("known page");
        View::map(&slice, 1).expect("mapped").bytes().to_vec()
    }

    #[test]
    fn runs_group_consecutive_pages_of_one_allocation() {
        let (a, b) = (allocate(3), allocate(1));
        let lengths = |pages: &[usize], offset, len| {
            runs(pages, offset, len).map(|r| r.iter().map(|&(_, n)| n).collect::<Vec<_>>())
        };
        assert_eq!(lengths(&a, 0, 3 * PAGE), Some(vec![3]));
        // Only the pages the bytes reach.
        assert_eq!(lengths(&a, PAGE + 5, 10), Some(vec![1]));
        assert_eq!(lengths(&a, PAGE - 1, 2), Some(vec![2]));
        assert_eq!(lengths(&a, 0, 0), Some(vec![]));
        // Out of order, or across allocations: one run each.
        assert_eq!(
            lengths(&[a[0], a[2], a[1]], 0, 3 * PAGE),
            Some(vec![1, 1, 1])
        );
        assert_eq!(lengths(&[a[1], a[2], b[0]], 0, 3 * PAGE), Some(vec![2, 1]));
        // A slice that follows on in another section starts a run.
        assert_eq!(lengths(&[b[0], a[1]], 0, 2 * PAGE), Some(vec![1, 1]));
        // Too few pages for the bytes, or an unknown one.
        assert_eq!(lengths(&a, 0, 3 * PAGE + 1), None);
        assert_eq!(lengths(&[a[0], 0x10], 0, 2 * PAGE), None);
        assert_eq!(lengths(&a, usize::MAX, 2), None);
        assert_eq!(XMemFreePhysicalPages(3, a.as_ptr()), 1);
        assert_eq!(XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }

    #[test]
    fn writes_cross_runs_and_allocations() {
        let (a, b) = (allocate(2), allocate(1));
        let pages = [a[0], a[1], b[0]];
        let data: Vec<u8> = (0..2 * PAGE + 64).map(|i| (i * 7 % 251) as u8).collect();
        let offset = PAGE - 32;
        // Past the third page: the second run is too short.
        assert!(!write_physical(&pages, offset, &data));
        assert!(write_physical(&pages, offset, &data[..2 * PAGE]));
        let seen: Vec<u8> = pages.iter().flat_map(|&p| page_bytes(p)).collect();
        assert!(seen[..offset].iter().all(|&b| b == 0), "before the offset");
        assert_eq!(seen[offset..offset + 2 * PAGE], data[..2 * PAGE]);
        assert!(seen[offset + 2 * PAGE..].iter().all(|&b| b == 0), "after");
        assert!(
            !write_physical(&[a[0], 0x10], 0, &data[..PAGE + 1]),
            "unknown page"
        );
        assert_eq!(XMemFreePhysicalPages(2, a.as_ptr()), 1);
        assert_eq!(XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }

    /// Pages say where the title has them mapped, byte for byte (after
    /// fork PR #571's test; its runs are whole pages).
    #[test]
    fn pages_say_where_they_are_mapped() {
        let pages = allocate(3);
        let reserve = |n: usize| {
            let at = XMemVirtualAlloc(std::ptr::null_mut(), n * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE);
            assert!(!at.is_null());
            at
        };
        // `b` keeps a page unmapped at either end, so that no run at `b`
        // ever touches one at `a`, wherever the host puts the two.
        let (a, b) = (reserve(3), reserve(4));
        assert!(shown_at(&pages, 0, 3 * PAGE).is_empty(), "mapped nowhere");
        // All three at `a`; the last two at `b`, from its second page on.
        assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);
        let second = b.wrapping_byte_add(PAGE);
        assert_eq!(XMemMapPhysicalPages(second, 2, pages[1..].as_ptr()), second);
        let (a, second) = (a as usize, second as usize);
        let sorted = |mut runs: Vec<(usize, usize)>| {
            runs.sort_unstable();
            runs
        };
        assert_eq!(shown_at(&pages, 0, PAGE), vec![(a, PAGE)]);
        // A request for part of a page names those bytes alone.
        assert_eq!(shown_at(&pages, 0x4000, 0x3000), vec![(a + 0x4000, 0x3000)]);
        // Across two pages, shown at two addresses each: one run at each.
        assert_eq!(
            shown_at(&pages, PAGE + 1, PAGE),
            sorted(vec![(a + PAGE + 1, PAGE), (second + 1, PAGE)])
        );
        // A page unmapped in the middle of a view: the rest still shows.
        let middle = (a + PAGE) as *mut c_void;
        assert_eq!(XMemMapPhysicalPages(middle, 1, std::ptr::null()), middle);
        assert_eq!(
            shown_at(&pages, 0, 3 * PAGE),
            sorted(vec![(a, PAGE), (a + 2 * PAGE, PAGE), (second, 2 * PAGE)])
        );
        // Too few pages for the bytes: nothing (the write fails too).
        assert!(shown_at(&pages, 0, 3 * PAGE + 1).is_empty());
        for (at, n) in [(a, 3), (second, 2)] {
            let at = at as *mut c_void;
            assert_eq!(XMemMapPhysicalPages(at, n, std::ptr::null()), at);
        }
        assert!(shown_at(&pages, 0, 3 * PAGE).is_empty());
        assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
    }

    #[test]
    fn page_windows_cover_one_run_in_place() {
        let (a, b) = (allocate(3), allocate(1));
        let mut window = page_window(&a, PAGE + 3, PAGE).expect("one run");
        assert_eq!(window.bytes().len(), PAGE);
        window.bytes().fill(0x5a);
        drop(window);
        let (second, third) = (page_bytes(a[1]), page_bytes(a[2]));
        assert!(second[..3].iter().all(|&b| b == 0));
        assert!(second[3..].iter().all(|&b| b == 0x5a));
        assert!(third[..3].iter().all(|&b| b == 0x5a));
        assert!(third[3..].iter().all(|&b| b == 0));
        // Several runs, or an unknown page: no window.
        assert!(page_window(&[a[0], b[0]], 0, PAGE + 1).is_none());
        assert!(page_window(&[a[1], a[0]], 0, PAGE + 1).is_none());
        assert!(page_window(&[0x10], 0, 1).is_none());
        // One page of several is still one run.
        assert!(page_window(&[a[0], b[0]], 0, PAGE).is_some());
        assert_eq!(XMemFreePhysicalPages(3, a.as_ptr()), 1);
        assert_eq!(XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }
}
