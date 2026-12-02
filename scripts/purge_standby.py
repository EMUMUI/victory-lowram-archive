"""Push the standby list back to free memory before a run.

Why: the burst loads a 15 GB working set in about 18 s (measured 2026-11-30,
`run-20261130-223906`: 400 MB/s for 18 s), while only ~8.7 GB of physical
memory was available by then. Of what is not free, the biggest reclaimable
piece is the standby cache - 7.6 GB on this machine, measured with:

    Get-Counter '\\Memory\\Standby Cache Normal Priority Bytes' ...

Windows counts the standby list as "available" because it can be dropped, but
dropping it takes work, and the burst arrives faster than the trimmer retires
it. Emptying it before the run turns those pages into free pages up front, so
the burst does not have to fight the cache for them.

How: `NtSetSystemInformation(SystemMemoryListInformation, MemoryPurgeStandbyList)`.
That needs SeProfileSingleProcessPrivilege, so this raises it on its own
token; without an elevated shell the call fails and this says so instead of
pretending.

    python scripts/purge_standby.py            # report, then purge
    python scripts/purge_standby.py --report   # report only

Safe: the standby list holds only clean pages that are already on disk. Nothing
is lost; the next read of a file is just a disk read again.
"""
import ctypes
import ctypes.wintypes as wt
import io
import sys

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

ntdll = ctypes.WinDLL("ntdll")
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)

SystemMemoryListInformation = 80
MemoryPurgeStandbyList = 4
SE_PRIVILEGE_ENABLED = 0x00000002
TOKEN_ADJUST_PRIVILEGES = 0x0020
TOKEN_QUERY = 0x0008


class LUID(ctypes.Structure):
    _fields_ = [("LowPart", wt.DWORD), ("HighPart", wt.LONG)]


class LUID_AND_ATTRIBUTES(ctypes.Structure):
    _fields_ = [("Luid", LUID), ("Attributes", wt.DWORD)]


class TOKEN_PRIVILEGES(ctypes.Structure):
    _fields_ = [("PrivilegeCount", wt.DWORD), ("Privileges", LUID_AND_ATTRIBUTES * 1)]


def raise_privilege(name):
    """SeProfileSingleProcessPrivilege on our own token, if we may."""
    # GetCurrentProcess returns the pseudo-handle -1; it must be declared as
    # returning a signed pointer-sized integer, or ctypes truncates it and
    # OpenProcessToken sees an invalid handle (error 6, measured 2026-11-30).
    kernel32.GetCurrentProcess.restype = wt.HANDLE
    kernel32.GetCurrentProcess.argtypes = []
    advapi32.OpenProcessToken.restype = wt.BOOL
    advapi32.OpenProcessToken.argtypes = [wt.HANDLE, wt.DWORD, ctypes.POINTER(wt.HANDLE)]
    advapi32.LookupPrivilegeValueW.restype = wt.BOOL
    advapi32.LookupPrivilegeValueW.argtypes = [wt.LPCWSTR, wt.LPCWSTR, ctypes.POINTER(LUID)]
    advapi32.AdjustTokenPrivileges.restype = wt.BOOL
    advapi32.AdjustTokenPrivileges.argtypes = [
        wt.HANDLE, wt.BOOL, ctypes.POINTER(TOKEN_PRIVILEGES), wt.DWORD, ctypes.c_void_p, ctypes.c_void_p,
    ]

    token = wt.HANDLE()
    me = kernel32.GetCurrentProcess()
    if not advapi32.OpenProcessToken(me, TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                                     ctypes.byref(token)):
        return False, f"OpenProcessToken failed ({ctypes.get_last_error()})"
    try:
        luid = LUID()
        if not advapi32.LookupPrivilegeValueW(None, name, ctypes.byref(luid)):
            return False, f"LookupPrivilegeValue failed ({ctypes.get_last_error()})"
        tp = TOKEN_PRIVILEGES()
        tp.PrivilegeCount = 1
        tp.Privileges[0].Luid = luid
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED
        if not advapi32.AdjustTokenPrivileges(token, False, ctypes.byref(tp), 0, None, None):
            return False, f"AdjustTokenPrivileges failed ({ctypes.get_last_error()})"
        err = ctypes.get_last_error()
        if err == 1300:  # ERROR_NOT_ALL_ASSIGNED
            return False, "privilege not held (needs an elevated shell)"
        return True, "ok"
    finally:
        kernel32.CloseHandle(token)


def report():
    class MEMORYSTATUSEX(ctypes.Structure):
        _fields_ = [
            ("dwLength", wt.DWORD), ("dwMemoryLoad", wt.DWORD),
            ("ullTotalPhys", ctypes.c_ulonglong), ("ullAvailPhys", ctypes.c_ulonglong),
            ("ullTotalPageFile", ctypes.c_ulonglong), ("ullAvailPageFile", ctypes.c_ulonglong),
            ("ullTotalVirtual", ctypes.c_ulonglong), ("ullAvailVirtual", ctypes.c_ulonglong),
            ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
        ]
    ms = MEMORYSTATUSEX()
    ms.dwLength = ctypes.sizeof(ms)
    kernel32.GlobalMemoryStatusEx(ctypes.byref(ms))
    return ms.ullAvailPhys


def purge():
    """MemoryPurgeStandbyList; returns (ok, detail)."""
    arg = ctypes.c_int(MemoryPurgeStandbyList)
    status = ntdll.NtSetSystemInformation(
        SystemMemoryListInformation, ctypes.byref(arg), ctypes.sizeof(arg)
    )
    return status == 0, f"NTSTATUS {status:#010x}"


def main():
    only_report = "--report" in sys.argv
    before = report()
    print(f"available physical before: {before / (1 << 30):.2f} GB")

    ok_priv, why = raise_privilege("SeProfileSingleProcessPrivilege")
    print(f"privilege: {why}")
    if only_report:
        return
    if not ok_priv:
        print("not purging: the privilege is what the call needs. Run elevated, or accept the cache.")
        return

    ok, detail = purge()
    print(f"purge standby list: {'done' if ok else 'FAILED ' + detail}")

    # The pages come back to the free list asynchronously, and the first read is
    # far too early: measured 2026-11-30, a 2 s wait reported +39 MB while the
    # standby list had in fact gone 7,687 -> 337 MB and free+zero had gone
    # 11,450 -> 19,641 MB. So wait for the free list to actually grow, with a
    # ceiling, and print what it settled at.
    import time
    settled = before
    for _ in range(50):                     # up to 10 s
        time.sleep(0.2)
        settled = report()
        if settled >= before + (6 << 30):   # 6 GB is the win we are after
            break
    after = report()
    print(f"available physical after : {after / (1 << 30):.2f} GB  (+{(after - before) / (1 << 20):.0f} MB)")


if __name__ == "__main__":
    main()
