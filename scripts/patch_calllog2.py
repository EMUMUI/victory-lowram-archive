import re

p = 'crates/victory-loader/src/thunks.rs'
s = open(p, encoding='utf-8', errors='replace').read()

# 1. the record gains the thread
old = '''#[derive(Clone, Copy)]
pub struct Call {
    pub symbol: &'static str,
    pub at: u64,
}'''
new = '''#[derive(Clone, Copy)]
pub struct Call {
    pub symbol: &'static str,
    pub at: u64,
    /// The thread it was made on. Without it the log is one stream for the
    /// whole process and says nothing about the thread that stopped
    /// presenting: the audio thread alone made 4,096 calls in 1.9 s and filled
    /// the whole ring (measured 2026-12-02).
    pub thread: u32,
}'''
assert old in s, 'Call'
s = s.replace(old, new, 1)

# 2. a bigger ring, so several threads keep a history at once
old = 'const MOST_CALLS: usize = 4096;'
new = '''/// The most calls kept, all threads together. Larger than it was (4,096) so
/// that a chatty thread - the audio one polls every 10 ms - cannot push every
/// other thread's history out of it.
const MOST_CALLS: usize = 65536;'''
assert old in s, 'MOST_CALLS'
s = s.replace(old, new, 1)

# 3. note the thread
old = '''    calls.push_back(Call {
        symbol: site.symbol.as_str(),
        at,
    });'''
new = '''    // SAFETY: a plain query, no pointers.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    calls.push_back(Call {
        symbol: site.symbol.as_str(),
        at,
        thread,
    });'''
assert old in s, 'push_back'
s = s.replace(old, new, 1)

# 4. a per-thread view; describe_recent is left exactly as it was
anchor = '/// How many calls have been noted, and how many hang on to the log right'
assert anchor in s, 'anchor'
addition = '''/// The last `each` calls of every thread that is in the log, the thread that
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

'''
s = s.replace(anchor, addition + anchor, 1)

open(p, 'w', encoding='utf-8', errors='replace').write(s)
print('thunks patched')

# 5. the crash report asks for the per-thread view
p2 = 'crates/victory-loader/src/crash.rs'
t = open(p2, encoding='utf-8', errors='replace').read()
old = '''    let shown = crate::thunks::describe_recent(80);'''
new = '''    let shown = crate::thunks::describe_by_thread(12);'''
assert old in t, 'crash call'
t = t.replace(old, new, 1)
open(p2, 'w', encoding='utf-8', errors='replace').write(t)
print('crash patched')