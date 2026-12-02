import re

p = 'crates/victory-loader/src/thunks.rs'
s = open(p, encoding='utf-8', errors='replace').read()

# 1. the record gains the thread it was made on
old = '''#[derive(Clone, Copy)]
pub struct Call {
    pub symbol: &'static str,
    pub at: u64,
}'''
new = '''#[derive(Clone, Copy)]
pub struct Call {
    pub symbol: &'static str,
    pub at: u64,
    /// The thread it was made on. Without this the log is one stream for the
    /// whole process, and a report of "the last calls" is dominated by
    /// whichever thread calls most often (the audio thread polls every 10 ms),
    /// so it says nothing about the thread that actually stopped presenting.
    /// 2026-12-02: that is exactly what the hang at the world load needed.
    pub thread: u32,
}'''
assert old in s
s = s.replace(old, new, 1)

# 2. note the thread
old = '''    calls.push_back(Call {
        symbol: site.symbol.as_str(),
        at,
    });'''
new = '''    // SAFETY: a plain query.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    calls.push_back(Call {
        symbol: site.symbol.as_str(),
        at,
        thread,
    });'''
assert old in s
s = s.replace(old, new, 1)

# 3. a per-thread view, and the old one keeps working
old = '''    let skip = calls.len().saturating_sub(count);
    calls
        .iter()
        .skip(skip)
        .map(|c| format!("    {} us {}", c.at, c.symbol))
        .collect()
}'''
new = '''    let skip = calls.len().saturating_sub(count);
    calls
        .iter()
        .skip(skip)
        .map(|c| format!("    {} us [thr {}] {}", c.at, c.thread, c.symbol))
        .collect()
}

/// The last `each` calls of every thread that called anything, the thread that
/// called most recently first: what each thread was asking for when the
/// process stopped making progress.
///
/// Why not [`describe_recent`]: that shows one stream for the whole process, so
/// a thread polling every ten milliseconds fills it and the thread that stopped
/// presenting never appears (measured 2026-12-02: 30 of the last 30 calls were
/// the audio thread's, in 140 ms, while nothing was drawing).
pub fn describe_by_thread(each: usize) -> Vec<String> {
    let Ok(calls) = CALLS.try_lock() else {
        return vec!["    (the call log is held by the thread that faulted)".to_owned()];
    };
    // The last call of each thread, newest first, gives the order to print in.
    let mut order: Vec<(u32, u64)> = Vec::new();
    for c in calls.iter().rev() {
        if !order.iter().any(|(t, _)| *t == c.thread) {
            order.push((c.thread, c.at));
        }
    }
    let mut out: Vec<String> = Vec::new();
    for (thread, last) in order {
        let mine: Vec<&Call> = calls.iter().filter(|c| c.thread == thread).collect();
        let first = mine.first().map(|c| c.at).unwrap_or(last);
        out.push(format!(
            "  thread {thread}: {} calls, last {} us (span {} ms), the last {each} of them:",
            mine.len(),
            last,
            last.saturating_sub(first) / 1000
        ));
        let skip = mine.len().saturating_sub(each);
        for c in mine.iter().skip(skip) {
            out.push(format!("    {} us {}", c.at, c.symbol));
        }
    }
    out
}'''
assert old in s
s = s.replace(old, new, 1)

open(p, 'w', encoding='utf-8', errors='replace').write(s)
print('thunks patched')

# 4. the crash report uses it
p2 = 'crates/victory-loader/src/crash.rs'
t = open(p2, encoding='utf-8', errors='replace').read()
old = '''    let shown = crate::thunks::describe_recent(80);'''
new = '''    let shown = crate::thunks::describe_by_thread(12);'''
assert old in t
t = t.replace(old, new, 1)
open(p2, 'w', encoding='utf-8', errors='replace').write(t)
print('crash patched')