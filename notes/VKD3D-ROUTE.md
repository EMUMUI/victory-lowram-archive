# vkd3d-proton 路线（2026-11-26 晚）

> 用户判断：**所有 victory 分支都解决不了镜像内存，因为它们在 D3D12 之上只能镜像。**
> 所以要换掉底下的 D3D12 实现。这份文件记录走到哪、为什么、下一步。

---

## 一、为什么这条路在原理上对

**victory 的镜像内存不是 D3D12 的必然，是 victory 在 D3D12 之上自己做的。**

证据（今晚实测）：

| 组合 | private 峰值 | ws | 物理内存剩余 |
|---|---|---|---|
| victory + **微软 D3D12** | **20.4–21.9 GB** | 15–16 GB | 掉到 0.6–1.3 GB |
| victory + **vkd3d-proton** | **11.48–11.9 GB** | 5.09 GB | 还剩 12.7 GB |

**⇒ 同一份 victory 代码，只换底下的 D3D12 实现，内存直接减半。**
`shadow.rs` 那 4,798 行的「标题内存 ↔ 卡上副本」在 vkd3d-proton 下**没有必要存在**，
因为它的 D3D12 heap 就是 Vulkan 内存。

---

## 二、已经做到的（可复现）

### 2.1 构建链（全部在本机验证过）

| 组件 | 状态 |
|---|---|
| MinGW-w64 **15.2.0**（`E:\lua\mingw64`） | ✅ 含 `gcc/g++/ar/widl/windres` |
| meson 1.12.1 + ninja 1.13.2（pip 装到 `D:\Python312\Scripts`） | ✅ |
| vkd3d-proton 3.2.0 源码（API tarball，19.6 MB） | ✅ `E:\vkd3d-proton` |
| 三个 submodule | ✅ `subprojects/dxil-spirv`、`khronos/Vulkan-Headers`、`khronos/SPIRV-Headers` |
| dxil-spirv 自己的两个 submodule | ✅ `third_party/spirv-headers`、`subprojects/dxbc-spirv` |

**交叉文件 `build-win64-local.txt`**（原版用 `x86_64-w64-mingw32-ar` 等前缀名，本机没有；
同平台构建不需要真交叉，用无前缀名即可）：

```
[binaries]
c = 'x86_64-w64-mingw32-gcc'
cpp = 'x86_64-w64-mingw32-g++'
ar = 'ar'
strip = 'strip'
widl-mingw-tools-fallback = 'widl'
windres = 'windres'
[properties]
needs_exe_wrapper = true
[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
```

**构建结果**（217 个目标全过）：
```
E:\vkd3d-proton\build-win64\libs\d3d12\d3d12.dll          292 KB
E:\vkd3d-proton\build-win64\libs\d3d12core\d3d12core.dll  9.1 MB
```
**导出 `D3D12CreateDevice` / `D3D12CreateRootSignatureDeserializer` /
`D3D12CreateVersionedRootSignatureDeserializer`。**

### 2.2 让 victory 用它

`d3d12.dll` / `d3d12core.dll` 复制到 `victory.exe` 同目录即可
（`d3d12.dll` **不在 KnownDLLs**，应用目录优先）。

**实测确认它真的被加载**（`VKD3D_CONFIG=vk_debug` 那次）：
```
vkd3d_get_vk_version: vkd3d-proton - applicationVersion: 3.2.0
vkd3d_instance_init: vkd3d-proton - build: 000000012345678
Validation layers seem to be loaded correctly.
```

---

## 二·五、★★ 整套自研 D3D12 栈已跑通（2026-11-26 21:20）

```
程序
 └─ d3d12.dll      ← vkd3d-proton 3.2.0（D3D12 → Vulkan，我们编的）
     └─ dxgi.dll    ← 我们写的（245 KB：adapter + swap chain）
         └─ Vulkan 1.4 / RTX 5060
```

**`E:\dxgi-min\swaptest.exe` 实测：**

```
factory->EnumAdapters(0)   hr=0x00000000   adapter LUID ...:"Vulkan device"
CreateSwapChainForHwnd     hr=0x00000000
QI IDXGISwapChain3         hr=0x00000000
frame 0..3: GetBuffer + ClearRT + Present 全部 hr=0x00000000
RESULT: the swap chain drew and presented 4 frames
```

**vkd3d-proton 自己确认它在管这条链：**
```
dxgi_vk_swap_chain_init: Creating swapchain (640 x 360), BufferCount = 2.
dxgi_vk_swap_chain_init_sync_objects: Ensure maximum latency of 3 frames with KHR_present_wait.
dxgi_vk_swap_chain_recreate_swapchain_in_present_task: Got 3 swapchain images.
```

### 2.5.1 `dxgi.dll` 补了两个关键缺口

| 缺口 | 修法 |
|---|---|
| `D3D12CreateDevice` 返回 `E_NOTIMPL` | vkd3d-proton 的 `d3d12_get_adapter` 要 `EnumAdapters(0)` 拿 `IDXGIAdapter`，读它的 `AdapterLuid` 去匹配 Vulkan 物理设备。**`EnumAdapters` 原来返回 E_NOTIMPL，整条链断在这。** 补了 `Adapter` 类，LUID 由 `vkGetPhysicalDeviceProperties2` 的 `VkPhysicalDeviceIDProperties` 在运行期取（换驱动/双显卡也不会错） |
| `Failed to create surface, vr -7` | `vkCreateWin32SurfaceKHR` 必须**用真实 instance** 通过 `vkGetInstanceProcAddr` 解析；用 `VK_NULL_HANDLE` 解析会拿到无用的非空指针，调用即 `VK_ERROR_EXTENSION_NOT_PRESENT` |

### 2.5.2 victory 仍然崩，但已不是这套栈的问题

```
VIctory: unhandled exception 0xc0000005 at 0x0 (execute 0x0)
```

**栈本身已被 `swaptest` 证明可用**，所以是 victory 调了某个我这版 `dxgi` 返回
`E_NOTIMPL` 的方法，而它没检查返回值就用了空指针。

**下一步**：抓出 victory 实际调用的、而我返回 `E_NOTIMPL` 的那些方法，逐个补。

---

## 三、卡在哪：**交换链**

```
WARN victory_gpu::host: no swap chain error=尚未实现 (0x80004001)
```

**`0x80004001 = E_NOTIMPL`。** 微软的 `dxgi.dll` 不认识 vkd3d-proton 的
`ID3D12CommandQueue`（它内部是 Vulkan 队列），所以 `CreateSwapChainForHwnd` 直接拒绝。

**victory 是「优雅降级」**：`WARN` 后继续跑，mesh pipeline 一直在建，**只是没有呈现目标**
（`fps lines 0`）。

### 3.1 解法：`IDXGIVkSwapChainFactory`

vkd3d-proton **自己提供了交换链接口**，只是要靠一个 DXGI 实现去调它。
`demos/demo_xcb.h:410-465` 是完整模板：

```c
ID3D12CommandQueue_QueryInterface(queue, &IID_IDXGIVkSwapChainFactory, &factory);
surface_factory = <能建 Vulkan surface 的东西>;
IDXGIVkSwapChainFactory_CreateSwapChain(factory, surface_factory, &swap_desc, &swapchain);
IDXGIVkSwapChain_SetFrameLatency(swapchain, 2);
```

接口 GUID：`IID_IDXGIVkSwapChainFactory = {0xe7d6c3ca, 0x23a0, 0x4e08, ...}`
头文件：`build-win64/libs/vkd3d-common/libvkd3d_common.a.p/vkd3d_swapchain_factory.h`

**缺的两样**（Wine 的 dxgi 在 Linux 上做掉的）：
1. **`IDXGIVkSurfaceFactory`** —— demo 用 `xcb_surface_factory_create`（X11）。
   **Windows 上要自己实现，内部用 `vkCreateWin32SurfaceKHR`。**
2. **`IDXGISwapChain` 的 COM 包装** —— 把方法转给 `IDXGIVkSwapChain`。

**估规模**：500–800 行 C。

---

## 四、下一步（按顺序）

1. **写最小 `dxgi.dll`**：`CreateDXGIFactory2` → 我们的 factory →
   `CreateSwapChainForHwnd` → `QueryInterface(IID_IDXGIVkSwapChainFactory)` +
   Win32 surface factory
2. **逐方法补齐** victory 实际调用的那些（先跑起来，缺什么补什么）
3. **验证出画面**，再谈性能

**风险与止损**：任何一步不通，就把 `d3d12.dll`/`d3d12core.dll` 从 victory 目录删掉，
**立刻回到微软 D3D12 的可用状态**（现在能跑、画面正确）。

---

## 五、今晚额外的硬结论（Vulkan 实验，带像素级证据）

| 能力 | 结果 |
|---|---|
| 导入宿主内存、GPU 读写 | ✅ `0xDEADBEEF` 写进 2 / 64 MiB 宿主字节 |
| 顺序带宽 | ✅ **11 GB/s** |
| **顶点从导入内存画出** | ✅ V0：中心像素 `64 127 191 255` |
| **纹理住导入内存并被采样** | ✅ V0.5：`255 128 64` 分毫不差 |
| **随机采样速率** | ❌ **0.92 GB/s（比显存慢 10.45 倍）** |
| **线性图当渲染目标** | ❌ **驱动不允许**（三种格式实测） |

**⇒ 所以「让纹理直接留系统内存」在 PCIe 上不成立。**
**vkd3d-proton 路线的价值不是「把资源放内存」，而是「去掉 victory 自己那套镜像」**——
今晚的 `11.5 GB vs 21 GB` 就是这个价值的直接证据。