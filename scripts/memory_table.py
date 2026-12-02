"""Turn one run's memory maps into a table: who holds what, when.

The map line lists nine categories, each as "<committed> MB (<resident> MB in
memory)". This prints them by timestamp so a run can be read as a sequence
instead of a pile of log lines - which is what "who was doing what when" needs.

    python scripts/memory_table.py <run-stamp> [--resident]

Run stamps look like 20261130-212116 (see scripts\\logs\\run-<stamp>).
"""
import glob
import io
import re
import sys

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

# The order the line prints them in, and short names for a narrow table.
CATS = [
    ("the title's heaps", "heaps"),
    ("views of the title's pages", "views"),
    ("the title's page pool", "pool"),
    ("process heap segments", "pheap"),
    ("windows of title memory", "windows"),
    ("write-combined", "wc"),
    ("other private allocations of 1 MB", "priv1M"),
    ("other private allocations under 1 MB", "priv<1M"),
    ("files and other mappings", "files"),
    ("programs and libraries", "libs"),
]

PAT = re.compile(r"([\d,]+) MB \((\s*[\d,]+) MB in memory\)")


def parse(line):
    """[(category, committed, resident)] in the line's own order."""
    out = []
    body = line.split("memory map (", 1)[1]
    # Split on the category boundaries: each category's name precedes its two
    # numbers, so walk the known names and take the numbers that follow.
    hits = []
    for name, short in CATS:
        at = body.find(name)
        if at >= 0:
            hits.append((at, short))
    hits.sort()
    for i, (at, short) in enumerate(hits):
        end = hits[i + 1][0] if i + 1 < len(hits) else len(body)
        seg = body[at:end]
        m = PAT.search(seg)
        if m:
            out.append((short, int(m.group(1).replace(",", "")), int(m.group(2).replace(",", ""))))
    return out


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    run = sys.argv[1]
    resident = "--resident" in sys.argv
    which = 2 if resident else 1
    files = glob.glob(rf"E:\victory-fork\scripts\logs\run-{run}\devlog\*.log")
    rows = []
    for f in files:
        with open(f, encoding="utf-8", errors="replace") as fh:
            for line in fh:
                if "memory map (" not in line:
                    continue
                ts = line.split()[0][11:19]
                cats = parse(line)
                if cats:
                    rows.append((ts, cats))
    if not rows:
        print(f"no maps in run-{run}")
        return
    order = [s for _, s in CATS]
    head = "时刻    " + "".join(f"{s:>9}" for s in order) + "      合计"
    print(f"run-{run}  ({len(rows)} 张地图,{'驻留' if resident else '提交'} MB)")
    print(head)
    print("-" * len(head))
    for ts, cats in rows:
        got = {s: v[which] for s, _, v in ((s, 0, (s, c, r)) for s, c, r in cats)}
        line = f"{ts}  " + "".join(f"{got.get(s, 0):>9}" for s in order)
        line += f"{sum(got.values()):>10}"
        print(line)
    first, last = rows[0][1], rows[-1][1]
    d0 = {s: (c, r) for s, c, r in first}
    d1 = {s: (c, r) for s, c, r in last}
    print()
    print(f"{'变化':<8}" + "".join(f"{s:>9}" for s in order) + "      合计")
    deltas = []
    for s in order:
        a = d0.get(s, (0, 0))
        b = d1.get(s, (0, 0))
        a = a[which] if len(a) > which else 0
        b = b[which] if len(b) > which else 0
        deltas.append(b - a)
    print(f"{'':<8}" + "".join(f"{d:>+9}" for d in deltas) + f"{sum(deltas):>+10}")


if __name__ == "__main__":
    main()
