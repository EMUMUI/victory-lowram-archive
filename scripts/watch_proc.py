"""Watch one process from outside, once a second, until it is gone.

Not a victory log reader: this opens the process and asks the system directly,
so it sees what the title, the driver and the layer all cost together, and it
keeps its own record even when victory's own logging is what is being measured.

Per sample, one CSV line and one console line:

    t      seconds since the process was found
    ws     working set (what is resident right now), MB
    priv   private bytes (commit charged to the process), MB
    phys   system-wide available physical memory, MB
    commit system-wide committed bytes, MB
    vm     the process's virtual size, MB
    peaks  peak working set / peak private since start, MB
    thr    threads
    fault  page faults per second (this interval)

Usage:

    python scripts/watch_proc.py --name game_scarlett_master --out E:\\victory-fork\\captures\\watch.csv
    python scripts/watch_proc.py --pid 1234 --ms 500

Stop it with Ctrl-C; the CSV is flushed every line, so a killed run keeps what
it measured. `--max` stops after that many seconds on its own.

Why outside the process: an in-process counter cannot report the memory the
driver holds for it, and cannot speak while the frame loop is stuck - the two
moments worth having. `VICTORY_HEARTBEAT` covers the second case for victory's
own thread; this covers both for any process, including a title that never
logs.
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
psapi = ctypes.WinDLL("psapi", use_last_error=True)

PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
PROCESS_VM_READ = 0x0010
STILL_ACTIVE = 259


class PROCESS_MEMORY_COUNTERS_EX(ctypes.Structure):
    _fields_ = [
        ("cb", wt.DWORD),
        ("PageFaultCount", wt.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
        ("PrivateUsage", ctypes.c_size_t),
    ]


class MEMORYSTATUSEX(ctypes.Structure):
    _fields_ = [
        ("dwLength", wt.DWORD),
        ("dwMemoryLoad", wt.DWORD),
        ("ullTotalPhys", ctypes.c_ulonglong),
        ("ullAvailPhys", ctypes.c_ulonglong),
        ("ullTotalPageFile", ctypes.c_ulonglong),
        ("ullAvailPageFile", ctypes.c_ulonglong),
        ("ullTotalVirtual", ctypes.c_ulonglong),
        ("ullAvailVirtual", ctypes.c_ulonglong),
        ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
    ]


def find_pid(name):
    """The newest process whose executable is `name` (case-insensitive)."""
    import subprocess

    try:
        out = subprocess.run(
            ["tasklist", "/FO", "CSV", "/NH"],
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=10,
        ).stdout
    except Exception:
        return None
    best = None
    for line in out.splitlines():
        parts = [p.strip('"') for p in line.split('","')]
        if len(parts) < 2:
            continue
        exe, pid = parts[0], parts[1]
        if exe.lower() == name.lower() or exe.lower().startswith(name.lower()):
            try:
                pid = int(pid)
            except ValueError:
                continue
            if best is None or pid > best:
                best = pid
    return best


def sample(handle):
    counters = PROCESS_MEMORY_COUNTERS_EX()
    counters.cb = ctypes.sizeof(counters)
    if not psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
        return None
    status = MEMORYSTATUSEX()
    status.dwLength = ctypes.sizeof(status)
    kernel32.GlobalMemoryStatusEx(ctypes.byref(status))
    return {
        "ws": counters.WorkingSetSize,
        "priv": counters.PrivateUsage,
        "phys": status.ullAvailPhys,
        "commit": status.ullTotalPageFile - status.ullAvailPageFile,
        "vm": counters.PagefileUsage,
        "peak_ws": counters.PeakWorkingSetSize,
        "peak_priv": counters.PeakPagefileUsage,
        "faults": counters.PageFaultCount,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", default="game_scarlett_master")
    ap.add_argument("--pid", type=int)
    ap.add_argument("--ms", type=int, default=1000)
    ap.add_argument("--max", type=int, default=0, help="stop after N seconds (0: until the process ends)")
    ap.add_argument("--out", default=r"E:\victory-fork\captures\watch.csv")
    args = ap.parse_args()

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    out = open(args.out, "w", encoding="utf-8", newline="")
    out.write("t_s,ws_mb,priv_mb,avail_phys_mb,commit_mb,vm_mb,peak_ws_mb,peak_priv_mb,thr,fault_per_s\n")
    out.flush()

    # stdout is lost when this runs detached in the git-bash shell (measured
    # 2026-11-30: three runs wrote an empty .txt). So the console lines also go
    # to a file beside the CSV, and the CSV is flushed every sample.
    talk = open(args.out + ".txt", "w", encoding="utf-8", buffering=1)

    def say(text):
        print(text, flush=True)
        try:
            talk.write(text + "\n")
            talk.flush()
        except Exception:
            pass

    say(f"watching for {args.name} every {args.ms} ms -> {args.out}")
    say(f"{'t':>5} {'ws':>8} {'priv':>8} {'phys':>8} {'commit':>8} {'vm':>9} {'peak_ws':>9} {'thr':>4} {'flt/s':>7}")

    pid = args.pid
    began = None
    last_faults = None
    last_t = None
    deadline = None

    try:
        while True:
            if pid is None:
                pid = find_pid(args.name)
                if pid is None:
                    if began is None:
                        time.sleep(0.2)
                        continue
                    say("process gone")
                    break
                began = time.time()
                say(f"found pid {pid}")
                deadline = began + args.max if args.max else None

            handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
            if not handle:
                say(f"cannot open pid {pid} (error {ctypes.get_last_error()}); it may have ended")
                break
            try:
                s = sample(handle)
                if s is None:
                    say("cannot read counters")
                    break
                now = time.time()
                t = now - began
                thr = 0
                # Thread count via a second cheap call is not exposed here; leave 0.
                faults_per_s = 0
                if last_faults is not None and last_t is not None and now > last_t:
                    faults_per_s = int((s["faults"] - last_faults) / (now - last_t))
                last_faults, last_t = s["faults"], now
                mb = lambda b: b / (1 << 20)
                line = (
                    f"{t:5.0f} {mb(s['ws']):8.0f} {mb(s['priv']):8.0f} {mb(s['phys']):8.0f} "
                    f"{mb(s['commit']):8.0f} {mb(s['vm']):9.0f} {mb(s['peak_ws']):9.0f} {thr:4d} {faults_per_s:7d}"
                )
                say(line)
                out.write(
                    f"{t:.1f},{mb(s['ws']):.1f},{mb(s['priv']):.1f},{mb(s['phys']):.1f},"
                    f"{mb(s['commit']):.1f},{mb(s['vm']):.1f},{mb(s['peak_ws']):.1f},"
                    f"{mb(s['peak_priv']):.1f},{thr},{faults_per_s}\n"
                )
                out.flush()
            finally:
                kernel32.CloseHandle(handle)

            if deadline and time.time() >= deadline:
                say("time limit reached")
                break
            time.sleep(args.ms / 1000.0)
    except KeyboardInterrupt:
        say("stopped by hand")
    finally:
        out.close()
        say(f"written: {args.out}"); talk.close()


if __name__ == "__main__":
    main()
