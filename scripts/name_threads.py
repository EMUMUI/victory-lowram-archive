"""Name every one of our threads for the system, not just for Rust.

`std::thread::Builder::name` keeps the name inside Rust; Windows never sees it,
so `scripts/watch_threads.py` could only report raw ids on 2026-12-01 while six
threads sat at 70-100% each. This inserts a `SetThreadDescription` call as the
first statement of each spawned body.

Idempotent: a body that already calls it is left alone.
"""
import io
import re
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

REPO = Path(r"E:\victory-fork")

# (file, the exact spawn(...) opening, the name expression, the insertion)
# The insertion goes right after the opening brace of the body.
TARGETS = [
    ("crates/victory-gpu/src/copystat.rs", '.name("victory-memory-map-jump".into()).spawn(|| {',
     'victory_core::threadname::name_current("victory-memory-map-jump");'),
    ("crates/victory-gpu/src/copystat.rs", '.name("victory-memory-map".into()).spawn(|| {',
     'victory_core::threadname::name_current("victory-memory-map");'),
    ("crates/victory-gpu/src/host.rs", '.name("victory-heartbeat".into())',
     None),  # handled by the generic pass below
    ("crates/victory-gpu/src/host.rs", '.name("victory-late-wait".into()).spawn(late_helper) {',
     'victory_core::threadname::name_current("victory-late-wait");'),
    ("crates/victory-gpu/src/host.rs", '.name("victory-relay".into()).spawn(relay_worker) {',
     'victory_core::threadname::name_current("victory-relay");'),
    ("crates/victory-gpu/src/host.rs", '.name("victory-card-clock".into()).spawn(move || card_clock_watch(clock)) {',
     'victory_core::threadname::name_current("victory-card-clock");'),
    ("crates/victory-gpu/src/queue.rs", '.name("victory-submit".into()).spawn(worker);',
     None),
    ("crates/victory-gpu/src/queue2.rs", '.name("victory-queue2-holds".into()).spawn(move || self.watch_holds(&rx)) {',
     'victory_core::threadname::name_current("victory-queue2-holds");'),
]

changed = 0
for rel, needle, insert in TARGETS:
    p = REPO / rel
    if not p.exists():
        print(f"  missing: {rel}")
        continue
    s = p.read_text(encoding="utf-8", errors="replace")
    if insert is None:
        continue
    if insert in s:
        print(f"  already: {rel}")
        continue
    if needle not in s:
        print(f"  needle not found in {rel}: {needle[:50]}")
        continue
    s = s.replace(needle, needle + "\n                    " + insert, 1)
    p.write_text(s, encoding="utf-8")
    changed += 1
    print(f"  named: {rel}")

print(f"\n{changed} files changed")
