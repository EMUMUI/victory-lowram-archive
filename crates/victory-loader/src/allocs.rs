//! A record of where the title's memory came from, so that a crash can say
//! which call made the address it died on.
//!
//! A dump of the faulting thread says what the registers held and what they
//! pointed at, but not who handed out that address - and without symbols for
//! the title, the offset it died at says nothing about which of our calls
//! created the structure it was walking. This keeps the ranges we hand out
//! with the call that handed them out, and the crash report asks it about
//! every register.
//!
//! Cheap on purpose: one push per call that maps or allocates a range, a
//! lock that is taken for the length of that push, and a cap so a title that
//! allocates millions of pages cannot grow it without bound (the oldest go
//! first, and the record says how many went).
//!
//! `VICTORY_MEMLOG=0` turns it off; it costs a few microseconds a call.

use std::sync::Mutex;

/// The most ranges kept. A title asks for millions of pages; a crash report
/// only ever asks about a handful of addresses, and the ones near the end
/// are the ones a crash is in.
const MOST: usize = 200_000;

/// One range we handed out.
#[derive(Clone, Copy)]
pub struct Range {
    pub start: usize,
    pub end: usize,
    /// The call that made it, e.g. `"XMemMapPhysicalPages"`.
    pub what: &'static str,
    /// What the range was handed over as, when that is known: `"buffer"`,
    /// `"texture"`, `"text"`... A title that walks a range as an array of
    /// pointers is walking a range we said was something else, and this is
    /// what says so.
    pub used_as: &'static str,
    /// When, in microseconds since the first call: later is more recent.
    pub at: u64,
}

static RANGES: Mutex<Vec<Range>> = Mutex::new(Vec::new());
static DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MEMLOG").is_none_or(|v| v != "0"))
}

fn now_us() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// Notes that `what` handed out `start .. start + len`.
pub fn note(start: usize, len: usize, what: &'static str) {
    note_as(start, len, what, "");
}

/// [`note`], with what the range was handed over as (`"buffer"`,
/// `"texture"`, `"indices"`...): a crash report then says not only who made
/// the range but what it was said to be, which is what tells a range the
/// title walks wrongly from one it was given wrongly.
pub fn note_as(start: usize, len: usize, what: &'static str, used_as: &'static str) {
    if !on() || len == 0 {
        return;
    }
    let mut ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    if ranges.len() >= MOST {
        // The oldest quarter goes: a crash is in what was handed out last.
        let drop = MOST / 4;
        ranges.drain(..drop);
        DROPPED.fetch_add(drop as u64, std::sync::atomic::Ordering::Relaxed);
    }
    ranges.push(Range {
        start,
        end: start.saturating_add(len),
        what,
        used_as,
        at: now_us(),
    });
}

/// The range containing `address`, if one was noted.
pub fn lookup(address: usize) -> Option<Range> {
    let ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    // The most recent match wins: a range remapped later is the one that
    // was there when the fault happened.
    ranges
        .iter()
        .rev()
        .find(|r| address >= r.start && address < r.end)
        .copied()
}

/// Writes one more line for a crash report: the 16 bytes at `address`, and
/// the value read there as a pointer, resolved through [`describe`]. A
/// structure walked wrongly usually holds the bad pointer in a field, and
/// this says which field and where that field's value came from.
pub fn explain_field(address: usize, label: &str) -> Option<String> {
    if address < 0x10000 {
        return None;
    }
    // SAFETY: the caller passes an address inside a range it has reason to
    // think readable; a fault here would be inside the crash handler, so the
    // read is guarded by a query first.
    let readable = unsafe {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery,
        };
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let n = VirtualQuery(address as *const _, &mut info, std::mem::size_of_val(&info));
        n != 0 && info.State == MEM_COMMIT && info.Protect & 0x100 == 0
    };
    if !readable {
        return None;
    }
    // SAFETY: committed and not PAGE_GUARD.
    let value = unsafe { (address as *const u64).read_unaligned() };
    Some(format!(
        "    field {label} at {address:#x} holds {value:#x} [{}]",
        describe(value as usize)
    ))
}

/// The three pointers the crash walk follows: `rdi -> +8 -> +0x10` with the
/// count at `+0x18`. Returns one line per link that is readable, so a crash
/// report says which link broke.
pub fn walk_chain(base: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = base;
    for (step, (offset, label)) in [(0x8usize, "+8"), (0x10, "+0x10"), (0x10, "+0x10 (again)")]
        .into_iter()
        .enumerate()
    {
        let Some(line) = explain_field(at + offset, label) else {
            out.push(format!("    chain step {step}: {:#x} + {offset:#x} not readable", at));
            break;
        };
        out.push(line);
        // Follow the pointer it holds.
        let readable = at + offset;
        // SAFETY: `explain_field` read it, so it is committed.
        let next = unsafe { (readable as *const u64).read_unaligned() } as usize;
        if next < 0x10000 {
            out.push(format!("    chain step {step}: the pointer there is {next:#x}, not an address"));
            break;
        }
        at = next;
    }
    out
}

/// The `count` ranges handed out closest before `address`, most recent
/// first: what a crash needs when the address it died on was never noted
/// (the structure was inside a range, not at its start).
pub fn before(address: usize, count: usize) -> Vec<Range> {
    let ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    ranges
        .iter()
        .rev()
        .filter(|r| r.start <= address)
        .take(count)
        .copied()
        .collect()
}

/// How many ranges are kept, and how many were dropped for room.
pub fn census() -> (usize, u64) {
    let ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    (ranges.len(), DROPPED.load(std::sync::atomic::Ordering::Relaxed))
}

/// One line for a crash report: the range `address` is in, or the nearest
/// ranges before it.
pub fn describe(address: usize) -> String {
    if let Some(r) = lookup(address) {
        return format!(
            "in {} {:#x}+{:#x}{} (handed out {} us in)",
            r.what,
            r.start,
            r.end - r.start,
            if r.used_as.is_empty() {
                String::new()
            } else {
                format!(" as {}", r.used_as)
            },
            r.at
        );
    }
    let near = before(address, 2);
    if near.is_empty() {
        return "no range of ours noted".to_owned();
    }
    let said: Vec<String> = near
        .iter()
        .map(|r| format!("{} {:#x}+{:#x} at {} us", r.what, r.start, r.end - r.start, r.at))
        .collect();
    format!("not in a noted range; the nearest before it: {}", said.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A range answers for the addresses inside it and not for those
    /// outside, and a later range over the same address wins.
    #[test]
    fn a_range_answers_for_what_is_inside_it() {
        note(0x1000_0000, 0x1000, "first");
        assert_eq!(lookup(0x1000_0000).map(|r| r.what), Some("first"));
        assert_eq!(lookup(0x1000_0fff).map(|r| r.what), Some("first"));
        assert!(lookup(0x1000_1000).is_none(), "the end is not inside");
        note(0x1000_0000, 0x1000, "second");
        assert_eq!(lookup(0x1000_0800).map(|r| r.what), Some("second"), "the later one wins");
        assert!(describe(0x1000_0800).contains("second"));
    }

    /// A range says what it was handed over as, which is what tells a range
    /// the title walks wrongly from one it was given wrongly.
    #[test]
    fn a_range_says_what_it_was_handed_over_as() {
        note_as(0x3000_0000, 0x1000, "XMemMapPhysicalPages", "buffer");
        let said = describe(0x3000_0100);
        assert!(said.contains("as buffer"), "{said}");
        assert!(said.contains("XMemMapPhysicalPages"), "{said}");
    }

    /// `before` gives the nearest ranges ahead of an address, most recent
    /// first, for an address that is not inside any.
    #[test]
    fn before_gives_what_was_handed_out_closest_before() {
        note(0x2000_0000, 0x100, "a");
        note(0x2000_1000, 0x100, "b");
        let near = before(0x2000_3000, 2);
        assert_eq!(near.len(), 2);
        assert_eq!(near[0].what, "b");
        assert_eq!(near[1].what, "a");
        assert!(describe(0x2000_3000).contains("nearest"));
    }
}