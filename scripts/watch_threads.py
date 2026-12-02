"""Which threads of one process are burning the CPU, sampled once a second.

Why: on 2026-12-01 the report was "CPU sits at 100% while the GPU idles at
40% or less". victory's own frame log splits a frame into names (present,
submit, preparing, copies, recording) but not into *threads*, and the burst
where it hurts is not the steady state. This walks the process's threads and
diffs their kernel+user CPU time against the wall clock, so the answer is a
share per thread and a name where Windows knows one.

    python scripts/watch_threads.py --name victory --ms 1000

Columns per sample, MB/s style - all as a percentage of one core:

    total   whole process, all threads
    busiest the largest single thread, with its start address
    n       threads alive

The thread's start address is what identifies it without symbols: victory names
its threads (`victory-heartbeat`, `victory-memory-map`, ...) but Windows only
exposes the name through a debugger, so the address is the handle. Run twice and
the same address is the same thread.

Needs PROCESS_QUERY_INFORMATION (not LIMITED), which an elevated shell has.
"""
import argparse
import ctypes
import ctypes.wintypes as wt
import io
import os
import sys
import time

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

TH32CS_SNAPTHREAD = 0x00000004
PROCESS_QUERY_INFORMATION = 0x0400
THREAD_QUERY_INFORMATION = 0x0040
THREAD_QUERY_LIMITED_INFORMATION = 0x0800

# `GetThreadDescription` (Windows 10 1607+) is what victory's
# `std::thread::Builder::name` ends up setting, so a tid can be given a name
# instead of a number. Without it the answer to "which thread is burning a
# core" is "the one at 0x...", which is useless across builds.
try:
    _get_desc = kernel32.GetThreadDescription
    _get_desc.restype = ctypes.c_long
    _get_desc.argtypes = [wt.HANDLE, ctypes.POINTER(ctypes.c_wchar_p)]
    _LocalFree = kernel32.LocalFree
    _LocalFree.restype = ctypes.c_void_p
    _LocalFree.argtypes = [ctypes.c_void_p]
    HAVE_DESC = True
except AttributeError:
    HAVE_DESC = False


def thread_name(handle):
    """The thread's description, or '' if it has none."""
    if not HAVE_DESC:
        return ""
    out = ctypes.c_wchar_p()
    hr = _get_desc(handle, ctypes.byref(out))
    if hr != 0 or not out.value:
        return ""
    name = out.value
    _LocalFree(ctypes.cast(out, ctypes.c_void_p))
    return name


class THREADENTRY32(ctypes.Structure):
    _fields_ = [
        ("dwSize", wt.DWORD),
        ("cntUsage", wt.DWORD),
        ("th32ThreadID", wt.DWORD),
        ("th32OwnerProcessID", wt.DWORD),
        ("tpBasePri", wt.LONG),
        ("tpDeltaPri", wt.LONG),
        ("dwFlags", wt.DWORD),
    ]


class FILETIME(ctypes.Structure):
    _fields_ = [("dwLowDateTime", wt.DWORD), ("dwHighDateTime", wt.DWORD)]


def ft_to_s(ft):
    return (ft.dwHighDateTime << 32 | ft.dwLowDateTime) / 1e7


def find_pid(name):
    import subprocess
    try:
        out = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True,
                             text=True, encoding="utf-8", errors="replace", timeout=10).stdout
    except Exception:
        return None
    best = None
    for line in out.splitlines():
        parts = [p.strip('"') for p in line.split('","')]
        if len(parts) >= 2 and parts[0].lower().startswith(name.lower()):
            try:
                pid = int(parts[1])
            except ValueError:
                continue
            best = pid if best is None else max(best, pid)
    return best


def threads_of(pid):
    """[(tid, cpu_seconds, name)] for one process."""
    snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)
    if snap == -1:
        return []
    out = []
    try:
        entry = THREADENTRY32()
        entry.dwSize = ctypes.sizeof(entry)
        ok = kernel32.Thread32First(snap, ctypes.byref(entry))
        while ok:
            if entry.th32OwnerProcessID == pid:
                # LIMITED is enough for GetThreadTimes and GetThreadDescription;
                # QUERY_INFORMATION is refused on a protected process.
                h = kernel32.OpenThread(THREAD_QUERY_LIMITED_INFORMATION, False, entry.th32ThreadID)
                if h:
                    try:
                        creation, exit_, kern, user = FILETIME(), FILETIME(), FILETIME(), FILETIME()
                        if kernel32.GetThreadTimes(h, ctypes.byref(creation), ctypes.byref(exit_),
                                                   ctypes.byref(kern), ctypes.byref(user)):
                            out.append((entry.th32ThreadID,
                                        ft_to_s(kern) + ft_to_s(user),
                                        thread_name(h)))
                    finally:
                        kernel32.CloseHandle(h)
            ok = kernel32.Thread32Next(snap, ctypes.byref(entry))
    finally:
        kernel32.CloseHandle(snap)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", default="victory")
    ap.add_argument("--ms", type=int, default=1000)
    ap.add_argument("--max", type=int, default=0)
    ap.add_argument("--out", default=r"E:\victory-fork\captures\threads.csv")
    args = ap.parse_args()

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    out = open(args.out, "w", encoding="utf-8", newline="")
    out.write("t_s,total_pct,threads,busiest_tid,busiest_pct,top5\n")
    out.flush()

    print(f"watching threads of {args.name} every {args.ms} ms -> {args.out}")
    print(f"{'t':>5} {'total%':>7} {'thr':>4}  top threads (tid: % of a core)")

    pid = None
    began = None
    prev = None
    prev_t = None
    deadline = None
    try:
        while True:
            if pid is None:
                pid = find_pid(args.name)
                if pid is None:
                    time.sleep(0.2)
                    continue
                began = time.time()
                deadline = began + args.max if args.max else None
                print(f"found pid {pid}")
            now_snap = threads_of(pid)
            if not now_snap:
                print("no threads (process gone?)")
                break
            now = time.time()
            if prev is not None and now > prev_t:
                dt = now - prev_t
                prevd = {tid: cpu for tid, cpu, _ in prev}
                names = {tid: name for tid, _, name in now_snap}
                shares = []
                for tid, cpu, _ in now_snap:
                    was = prevd.get(tid)
                    if was is None:
                        continue
                    pct = (cpu - was) / dt * 100.0
                    if pct > 0.5:
                        shares.append((tid, pct, names.get(tid) or f"tid{tid}"))
                shares.sort(key=lambda s: -s[1])
                total = sum(s[1] for s in shares)
                t = now - began
                # By name, so the same answer holds across builds: unnamed
                # threads keep their tid, which is stable within one run.
                byname = {}
                for _, pct, name in shares:
                    byname[name] = byname.get(name, 0.0) + pct
                named = sorted(byname.items(), key=lambda kv: -kv[1])
                top = " ".join(f"{n}:{p:.0f}%" for n, p in named[:6])
                print(f"{t:5.0f} {total:7.0f} {len(now_snap):4d}  {top}", flush=True)
                out.write(f"{t:.1f},{total:.1f},{len(now_snap)},{shares[0][0] if shares else 0},"
                          f"{shares[0][1] if shares else 0:.1f},"
                          f"{'|'.join(f'{n}:{p:.0f}' for n, p in named[:6])}\n")
                out.flush()
            prev = now_snap
            prev_t = now
            if deadline and time.time() >= deadline:
                print("time limit reached")
                break
            time.sleep(args.ms / 1000.0)
    except KeyboardInterrupt:
        print("stopped by hand")
    finally:
        out.close()
        print(f"written: {args.out}")


if __name__ == "__main__":
    main()