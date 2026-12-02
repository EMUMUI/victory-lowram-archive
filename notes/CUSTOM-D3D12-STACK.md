# 自研 D3D12 栈：今晚做到哪（2026-11-26 夜）

> 用户判断：**所有 victory 分支都解决不了镜像内存，因为它们在 D3D12 之上只能镜像。**
> 所以换掉底下的 D3D12 实现。这份文件记录做到哪、卡在哪、明天从哪继续。

---

## 一、最硬的一个数字：**镜像不是 D3D12 的必然，内存可以减半**

| 组合 | private 峰值 | working set | 物理内存剩余 |
|---|---|---|---|
| victory + **微软 D3D12** | **20.4 – 21.9 GB** | 15–16 GB | 掉到 0.6–1.3 GB |
| victory + **vkd3d-proton** | **11.48 / 11.52 / 11.83 / 11.9 GB** | 5.09 GB | 还剩 12.2–14.8 GB |

**同一份 victory 代码，只换底下的 D3D12 实现，private 减半。**
四次独立实测一致。

**为什么**：`victory-gpu/src/shadow.rs` 那 4,798 行的「标题内存 ↔ 卡上副本」
在 vkd3d-proton 下没有必要存在——它的 D3D12 heap 就是 Vulkan 内存。

---

## 二、建成的三件东西

### 2.1 vkd3d-proton 3.2.0 的原生 Windows 构建

```
E:\vkd3d-proton\build-win64\libs\d3d12\d3d12.dll          292 KB
E:\vkd3d-proton\build-win64\libs\d3d12core\d3d12core.dll  9.1 MB
```
导出 `D3D12CreateDevice` / `D3D12CreateRootSignatureDeserializer` /
`D3D12CreateVersionedRootSignatureDeserializer`。**217 个目标全过。**

**工具链**（全部本机已有或 pip 装）：
MinGW-w64 15.2.0（`E:\lua\mingw64`，含 `gcc/g++/ar/widl/windres`）、
meson 1.12.1 + ninja 1.13.2（`D:\Python312\Scripts`）。

**交叉文件** `E:\vkd3d-proton\build-win64-local.txt`：原版 `build-win64.txt` 用
`x86_64-w64-mingw32-ar` 等前缀名，本机没有；同平台构建不需要真交叉，用无前缀名即可。

**四个 submodule 必须补齐**（tarball 不含）：
```
subprojects/dxil-spirv                        ← HansKristian-Work/dxil-spirv（MIT）
subprojects/dxil-spirv/third_party/spirv-headers
subprojects/dxil-spirv/subprojects/dxbc-spirv ← doitsujin/dxbc-spirv，分支 main
khronos/Vulkan-Headers
khronos/SPIRV-Headers
```

### 2.2 我们写的 `dxgi.dll`（`E:\dxgi-min`，245 KB）

vkd3d-proton 假定 Windows 上有一个配合它的 DXGI，而系统的那个不认识它的
Vulkan 队列。这个 DLL 就是那一半：

| 类 | 作用 |
|---|---|
| `Factory : IDXGIFactory4` | `CreateSwapChainForHwnd` → `QueryInterface(IID_IDXGIVkSwapChainFactory)` on the queue → `CreateSwapChain` |
| `Adapter : IDXGIAdapter4` | **`GetDesc` 交出 Vulkan 的 LUID**（`vkGetPhysicalDeviceProperties2` 的 `VkPhysicalDeviceIDProperties`，运行期取，换驱动/双显卡不会错） |
| `SurfaceFactory : IDXGIVkSurfaceFactory` | `CreateSurface` → `vkCreateWin32SurfaceKHR` |
| `SwapChain : IDXGISwapChain4` | `GetBuffer`→`GetImage`、`GetCurrentBackBufferIndex`→`GetImageIndex`、`Present`→`Present`、`ResizeBuffers`→`ChangeProperties` |

**用 C++ 继承真实接口**，让编译器排 vtable——手工排函数指针表错一格就是访问冲突。

### 2.3 两个必须踩的坑（都踩过了）

| 症状 | 真因 | 修法 |
|---|---|---|
| `D3D12CreateDevice` → `0x80004001`，日志 `Failed to enumerate primary adapter` | vkd3d-proton 的 `d3d12_get_adapter` 要 `IDXGIFactory4::EnumAdapters(0)` 拿 `IDXGIAdapter` 读 `AdapterLuid`；我原来返回 `E_NOTIMPL` | 实现 `Adapter`，LUID 取 Vulkan 的 |
| `dxgi_vk_swap_chain_create_surface: Failed to create surface, vr -7` | `vkCreateWin32SurfaceKHR` 必须**用真实 instance** 通过 `vkGetInstanceProcAddr` 解析；用 `VK_NULL_HANDLE` 拿到的是无用指针 | `resolve_win32_surface(instance)` |

---

## 二·六、最后一公里的状态（2026-11-26 22:25）

### 已经全通的

```
D3D12CreateDevice                      hr=0x00000000
factory->EnumAdapters(0)               hr=0x00000000  (adapter LUID 来自 Vulkan)
CreateSwapChainForHwnd (3840x2160)     hr=0x00000000
dxgi_vk_swap_chain_init: Creating swapchain (3840 x 2160), BufferCount = 2
dxgi_vk_swap_chain_recreate...: Got 3 swapchain images
Present × 4                            hr=0x00000000
```

### 卡住的：`IDXGIVkSwapChain::GetImage`

`GetBuffer` → `bridge_get_image` → vkd3d 的
```c
return ID3D12Resource2_QueryInterface(
    &chain->user.backbuffers[BufferId]->ID3D12Resource_iface, riid, object);
```
崩。**而同一份 exe 在 x64dbg 下跑不崩、正常退出（exit code 0）。**

**⇒ 内存/时序问题，不是确定的逻辑错误。** 旁证：崩过的地址各不相同 ——
`0x0`、`0x7FF8AC940028`、`0xFFFFFFFFFFFFFFFF`、`0x1D50F773C80`（堆地址）、
libstdc++ 的 `d_substitution`（demangle）。

### 已经排除的

| 假设 | 怎么排除的 |
|---|---|
| vtable 槽位错 | 用 vkd3d 自己的 MIDL 头（`vkd3d_swapchain_factory.h`）建 C 桥接，布局不可能错 |
| `chain` 指针失效 | `bridge_query_desc` 返回 `Width=3840` 正确；`GetBuffer` 里打印的指针与创建时一致 |
| 缺少 `EnumAdapters` | 补了 `Adapter : IDXGIAdapter4`，LUID 用 `VkPhysicalDeviceIDProperties` |
| `vkCreateWin32SurfaceKHR` 解析错 | 必须用真实 instance 解析；用 `VK_NULL_HANDLE` 得到的是无用指针，调用即 `-7` |
| 后缓冲懒创建 | vkd3d 在 present 任务里建（`allocate_user_buffer`）；加了「建链后先 Present 一次」的 priming，`Got 3 swapchain images` 确实出现 |
| C++ 异常穿过 COM 边界 | 5 处 `new` 全部 `try/catch(...)`，问题依旧 |
| SurfaceFactory 提前释放 | `dxgi_vk_swap_chain_init` 只在 `create_surface` 里用它一次，不 AddRef 不保存；释放时机正确 |

### 明天要做的（按顺序）

1. **用 x64dbg 的 GUI 版**（`E:\x64dbg\release\x64\x64dbg.exe`，已下载解压）打开
   `swaptest.exe`，在 `dxgi_vk_swap_chain_GetImage` 上下断点，**看
   `chain->user.backbuffers[0]` 到底是什么**。headless 模式在这个场景下不可用
   （`kv` 不支持、`erun` 卡在 TLS 回调、调试器下不崩）。
2. 如果 `backbuffers[0]` 为 NULL：查 `dxgi_vk_swap_chain_allocate_user_buffer` 的返回值
   为什么没生效（它需要 `chain->queue->device`，而 device 在 Windows 上可能没准备好）。
3. 如果非 NULL：查 `ID3D12Resource2_QueryInterface` 的实现，riid 是否被正确传递。

**关键判据**：这个 bug 在调试器下不出现，所以**必须用调试器看运行中的内存**，
而不是再靠日志猜。今晚这条路已经走到日志的极限了。

---

## 三、验证到哪一步

### ✅ `E:\dxgi-min\swaptest.exe` 端到端通过

```
factory->EnumAdapters(0)   hr=0x00000000   adapter LUID ...:"Vulkan device"
CreateSwapChainForHwnd     hr=0x00000000     (3840x2160)
QI IDXGISwapChain3         hr=0x00000000
frame 0..3: GetBuffer + ClearRenderTargetView + Present  全 hr=0x00000000
RESULT: the swap chain drew and presented 4 frames
```

vkd3d-proton 自己确认它在管这条链：
```
dxgi_vk_swap_chain_init: Creating swapchain (640 x 360), BufferCount = 2.
dxgi_vk_swap_chain_init_sync_objects: Ensure maximum latency of 3 frames with KHR_present_wait.
dxgi_vk_swap_chain_recreate_swapchain_in_present_task: Got 3 swapchain images.
```

### ⚠️ victory 仍然崩 —— 但原因已经收窄

| 状态 | 结果 |
|---|---|
| 只用 vkd3d-proton，**没有**我们的 dxgi（无交换链） | 跑 130–200 秒，11.5 GB，**不崩**，只是不呈现（`fps lines 0`） |
| 加上我们的 dxgi（交换链能建） | **1 秒崩溃** |

```
VIctory: unhandled exception 0xc0000005 at 0x0 (execute 0x0)
```

**dump 解析**（`E:\victory-data\7952987A\temp\e31456da-*.dmp`）：
```
exception : 0xC0000005  ACCESS_VIOLATION
  address : 0x00007FFFAB1DF683
  access  : execute at 0x0000000000000000     (params[0]=0x100000000, params[1]=0)
  thread  : 34912
faulting module: E:\victory-cache\images\victory-image-b99f876b74d4a77f.dll
                 base 0x7FFFA8E10000 + 0x23CF683
```

**反汇编 `0x1423D0683`（`0x23CF683` + 镜像基址）：**
```
1423d0683:  41 89 d1    mov %edx,%r9d
```
**是一段 MurmurHash3 的尾部混合**（`imul $0x85ebca6b`、`imul $0xc2b2ae35`、
`shr $0xd`、`shr $0x10`、`xor`），前面有 `and $0x3fffff` / `cmp $0x3fffff`
—— **`0x3fffff` 是 4 MiB 窗口的掩码**，即 victory 的 `windows` 机制。

**⇒ 崩在「4 MiB 窗口地址哈希」路径，用的是地址 0。**

**⇒ 崩溃是「交换链存在」触发的**：victory 走进了它以前从未到达的 present 路径。
不是我的 `dxgi` 接口本身（`swaptest` 证明可用）。

---

## 四、明天从这里继续（不用再猜）

1. **`host.rs:8847-8900` 的 `present_now`**：交换链建好之后、第一次 `GetBuffer`
   之前，victory 做了什么。空指针在那里。
2. **`dxgi` 里所有返回 `E_NOTIMPL` 的方法列全**，逐个判断 victory 是否依赖。
   （我今晚加了调用日志 `E:\victory-fork\target\diag\dxgi.log`，
   `VICTORY_DXGI_LOG=0` 可关；日志显示
   `CreateSwapChainForHwnd RETURN` 之后 `Factory::Release` 就崩，
   `SwapChain::QI` 与 `GetBuffer` 都**没有**被调用。）
3. **对照 `presenter()` 里 `self.new_list()`**：那是 D3D12 命令列表，走 vkd3d-proton。

---

## 五、今晚另外两条线的硬结论（不是失败，是边界）

### 5.1 Vulkan 导入宿主内存：能力已证，瓶颈已量

| 能力 | 结果 |
|---|---|
| 导入宿主内存、GPU 直接读写 | ✅ `0xDEADBEEF` 写进 2 / 64 MiB 宿主字节 |
| 顺序带宽 | ✅ **11 GB/s**（PCIe 量级） |
| **顶点从导入内存画出来** | ✅ V0：中心像素 `64 127 191 255` |
| **纹理住导入内存并被采样** | ✅ V0.5：`255 128 64` 分毫不差 |
| **随机采样速率** | ❌ **0.92 GB/s（比显存慢 10.45 倍）** |
| **线性图当渲染目标** | ❌ **驱动不允许**（三种格式实测） |

**⇒ 「让纹理直接留系统内存」在 PCIe 上不成立。**
**⇒ vkd3d-proton 路线的价值不是「把资源放内存」，是「去掉 victory 自己那套镜像」。**

### 5.2 两个 API 层的硬边界

- **D3D12 无法与 Vulkan 共享「标题的宿主内存」**（`vkGetMemoryWin32HandleKHR` 返回 NULL 句柄）
- **Vulkan 显存 → D3D12**：五次 `OpenSharedHandle` 全崩，无 HRESULT、无异常码，
  **无法归因**（系统无 D3D12 调试层，`d3d12sdklayers.dll` 不存在）

---

## 六、文件与命令

| 路径 | 内容 |
|---|---|
| `E:\vkd3d-proton` | 源码 + `build-win64`（我们编的 d3d12.dll / d3d12core.dll） |
| `E:\vkd3d-proton\build-win64-local.txt` | 本机可用的交叉文件 |
| `E:\dxgi-min\dxgi.cpp` | **我们写的 DXGI**（含 `log.inc`、`adapter.inc`） |
| `E:\dxgi-min\swaptest.cpp` | 端到端验证程序（4K 建链 + 4 帧 Present） |
| `E:\dxgi-min\d3dtest.cpp` | 只测 `D3D12CreateDevice` |
| `E:\dxgi-min\read_dump.py` / `near.py` | 无调试器时解析 minidump |
| `E:\victory-fork\target\diag\{d3d12,d3d12core,dxgi}.dll` | 部署位置（**删掉这三个立刻回到微软 D3D12**） |
| `E:\vk-hostmem` | Vulkan 导入实验（V0 / V0.5 / bandwidth / bridge / share） |

**构建命令**：
```bash
export PATH="/e/lua/mingw64/bin:/d/Python312/Scripts:$PATH"
cd /e/vkd3d-proton && ninja -C build-win64
cd /e/dxgi-min && x86_64-w64-mingw32-g++ -std=c++17 -O2 -shared \
  -static-libgcc -static-libstdc++ -o dxgi.dll dxgi.cpp dxgi.def \
  -IC:/VulkanSDK/1.4.363.0/Include -ld3d12 -ldxgi -lole32 -luuid
```