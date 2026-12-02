"""Does this device offer GPU upload heaps right now?

`VICTORY_GPU_UPLOAD=0` was set in every run script on 2026-11-27 after one
sample (the title died writing to address 0 under vkd3d, not under Microsoft's
D3D12). That call is worth re-checking now for one reason: the 4 MiB window
hash crash it was blamed for turned out, on 11-29, to be `UpdateTileMappings`
removing the device on an inplace heap.

This asks the device the one question and stops: `CheckFeatureSupport` with
`D3D12_FEATURE_D3D12_OPTIONS16`, which allocates nothing, submits nothing and
dispatches nothing. Safe to run anywhere.

    python check_gpu_upload.py
"""
import ctypes
import ctypes.wintypes as wt
import io
import sys

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

DLL = r"E:\victory-fork\target\diag\d3d12.dll"
CORE = r"E:\victory-fork\target\diag\d3d12core.dll"

# Load the runtime's own dependencies first, in the order they need them, the
# same way vkd3d_probe does - otherwise d3d12core fails to resolve its imports.
for name in ("libgcc_s_seh-1.dll", "libstdc++-6.dll", CORE):
    try:
        ctypes.WinDLL(name)
    except OSError as e:
        print(f"  (could not preload {name}: {e})")

d3d12 = ctypes.WinDLL(DLL)

# D3D12_FEATURE_D3D12_OPTIONS16 = 24
D3D12_FEATURE_D3D12_OPTIONS16 = 24
IID_ID3D12Device = ctypes.c_byte * 16  # not needed: pass NULL, we cast after

D3D12CreateDevice = d3d12.D3D12CreateDevice
D3D12CreateDevice.restype = ctypes.c_long
D3D12CreateDevice.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p]

# D3D_FEATURE_LEVEL_12_0 = 0xc000
device = ctypes.c_void_p()
hr = D3D12CreateDevice(None, 0xC000, None, ctypes.byref(device))
print(f"D3D12CreateDevice(12_0) -> {hr & 0xFFFFFFFF:#010x}  device={bool(device.value)}")
if not device.value:
    sys.exit(1)

# vtable entry for CheckFeatureSupport in ID3D12Device: after QueryInterface(0),
# AddRef(1), Release(2), GetPrivateData(3), SetPrivateData(4), SetPrivateDataInterface(5),
# SetName(6), GetNodeCount(7), CreateCommandQueue(8), CreateCommandAllocator(9),
# CreateGraphicsPipelineState(10), CreateComputePipelineState(11), CreateCommandList(12),
# CheckFeatureSupport(13)
vtbl = ctypes.cast(device.value, ctypes.POINTER(ctypes.c_void_p))[0]
slots = ctypes.cast(vtbl, ctypes.POINTER(ctypes.c_void_p))
CheckFeatureSupport = ctypes.WINFUNCTYPE(
    ctypes.c_long, ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_uint
)(slots[13])

# D3D12_FEATURE_DATA_D3D12_OPTIONS16:
#   BOOL GPUUploadHeapSupported;
#   BOOL Reserved25[15];  (padded)
# 16 BOOLs = 64 bytes, but the struct is padded to 8-byte alignment.
buf = (ctypes.c_byte * 128)()
hr = CheckFeatureSupport(device.value, D3D12_FEATURE_D3D12_OPTIONS16, ctypes.byref(buf), 128)
print(f"CheckFeatureSupport(OPTIONS16) -> {hr & 0xFFFFFFFF:#010x}")
if hr == 0:
    flag = ctypes.cast(buf, ctypes.POINTER(ctypes.c_int))[0]
    print(f"  GPUUploadHeapSupported = {bool(flag)}  ({flag})")
    print()
    if flag:
        print("  => the device offers them. The reason they are off is one 2026-11-27 sample,")
        print("     whose crash is now attributed to UpdateTileMappings.")
        sys.exit(0)
    print("  => the device does NOT offer them; the switch is moot here.")
    sys.exit(2)

# Fall back: dump the difference of what the switch does, by asking D3D12 at all.
print("  (CheckFeatureSupport refused the query; the runtime may not know OPTIONS16)")
sys.exit(1)
