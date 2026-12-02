//! A walk of the whole address space, finer than `copystat::log_memory_map`,
//! taken at the moment the working set reaches a new high.
//!
//! `log_memory_map` groups the space into ten kinds, asks about one page in
//! sixteen to say what is resident, and runs on a timer. That is enough to see
//! the shape of a run, and not enough to say where a run's 6 to 8 GB went: the
//! kinds are wide (all private memory at host addresses is one of them), and
//! the last and largest climb of a run - the working set going from 12 to
//! 14.5 GB in the last fifteen seconds - happens after the last timed walk has
//! already been taken.
//!
//! This walk keeps every region the system reports and groups it by what is
//! asked here and nowhere else: the type of allocation, whether it lies at a
//! console address or a host one, the protection it was made with, and the
//! size it was made at - the last because a size names its owner (a title heap
//! is 0xfd0000, a window of title memory is 4 MiB, a pipeline snapshot is a
//! title heap's size to the byte). And, beside the committed bytes, the
//! resident bytes: every 64 KB of every committed region is asked of the
//! system, so the lines say what the working set at its peak was actually made
//! of and not only what the process had committed.
//!
//! Taken at a peak on purpose. A sampler of the walk's own reads the working
//! set every [`SAMPLE_MS`] and starts a walk each time it reaches a new high by
//! a margin, so the last walk of a run is within a sample of the peak - and it
//! keeps sampling while the frame loop is stopped, which a present-driven
//! trigger cannot (measured: run `guard-20261202-014621` spent its last 30 s
//! in a pipeline build with the working set climbing 8.7 to 14.5 GB and not one
//! `frame()` between, so every frame-driven walk missed the peak). On by
//! default in diagnostics builds; `VICTORY_RSS_MAP=0` leaves the walks out.

use std::mem::size_of_val;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// The highest working set seen, MB: a walk is taken when this rises by
/// [`STEP_MB`] (or more), so the walks follow the climb and the last one sits
/// at its top.
static PEAK_WS_MB: AtomicU64 = AtomicU64::new(0);
/// One walk at a time.
static WALKING: AtomicBool = AtomicBool::new(false);
/// How much higher the working set must reach to start another walk, MB.
const STEP_MB: u64 = 128;
/// How often the sampler reads the working set, ms.
const SAMPLE_MS: u64 = 200;
/// One page asked about stands for this much, when the resident bytes are
/// counted. The same page in sixteen `log_memory_map` uses; kept coarser here
/// because this walk asks about the whole space and has to finish fast.
const ASK_STEP: usize = 64 << 10;

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RSS_MAP").is_none_or(|v| v != "0"))
}

/// Starts the sampler on the first frame and records that frame's reading.
/// Called from `framelog::frame`, once a frame - but the walks are taken by a
/// thread of their own, so they keep coming while the frame loop is stopped.
pub(crate) fn note(ws_mb: u64, private_mb: u64) {
    if !on() {
        return;
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let sampler = std::thread::Builder::new().name("victory-rss-sampler".into()).spawn(|| {
            crate::threadname::name_current("victory-rss-sampler");
            loop {
                let (private, ws) = process_mb();
                maybe_walk(ws, private);
                std::thread::sleep(std::time::Duration::from_millis(SAMPLE_MS));
            }
        });
        let _ = sampler;
    });
    maybe_walk(ws_mb, private_mb);
}

/// Starts a walk on a thread of its own when the working set is at a new high
/// by a margin. Cheap when it is not: one atomic read and a compare.
fn maybe_walk(ws_mb: u64, private_mb: u64) {
    let peak = PEAK_WS_MB.load(Relaxed);
    if ws_mb < peak.saturating_add(STEP_MB) {
        return;
    }
    // Only the caller that takes the peak from where it stood starts a walk;
    // the rest find it already higher and return above.
    if PEAK_WS_MB.compare_exchange(peak, ws_mb, Relaxed, Relaxed).is_err() {
        return;
    }
    if WALKING.swap(true, Relaxed) {
        return;
    }
    let label = format!("peak: working set {ws_mb} MB, private {private_mb} MB");
    let walk = std::thread::Builder::new().name("victory-rss-peak".into()).spawn(move || {
        crate::threadname::name_current("victory-rss-peak");
        walk(&label);
        WALKING.store(false, Relaxed);
    });
    if walk.is_err() {
        WALKING.store(false, Relaxed);
    }
}

/// The bytes of one group of regions, committed and resident, and their shape.
#[derive(Clone, Copy, Default)]
struct Group {
    bytes: u64,
    resident: u64,
    regions: u64,
    /// The largest single region here.
    biggest: u64,
    /// The regions of 1 MB and more, and their bytes: the small ones are
    /// counted but not named one by one.
    big_regions: u64,
    big_bytes: u64,
}

/// What one type of allocation is called in the lines below.
const TYPES: [&str; 3] = ["private", "mapped", "image"];

/// One region of the address space, as `VirtualQuery` reported it.
struct Region {
    alloc: usize,
    base: usize,
    size: usize,
    commit: bool,
    kind: u32,
    protect: u32,
    /// Bytes of it in physical memory, from the 64 KB sample.
    resident: u64,
}

/// Asks which of the pages in `asked` (address, answer) are in physical memory
/// and adds the bytes each stands for (index, bytes) to `resident[index]`.
fn in_memory(
    asked: &mut Vec<[usize; 2]>,
    stands: &mut Vec<(usize, u64)>,
    resident: &mut std::collections::HashMap<usize, u64>,
) {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if asked.is_empty() {
        return;
    }
    // SAFETY: our own process; `asked` holds that many entries of two words
    // each, as the call fills them in.
    let ok = unsafe {
        K32QueryWorkingSetEx(GetCurrentProcess(), asked.as_mut_ptr().cast(), (asked.len() * 16) as u32)
    } != 0;
    if ok {
        for (a, &(index, bytes)) in asked.iter().zip(stands.iter()) {
            // Bit 0 of the answer: the page is in the process's memory.
            if a[1] & 1 != 0 {
                *resident.entry(index).or_default() += bytes;
            }
        }
    }
    asked.clear();
    stands.clear();
}

/// Walks the whole address space and logs it grouped every way that names an
/// owner: by type and address half, by protection, and by the size each block
/// was made at.
fn walk(label: &str) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_FREE, MEM_IMAGE, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery,
    };
    /// A console address lies below this, a host address at or above it.
    const HOST: usize = 1 << 40;
    let started = std::time::Instant::now();
    let mut regions: Vec<Region> = Vec::with_capacity(1 << 17);
    let mut reserved: u64 = 0;
    let mut at = 0usize;
    loop {
        // SAFETY: plain data the call fills in.
        let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        if unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } == 0 {
            break;
        }
        if m.State != MEM_FREE {
            let commit = m.State == MEM_COMMIT;
            if !commit {
                reserved += m.RegionSize as u64;
            }
            regions.push(Region {
                alloc: m.AllocationBase as usize,
                base: m.BaseAddress as usize,
                size: m.RegionSize,
                commit,
                kind: m.Type,
                protect: m.Protect,
                resident: 0,
            });
        }
        let next = (m.BaseAddress as usize).saturating_add(m.RegionSize);
        if next <= at {
            break;
        }
        at = next;
    }
    // The whole size of each allocation, reserved tail included: a heap is
    // committed in pieces but made at one size, and that size is its name.
    let mut whole: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for r in &regions {
        *whole.entry(r.alloc).or_default() += r.size;
    }
    // The resident bytes of every committed region, from one page in a run of
    // them, batched.
    let mut resident_of: std::collections::HashMap<usize, u64> = std::collections::HashMap::new();
    {
        let mut asked: Vec<[usize; 2]> = Vec::with_capacity(4096);
        let mut stands: Vec<(usize, u64)> = Vec::with_capacity(4096);
        for (i, r) in regions.iter().enumerate().filter(|(_, r)| r.commit) {
            let mut offset = 0;
            while offset < r.size {
                asked.push([r.base + offset, 0]);
                stands.push((i, ASK_STEP.min(r.size - offset) as u64));
                if asked.len() == 4096 {
                    in_memory(&mut asked, &mut stands, &mut resident_of);
                }
                offset += ASK_STEP;
            }
        }
        in_memory(&mut asked, &mut stands, &mut resident_of);
    }
    for (i, r) in regions.iter_mut().enumerate() {
        r.resident = resident_of.get(&i).copied().unwrap_or(0);
    }
    // By type and address half.
    let mut groups = [[Group::default(); 2]; 3];
    // By protection, private at host addresses only: what the 6-8 GB of
    // private memory is allowed to be (written, executed, read, neither).
    let mut by_protect: std::collections::HashMap<&'static str, Group> = std::collections::HashMap::new();
    // Private memory by the size it was made at, log2 bytes, console and host.
    let mut sizes = [[0u64; 40]; 2];
    let mut counts = [[0u64; 40]; 2];
    // The largest private blocks at host addresses, to name one by one.
    let mut big_host: Vec<(usize, usize, u32)> = Vec::new();
    let mut write_combined = Group::default();
    for r in regions.iter().filter(|r| r.commit) {
        let which = if r.kind == MEM_IMAGE {
            2
        } else if r.kind == MEM_MAPPED {
            1
        } else {
            0
        };
        let half = if r.alloc < HOST { 0 } else { 1 };
        let made = whole.get(&r.alloc).copied().unwrap_or(r.size);
        let add = |g: &mut Group| {
            g.bytes += r.size as u64;
            g.resident += r.resident;
            g.regions += 1;
            g.biggest = g.biggest.max(r.size as u64);
            if r.size >= 1 << 20 {
                g.big_regions += 1;
                g.big_bytes += r.size as u64;
            }
        };
        add(&mut groups[which][half]);
        if r.protect & windows_sys::Win32::System::Memory::PAGE_WRITECOMBINE != 0 {
            add(&mut write_combined);
        }
        if which == 0 {
            let slot = (usize::BITS - 1 - made.max(1).leading_zeros()) as usize;
            let slot = slot.min(39);
            sizes[half][slot] += r.size as u64;
            counts[half][slot] += 1;
            if half == 1 {
                add(by_protect.entry(protect_name(r.protect)).or_default());
                if made >= 16 << 20 {
                    big_host.push((r.base, made, r.protect));
                }
            }
        }
    }
    big_host.sort_by_key(|b| std::cmp::Reverse(b.1));

    let committed: u64 = groups.iter().flatten().map(|g| g.bytes).sum();
    let resident: u64 = groups.iter().flatten().map(|g| g.resident).sum();
    let (private_mb, ws_mb) = process_mb();
    tracing::info!(
        "rss map ({label}; {} regions, {} ms): {} MB committed, {} MB resident, {} MB reserved and \
         never committed; {} MB private, working set {} MB",
        regions.len(),
        started.elapsed().as_millis(),
        committed >> 20,
        resident >> 20,
        reserved >> 20,
        private_mb,
        ws_mb,
    );
    // What each type is, at each half, committed and resident.
    let mut text: Vec<String> = Vec::new();
    for (which, type_names) in TYPES.iter().enumerate() {
        for (half, name) in ["console addresses", "host addresses"].iter().enumerate() {
            let g = &groups[which][half];
            if g.bytes == 0 {
                continue;
            }
            text.push(format!(
                "{type_names}, {name}: {} MB committed ({} resident) in {} regions ({} of 1 MB and more: {} MB; the largest {} MB)",
                g.bytes >> 20,
                g.resident >> 20,
                g.regions,
                g.big_regions,
                g.big_bytes >> 20,
                g.biggest >> 20,
            ));
        }
    }
    if write_combined.bytes > 0 {
        text.push(format!(
            "write-combined, either half: {} MB committed ({} resident) in {} regions (the largest {} MB)",
            write_combined.bytes >> 20,
            write_combined.resident >> 20,
            write_combined.regions,
            write_combined.biggest >> 20,
        ));
    }
    tracing::info!("rss map, by type and half: {}", text.join("; "));
    // The protection private host memory was given: the one group wide enough
    // to be hiding the unexplained gigabytes.
    let mut by_protect: Vec<(&'static str, Group)> = by_protect.into_iter().collect();
    by_protect.sort_by_key(|p| std::cmp::Reverse(p.1.resident));
    let text: Vec<String> = by_protect
        .iter()
        .map(|(name, g)| {
            format!(
                "{name}: {} MB committed ({} resident) in {} regions (the largest {} MB)",
                g.bytes >> 20,
                g.resident >> 20,
                g.regions,
                g.biggest >> 20,
            )
        })
        .collect();
    tracing::info!("rss map, private memory at host addresses by protection: {}", text.join("; "));
    // Private memory by the size it was made at: the sizes name the owners.
    for (half, name) in ["console addresses", "host addresses"].iter().enumerate() {
        let mut text: Vec<String> = Vec::new();
        for slot in 0..40 {
            if counts[half][slot] == 0 {
                continue;
            }
            text.push(format!("2^{slot} B: {} MB in {}", sizes[half][slot] >> 20, counts[half][slot]));
        }
        if !text.is_empty() {
            tracing::info!("rss map, private memory at {name} by the size it was made at: {}", text.join("; "));
        }
    }
    // The largest private blocks at host addresses, one by one, so a block
    // that should not be there can be pointed at.
    let text: Vec<String> = big_host
        .iter()
        .take(15)
        .map(|&(base, made, protect)| format!("{base:#x} {} MB {}", made >> 20, protect_name(protect)))
        .collect();
    tracing::info!(
        "rss map, the {} largest private blocks at host addresses of {} (made at 16 MB and more): {}",
        text.len(),
        big_host.len(),
        text.join("; "),
    );
}

/// This process's private bytes and working set, MiB.
fn process_mb() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain data the call fills in.
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = size_of_val(&c) as u32;
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (c.PagefileUsage as u64 >> 20, c.WorkingSetSize as u64 >> 20)
}

/// A protection attribute in a few words: the low byte says what the pages
/// are, and the flags on top say what else.
fn protect_name(protect: u32) -> &'static str {
    use windows_sys::Win32::System::Memory::*;
    let base = match protect & 0xff {
        PAGE_NOACCESS => "no access",
        PAGE_READONLY => "read",
        PAGE_READWRITE => "read/write",
        PAGE_WRITECOPY => "copy-on-write",
        PAGE_EXECUTE => "execute",
        PAGE_EXECUTE_READ => "execute/read",
        PAGE_EXECUTE_READWRITE => "execute/read/write",
        PAGE_EXECUTE_WRITECOPY => "execute/copy-on-write",
        _ => "other",
    };
    if protect & PAGE_GUARD != 0 {
        "read/write, guard"
    } else if protect & PAGE_WRITECOMBINE != 0 {
        "write-combined"
    } else {
        base
    }
}
