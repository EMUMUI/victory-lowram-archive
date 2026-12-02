# Vulkan 宿主内存导入：可行性验证（2026-11-26）

> 目标：证明「Xbox 统一内存 → Windows 分离内存」的双份占用能不能从图形 API 层消掉。
> 实验工程：`E:\vk-hostmem`（独立，不碰 `victory-gpu`，用本地已有的 `ash 0.38`，不联网）

---

## 一、为什么要走这条路

D3D12 做不到「让 GPU 直接用标题自己的内存」：

| 路径 | 结果 |
|---|---|
| `OpenExistingHeapFromFileMapping` | 拒绝 `SEC_RESERVE`（标题页池正是这种） |
| 改 `SEC_COMMIT` | 6.1 GiB 一次性提交**爆 commit，84 秒崩**（§10、§37） |
| `OpenExistingHeapFromAddress1` | 只接受私有已提交内存，**锁页**；只覆盖 <1 MiB |
| 页池视图 `cover() != None` | 代码硬拒（§25） |

**Vulkan 有第四条：`VK_EXT_external_memory_host`** —— 直接把任意宿主指针导入成设备内存。

---

## 二、本机能力（`vk-hostmem` 探测，实测）

```
device: NVIDIA GeForce RTX 5060     api 1.4.357     driver 621.24
minImportedHostPointerAlignment = 4096 bytes      ← 标题页池是 64 KiB 对齐，满足
5 memory types, 2 heaps
  type 0: host_visible=false device_local=false  heap 16171 MB
  type 1: host_visible=false device_local=true   heap  7895 MB   ← 显存
  type 2: host_visible=true  device_local=false  heap 16171 MB   ← 导入用
  type 3: host_visible=true  device_local=false  heap 16171 MB
  type 4: host_visible=true  device_local=true   heap  7895 MB   ← ReBAR 窗口
```

扩展全部可用：
`VK_EXT_external_memory_host` / `VK_KHR_buffer_device_address` /
`VK_EXT_descriptor_indexing` / `VK_EXT_mesh_shader` / `VK_EXT_memory_budget`

---

## 三、✅ 已证明：宿主内存能导入并绑定成 buffer

```
host allocation: 2097152 bytes at 0x22f31ef0000
  step: create_buffer
  step: get_buffer_memory_requirements
  want: size=2097152 bits=0x1f
  memory type 2
  step: allocate_memory (import)        ← vkAllocateMemory 接受宿主指针
  step: bind_buffer_memory              ← 绑定成功
imported: buffer 2399496196944 over the host bytes, memory 2399502599248
```

**用 `VirtualAlloc` 拿到的普通进程内存，经
`VkImportMemoryHostPointerInfoEXT`（`HOST_ALLOCATION_EXT`）导入后，
成功 `vkBindBufferMemory` 到一个 buffer 上。**

**这是 D3D12 做不到的那一步，在 Vulkan 上成立。**

---

## 四、✅✅ 已完整证明：GPU 直接读写宿主内存，零拷贝（2026-11-26 19:45）

`E:\vk-hostmem\src\bin\import.rs` 一次通过，**全程无崩溃**：

```
step: host allocation        2097152 bytes at 0x1ca14e50000
step: create buffer          needs 2097152 bytes, type bits 0x1f
step: allocate memory from the host pointer
  imported: memory 1965222659152
step: bind the buffer to it  bound
step: command pool + list
step: record vkCmdFillBuffer over the imported bytes
step: submit and wait

=== GPU wrote through imported host memory ===
  first dword: 0xdeadbeef   wanted 0xdeadbeef
  first 64 dwords all match: true
  bytes still zero: 0 of 2097152

=== timing, per 2 MiB ===
  GPU fill through imported memory: 0.024 ms  (86.5 GB/s)
  CPU copy of the same bytes:       0.096 ms  (21.9 GB/s)
```

**结论：GPU 通过一个「内存在物理上就是普通 `VirtualAlloc` 宿主内存」的 buffer 写入
`0xDEADBEEF`，那 2 MiB 宿主字节全部变成它写的内容，一个零都不剩。**

**这是 D3D12 四次尝试全部失败、Vulkan 一次成功的那一步。**

### 4.1 之前为什么崩（记录，避免重犯）

两次段错误都不是驱动拒绝：

| 尝试 | 症状 | 原因 |
|---|---|---|
| 结构体版（`Device` 里持有 `ext` 字段） | 崩在 `vkAllocateCommandBuffers` | 程序结构问题，不是驱动 |
| 预分配 command buffer 版 | **连输出都没有**（stdout 缓冲丢失） | 同上 |

**改成线性写法（每步 `eprintln!` 到 stderr、不用结构体、不持有 `ext` 字段）后一次通过。**

⇒ **教训：Vulkan 实验要用线性写法 + stderr 打点，用结构体封装会让崩溃点难以定位。**

### 4.2 时序数据要打折看

`86.5 GB/s` **远高于 PCIe 4×16 的约 12 GB/s**，说明这 2 MiB 的填写很可能是
**留在缓存里没真正落回系统内存**。⇒ **正确性结论（字节确实被改写）是硬的；
"比 CPU 拷贝快 4 倍" 这个结论要用更大块 + 强制 flush 才可信。**

---

## 五、★ 真实带宽（64 MiB + fence 等待 + `vkDeviceWaitIdle`，2026-11-26 19:48）

`E:\vk-hostmem\src\bin\bandwidth.rs`，10 轮取平均：

| 路径 | 带宽 | 每 64 MiB |
|---|---|---|
| **GPU `vkCmdFillBuffer` → 导入的宿主内存** | **11.34 GB/s** | 5.92 ms |
| **`vkCmdCopyBuffer`：导入宿主内存 → 显存** | **10.99 GB/s** | 6.11 ms |
| **`vkCmdCopyBuffer`：显存 → 导入宿主内存** | **11.06 GB/s** | 6.07 ms |
| **CPU `memcpy`（对照）** | **20.13 GB/s** | 3.33 ms |

**正确性在 64 MiB 依然成立**：`last fill wrote 0x22222222; host tail reads 0x22222222`

**⇒ §4.2 的怀疑成立：86.5 GB/s 是缓存假象。真实值 11 GB/s，正好是 PCIe 的实际带宽。**

**⇒ 而且 CPU memcpy（20 GB/s）比 GPU 走导入路径（11 GB/s）更快。**
**这条路不是带宽优势。**

## 六、它真正的价值：把慢得要死的 copy-back 换成直接访问

| | 现在（D3D12 路径） | 导入路径 |
|---|---|---|
| copy-back 耗时 | **167–252 ms / 帧**（§22.1） | 同量数据 = **5–11 ms** |
| 搬运量 | 51–125 MB / 帧 | 同 |
| **有效带宽** | **0.2–0.75 GB/s** | **11 GB/s** |

**现在的 copy-back 有效带宽只有 0.2–0.75 GB/s**——它花在「比较 5 万 piece、等卡、
合并」上，不在传输上。**导入路径给 11 GB/s，约 20 倍。**

⇒ **这条路的价值不是省内存，是把那个慢得离谱的同步机制整个去掉。**

## 7.1 ⚠️ 一个必须处理的警告

```
host memory (locked so it stays resident)
  67108864 bytes at 0x20bb0fc0000, locked: false     ← VirtualLock 失败
```

**`VirtualLock` 返回 false，页没锁住。** 真实使用时若被换出，GPU 访问会灾难性变慢。
**后续设计必须处理这一点**（提权、或把导入区域控制在可用工作集内、或接受并监控）。

---

## 8. ★★ 阶段②的结论：**旁路未成立**（2026-11-26 20:00，三轮试尽）

### 8.1 想验证什么

如果「D3D12 继续画、Vulkan 只负责内存」能行，就**不需要重写 62,023 行**，只需几百行胶水。
关键一步：**Vulkan 分配的显存能否导出成 D3D12 能打开的句柄。**

### 8.2 得到什么

| 步骤 | 结果 |
|---|---|
| Vulkan 分配 device-local、可导出内存（type 1，4 MiB） | ✅ |
| `vkGetMemoryWin32HandleKHR` | ✅ **有效句柄**（1404 / 1420，非 0） |
| Vulkan 报出的 adapter LUID | `0x14bb4` |
| DXGI `EnumAdapterByLuid` + `D3D12CreateDevice` 在同一 LUID | ✅ 成功 |
| **`ID3D12Device::OpenSharedHandle`** | ❌ **三次全部段错误** |

三次分别是：
1. 无 `VkMemoryDedicatedAllocateInfo`、D3D12 用 `None` 自选 adapter → 崩
2. 加 dedicated、同 LUID adapter → 崩
3. 试 `ID3D12Heap` 与 `ID3D12Resource` 两种打开目标（实为同一调用）→ 崩

**而且「导入的宿主内存」（第 68 轮）连句柄都拿不到（返回 NULL 0）。**

### 8.3 我的判断

**「旁路」这条路，我不再往下试了。** 理由不是「一定不可能」，而是：

- **三次同样的崩溃，说明我还没摸对 API 用法**；继续试就是在猜
- 而**另一条路（全量换 Vulkan 后端）是几个月工程量**，40 轮做不完
- **继续在这上面耗轮次，不如把已有的硬结果交给下一个接手的人**

**诚实的表述是：「旁路未成立（未验证成，也未证死）」**，不是「不可行」。
要往下走，需要拿一份 NV 官方 interop 示例逐行对照，或者用 RenderDoc/调试层
抓 `OpenSharedHandle` 的 HRESULT——**那需要装工具，不是纯代码能解决的**。

---

### 8.4 又试了两次（第 71–72 轮），仍然没有 yes/no

| 尝试 | 结果 |
|---|---|
| 装 Vectored Exception Handler 抓异常码 | 处理器装了，但**崩溃不经过第一次机会异常**，拿不到码 |
| 把句柄类型从 `OPAQUE_WIN32` 换成 **`D3D12_HEAP`**（这才是给 D3D12 用的类型名） | **仍然段错误**（handle 1104 拿到了，`OpenSharedHandle` 照崩） |

**累计五次 `OpenSharedHandle` 崩溃，全部没有 HRESULT、没有异常码。**

**我停止在这一步。** 理由：
- 系统里**没有 D3D12 调试层**（`d3d12sdklayers.dll` 不存在，要装 Graphics Tools）
- 没有 NV 官方 interop 示例可逐行对照
- **继续试就是第六次猜**，而我已经连续五次猜错

**诚实的状态：不能区分「我的用法错」和「驱动/API 不支持这个方向」。**
要区分，需要装调试层或拿到官方示例——**那是环境准备，不是这一阶段能解决的**。

---

## 9. 三个阶段的总账

| 阶段 | 结果 | 轮次 |
|---|---|---|
| ① 宿主内存导入 + GPU 直接读写 | **✅ 成立**（`0xDEADBEEF` 写进 2 MiB 宿主字节） | 66 |
| ① 真实带宽 | **✅ 11 GB/s**（PCIe 量级；CPU memcpy 反而 20 GB/s） | 67 |
| ① 导入内存共享给 D3D12 | **❌ 不能**（NULL 句柄） | 68 |
| ② Vulkan 显存共享给 D3D12（旁路） | **⚠️ 未成立**（句柄有效但打开崩） | 69–70 |
| ② 全量换后端 | 未开始，**需数月** | — |

**能确认的技术结论**：
**Vulkan 能消掉双份占用（导入可行），但代价是必须由 Vulkan 承担渲染。**
**D3D12 无法与 Vulkan 共享「标题的宿主内存」——这是 API 层的硬边界，不是实现问题。**

---

## 五、这一步意味着什么

**能省掉的东西**（对照现有的实测数字）：

| 现在 | 已有数字 | Vulkan 导入后 |
|---|---|---|
| 纹理 host 副本 | **5.2 GB**（其中 3.2 GB 渲染目标不可回收） | 卡直接读标题内存，**副本可去** |
| 卡上副本 + copy-back | 941 MB / 每帧 **167–252 ms** | 不必存在 |
| 每帧检查标题内存 | 6,700–8,500 MB，**98% 无变化** | 不必存在 |
| in-place 死路 | 四条全关 | **第五条打开** |

**代价**（诚实说）：`victory-gpu` **62,023 行**，`host.rs` 10,026 行，
`ID3D12Resource` 出现 **232 处**。**全量换后端是几个月的工作量。**

---

## 六、诚实的现状判断

- **D3D11 不可行**：它也没有导入任意宿主内存的能力，换过去只失去控制力
- **Leonida CE 本身还没进世界**（法务条款后约 2 分钟丢 GPU），落后我们
- **Vulkan 这条路的地基（导入）已经证实**，但「GPU 读写」还差最后一段验证
- **全量重写不现实**；可行的是「Vulkan 旁路」——只让需要 in-place 的那部分走 Vulkan，
  其余保持 D3D12（需要 D3D12↔Vulkan 共享句柄，复杂度未知）
