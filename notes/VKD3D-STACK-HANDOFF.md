# 自研 D3D12 栈（vkd3d-proton + 自写 dxgi）交接文档

> 2026-11-27 下午。目标：GTA6 在本机（RTX 5060 8GB / 31.6GB RAM）上跑起来、加载快、帧率到位。
> 这份文件回答：**做到了什么、还差什么、下一步从哪下手。** 全部结论都有实测数字或截图。

---

## 一、这套栈是什么

```
victory.exe
 ├── d3d12.dll      ← vkd3d-proton 3.2.0（我们自编，含 2 处修改）
 ├── d3d12core.dll  ← 同上
 └── dxgi.dll       ← 我们写的（281 KB）
       ├── dxgi.cpp      IDXGIFactory4 / IDXGIAdapter4 / IDXGISwapChain4
       ├── adapter.inc   适配器（Vulkan LUID）
       ├── sysmem.cpp    显存数字（按完整路径调系统 dxgi.dll）
       └── vkd3d_bridge.c 唯一碰 vkd3d 私有接口的地方（C，吃它自己的 MIDL 头）
```

**部署位置**：`E:\victory-fork\target\diag\`。**删掉这三个 DLL 即回到微软 D3D12**，`play_correct.bat` 不受影响。

**启动**：`play_vkd3d.bat [秒数]`（vkd3d 路线）／`prewarm.bat`（离线预热）

---

## 二、修好的 6 个坑（每个都有证据）

### ① `QueryInterface` 缺 `AddRef` → use-after-free

**症状**：崩溃地址每次都变（`0x0`、`0x7FF8AC940028`、`0xFFFFFFFFFFFFFFFF`、堆地址、libstdc++ 的 `d_substitution`），**调试器下不崩**。

**真因**：COM 规范要求成功的 `QueryInterface` 交出一份计数引用。返回 `this` 不 `AddRef` ⇒ victory `.cast::<IDXGISwapChain3>()` 后释放原接口 ⇒ 对象销毁 ⇒ 悬空。

**修**：三个类的 `QueryInterface` 都 `AddRef()`。

### ② `GetCurrentBackBufferIndex` 返回常量 → 闪烁黑屏

**真因**：vkd3d 在 3 张图像间轮转，恒返回 0 时只有 1/3 的帧被画。
**修**：转发 `IDXGIVkSwapChain::GetImageIndex`。

### ③ `QueryVideoMemoryInfo` 返回全零 → victory 淘汰失效、内存 27.5 GB

**真因**：victory 用这个数字决定淘汰。看到「显卡永远空」⇒ 永不释放 ⇒ 全堆内存。

**修**：`sysmem.cpp` 按完整路径 `LoadLibraryW(System32\dxgi.dll)`，用**微软自己的** `IDXGIAdapter3::QueryVideoMemoryInfo`。**自动适配任何显卡/驱动/系统语言，无写死数字。**

**效果**：`private` 峰值 24.87 → 13.0 GB；物理剩余 1.27 → 14.4 GB；`host copies` 3477→178 MB；`host textures` 9199→2658 MB；`staging` 1083→7 MB。

### ④ vkd3d 拒绝空 blob → pipeline 库永不保存（加载慢的主因）

**真因**：`cache.c` 的 `if (!blob_length && blob) return E_INVALIDARG;`。victory 传 `&[]`，windows-rs 把它转成**非空的悬空指针** + 长度 0 ⇒ 踩这条 ⇒ `CreatePipelineLibrary` 失败 ⇒ `library()==None` ⇒ 每次从零编译 ~1,400 个 pipeline。

**修**（`libs/vkd3d/cache.c`）：改成只在 `blob_length && !blob` 时拒绝，并把 `!blob_length` 时 `blob = NULL`。**与微软运行时行为一致。**

**效果**：`host-pipelines.bin` 从「不存在」到 **950 MB**；`made` 从 1713 → **2**，`loaded` 1178。

### ⑤ 两套缓存互斥 → 用 `VKD3D_SHADER_CACHE_PATH=0`

**真因**：vkd3d 一旦启用全局缓存就强制 `GLOBAL_PIPELINE_CACHE`（`device_workarounds.c:448`），使应用侧 `ID3D12PipelineLibrary` 存不了 blob。

**修**：`VKD3D_SHADER_CACHE_PATH=0`（vkd3d 内置开关，无需改源码）。

### ⑥ 渲染目标空间给太小 → 显存只用 0.7 GB

**真因**：`VICTORY_CARD_ROOM_FOR_TARGETS_MB=512`（之前修微软 D3D12 黑屏纹理时设的）。源码注释实测：世界需要 **2,255–3,100 MB**。512 ⇒ 纹理队列被拒 ⇒ 全退回宿主内存。

**修**：vkd3d 路线用 **3072**（`play_correct.bat` 保持 512，那条路是对的）。

**效果**：显存 **0.7 → 5.7 GB**（71%）。

### ⑦ diagnostics feature 一直没编进去 → 抓帧/devlog 全失效

**真因**：`diagnostics` 是显式 feature，`cargo build --profile diag` 不带它。
**修**：`cargo build --profile diag -p victory --features diagnostics`。
**效果**：devlog 2.6 MB/趟、抓帧 328 张/趟。

### ⑧ BVH 构建器默认关 → 每帧丢 1,757 个 draw

**真因**：光追结构构建器默认关闭（`pipeline.rs:222` 注释：`and only with VICTORY_BVH_BUILDER=1`）。世界依赖它。

**修**：`VICTORY_BVH_BUILDER=1`。

**效果**：丢弃原因从
```
1,974.4/帧  being made
1,757.0/帧  a stage of the ray-tracing structure builder，which is off
  0.3/帧    compute f133e35efed2a48a
```
变成
```
3.4/帧  being made
```

---

## 三、现在的真实状态

| 项 | 数据 | 判定 |
|---|---|---|
| 交换链 / Present | 39,328 次，0 失败 | ✅ |
| GetBuffer | 39,292 次，0 失败 | ✅ |
| 纹理回读 | 逐位正确（64/127/191） | ✅ |
| **世界渲染** | G-Buffer 完整（建筑/汽车/街道/法线） | ✅ |
| **GPU 在工作** | 世界帧 **88.3 ms** GPU 时间 | ✅ |
| vkd3d 提交开销 | **0.0002 ms/draw** | ✅ 不是瓶颈 |
| pipeline 库 | 950 MB，made=2 | ✅ |
| 显存占用 | 0.7 → **5.7 GB** | ✅ |
| 加载期内存 | 12.3 GB，物理剩 13.2 GB | ✅ |
| **进世界后内存** | **19.4–20.5 GB** | ⚠️ 未解决 |
| **帧率** | 1.49 ms/draw（微软 D3D12 是 0.06） | ⚠️ 未解决 |
| **黑屏** | 部分帧最终纹理全黑 | ⚠️ 未解决 |

---

## 四、黑屏的证据链（这是最有价值的产出）

**同一个世界帧（`frame-3469`）的三张图：**

| 文件 | 内容 | 说明 |
|---|---|---|
| `frame-3469-238-...-2560x1440-f24.png` | **天空、路灯、地平线、路牌** | 世界颜色 target ✅ |
| `frame-3473-104-...-2560x1440-f28.png` | **建筑、汽车、街道的彩色法线** | G-Buffer ✅ |
| `frame-3469.png` | **纯黑** | 最终合成纹理 ❌ |

**⇒ 世界渲染完整，最终合成纹理是黑的。**

**而丢帧原因清单（`VICTORY_BVH_BUILDER` 打开前）：**
```
1,974.4/帧  being made
1,757.0/帧  a stage of the ray-tracing structure builder，which is off
```
**⇒ 打开 BVH 后这两条清了（3.4/帧）。但还没跑出一趟「进世界 + BVH 开着」的组合来验证画面。**

---

### ⑨ GPU upload heaps 让标题崩在地址 0

**症状**：`unhandled exception 0xc0000005 at victory-image+0x23cf683 (write 0x0)`。同一份 exe 在微软 D3D12 下不崩。

**真因（推定为）**：vkd3d 报 `GPUUploadHeapSupported=true`，而 `gpu_upload_buffer` 会往这块「显卡内存经 ReBAR 映射」的地址写数据并做自检。这是整个项目里唯一「照单全信设备能力」的地方。

**修**：`VICTORY_GPU_UPLOAD=0`（`host.rs` 新增的开关）。

**效果**：崩溃 **1 → 0**，`0x23cf683` 不再出现。

**⚠️ 但这不解决 draws**：关掉后 draws 仍是 13，而微软是 6,954。**那是第二个独立问题。**

---

### ⑩ `VICTORY_PIPELINE_WORKERS=12` 饿死标题线程

**这是今天唯一一条可复现的「进不进世界」的因果。**

同一 build、同一配置，只改 worker 数：

| workers | 结果 |
|---|---|
| **12** | `draws` 卡在 **10**，从未离开菜单 |
| **4** | **4,850 / 5,496 / 4,556** draws，世界段 **350–535 ms**（三趟全部进世界） |

**真因**：6 核 12 线程全给编译，标题自己的加载线程和渲染线程拿不到 CPU。而编译的 pipeline
并不是这一帧在等的东西 —— 所以多给 worker 只买到更长的等待。

**修**：`VICTORY_PIPELINE_WORKERS=4`（已写进 `play_vkd3d.bat`）。

**⇒ 这一条也解释了之前「时好时坏」的随机性**：12 个 worker 时能不能进世界，
取决于调度运气；4 个时稳定。

---

### ⑨ ~~GPU upload heaps 让标题崩在地址 0~~ —— **归因错误，已更正**

**我原来的说法**：vkd3d 报 `GPUUploadHeapSupported=true`，`gpu_upload_buffer` 往 ReBAR 映射的地址写数据并自检，
所以崩；关掉（`VICTORY_GPU_UPLOAD=0`）后崩溃 1 → 0。

**更正（2026-11-27 16:20，控制变量后）**：**`VICTORY_GPU_UPLOAD=1` + `PIPELINE_WORKERS=4` 连跑三次，
崩溃 0 / 0 / 0。** 所以 `GPU_UPLOAD` 与崩溃无关。

**真正的原因是 ⑩（`PIPELINE_WORKERS=12` → 4）。** 当初我同时改了 `GPU_UPLOAD` 和 worker 数，
把功劳记在了错的那个上。

**教训：一次只改一个变量。** 今天有四次结论被自己的后续测量推翻，全部源于同时改了两处。

**`VICTORY_GPU_UPLOAD=0` 仍然留在 `play_vkd3d.bat` 里**，但理由变了：它不修崩溃，
只是让那 3 GB 的 window 副本不去碰一条没在 vkd3d 下验证过的路径。

---

## 五、下一步（按优先级）

### 5.0 最重要的那条线索：`WaveSize(64)` 被 vkd3d 拒绝

**vkd3d 的原始报错（`VKD3D_DEBUG=err` 打开即可见）：**
```
d3d12_device_validate_shader_meta:
  Required WaveSize range [64, 64], but supported range is [32, 32].
```

**用 `VICTORY_WAVE_WHY=1` 拿到了确切原因（一行一个程序）：**
```
WAVE64-WHY group=256 lds=true [LDS in a group over 32,
              an LDS read and write in one lane-branch region, v_readlane]
WAVE64-WHY group=64  lds=true [LDS in a group over 32,
              an LDS read and write in one lane-branch region]
```

**⇒ 这些 compute 着色器：线程组 64/256（超过一波）、用 LDS、在 lane 分支区域里同时读写 LDS。**

**`lower.rs:1303` 的降级门禁 `(console_lanes || one_wave && s.lds_dwords > 0)` 让它们进不去；
进去的又在 `1313` 的 `!crosses && (lds_dwords == 0 || group <= 32)` 失败，最终 `wave` 保持 64。**

**微软 D3D12 接受 `WaveSize(64)` 并自己兼容（所以微软路线 6,954 draws 不崩）；
vkd3d 严格按声明校验 ⇒ `E_INVALIDARG` ⇒ 那些 pipeline 建不出来。**

**⚠️ 我试过改 `host_max_wave()` 在 0 时返回 32 —— 结果更差（WaveSize 拒绝 2→6，被拒 pipeline 4→7），
已回滚。** 正确的修法是让 `1313` 的降级条件覆盖更多程序，**但那需要对着色器控制流做更深的分析
（LDS 在分支内的读写顺序 + group barrier 死锁风险），不是改一个常量能解决的。**

**另一个可行的绕法（未验证）：** 这些失败的 compute 如果都是后处理/降采样而不是关键路径，
那世界仍应能渲染 —— 而数据显示 `dropped` 只有 3.4/帧，说明**大部分 draw 已提交**。
所以「进不了世界」另有原因，见下。

### 5.1 对照实验（已做，结论硬）

同一份 `victory.exe`、同一配置，只换 `d3d12.dll`：

| 配置 | 崩溃 | 最大 draws | private 峰值 |
|---|---|---|---|
| **微软 D3D12** | **0 次** | **6,954** | 21.08 GB |
| vkd3d + 自研 dxgi | **崩在 `0x23cf683`** | 13–48（多数趟） | 18.4–20.5 GB |

**⇒ 崩溃与「进不了世界」都是 vkd3d 路线特有，不是标题本身。**

**崩溃点 `victory-image+0x23cf683` 反汇编是 MurmurHash3 + `and $0x3fffff`（4 MiB 窗口掩码）
⇒ 标题在算窗口哈希时用了地址 0 ⇒ 某个资源/视图的地址是空。**

### 5.2 其余待办

1. **`50 × a texture picked by index changed after its upload`** —— 纹理在描述符里被换掉，
   如果世界纹理在这条路上，画面就是错的。**这是下一个该查的。**
2. **跑一趟「BVH 开 + 进世界」并抓帧对比**（`play_vkd3d.bat 400` + `VICTORY_CAPTURE` + `VICTORY_CAPTURE_BACK=1`）。
3. **帧率**：1.49 ms/draw 是 victory 自己的开销（vkd3d 只 0.0002）。用
   `VICTORY_INDIRECT_WINDOW=1`、`VICTORY_WIDE_MERGE=1`、`VICTORY_THIN=1`；
   并查 `descriptor` 每帧扫 5,803 槽（99% 白扫）。
4. **内存 19.4 GB**：我们 GPU 层只占 1.3 GB，其余是标题自身 + 映射。要压到接近原生，
   必须动 `xmem` 的地址空间策略（`shortcut` 注释已承认统计口径不对）。

---

## 六、测量方法（这一条比任何单个修复都重要）

**同一个二进制、同一份配置，连跑三次的 `draws` 峰值：5,125 / 7,694 / 10。**

差异来自**加载时长和按键时机**，不是配置。所以：

- **单趟 `draws` 不能当技术指标。** 要判断一个改动，至少三趟，看能否稳定进世界。
- **`run_guarded.ps1` 默认每 25 秒按一次 ENTER**，而标题的「开始」和「暂停」是同一个键 ——
  按多了会把「开始」抵消成「暂停」，那一趟就永远停在 10 个 draw。
  `-KeyAt 60,95` 可以改成固定时刻（本次试的 60/95 秒 **不对**，那时菜单还没出现）。
- **不按键时 `draws` 一直是 3–11**（停在菜单），这是正常的。
- 抓帧文件大小可以当「到哪一步」的快照：**6 KB = 纯色/黑**、**35 KB = 早期画面**、
  **1–2 MB = 世界**、**4 MB = 菜单背景画**。

**下次要做的第一件事**：用 `VICTORY_CAPTURE` 跑一趟**不按键**的，从抓帧文件大小找出
「菜单出现」的帧号，再按它反推时间给 `-KeyAt`。这样按键时机就有依据，不靠猜。

---

## 六·三、内存构成：第一次算清（2026-11-27 下午）

**以前只知道 `private 20 GB`，不知道谁占的。现在拆开了（新加的日志行 `memory, the title's own:`）：**

```
private 总计              20,112 MB
  ├─ 标题自己             12,966 MB   ← 与 Xbox 原生预算 13,500 MB 吻合
  └─ 本层镜像              7,145 MB
       ├─ host copies       3,934 MB   ← 标题 buffer 的宿主副本（为了检测标题写了什么）
       ├─ host textures     3,174 MB   ← 标题纹理的宿主副本
       └─ staging              37 MB
```

**⇒ 标题自己没有超支（13.0 vs 预算 13.5）。多出来的 7.1 GB 全是这层做的副本。**

### 压过的东西（都有数）

| 改动 | 效果 |
|---|---|
| `VICTORY_CARD_BUFFERS_MIN_KB=64` | `host copies` 4,428 → 3,851 MB（**−577 MB**） |
| `VICTORY_CARD_BUFFERS_MB` 3072（不是 5120） | 5120 反而多 528 MB —— **上限越高，副本总数越多** |
| `VICTORY_TEXTURE_BUDGET_MB` 512→256 | 只 −120 MB（它管的不是那 3 GB） |

**最低压到本层 6,907 MB。**

### ★ 但总量几乎没变（20.3 → 20.1 GB），原因很重要

**标题的内存是弹性的：我们这层少占一点，标题就多占一点。** 它按「可用内存」做流式预算，
看到 31.6 GB 物理内存就把能占的占满。**所以「压缩我们这层」不等于「压缩总占用」。**

**⇒ 要真正降到 13–14 GB，必须给标题一个「天花板」。**
`xmem` 里的 `WorkingSet { title_limit, title_used }` 就是为这个设计的接口
（`crates/victory-hle/src/modules/xmem.rs:965` 附近），**但实测标题从未调用它（0 次）**，
所以现在没有任何机制告诉标题「你只有 13.5 GB」。

**这是移植层的核心设计问题，不是配置能解决的。**

### 今天压内存时的意外收获

把 `CARD_BUFFERS_MIN_KB=64` + `CARD_BUFFERS_MB=3072` 打开后，**draws 从 5,334 涨到 9,827**（历史最高）。
小 buffer 进显存后，shader 的 load/store/atomic 不再跨 PCIe。

---

### ★ 追查结果：标题**不问**系统内存（否证，别再走这条路）

我原本判断「标题看到 31.6 GB 物理内存，所以把能占的占满」。**查完导入表，这个判断是错的。**

在标题镜像（`victory-image-2d3fbea0ca5034e7.dll`，120 MB）里搜 13 个内存相关 API：

| API | 出现次数 |
|---|---|
| `VirtualQuery` | 1 |
| `GlobalMemoryStatusEx` / `GlobalMemoryStatus` | **0** |
| `GetSystemInfo` | **0** |
| `HeapCreate` / `HeapAlloc` | **0** |
| `CreateFileMappingW` / `MapViewOfFile` | **0** |
| `SetProcessWorkingSetSize` / `OfferVirtualMemory` / `DiscardVirtualMemory` / `PrefetchVirtualMemory` | **0** |

**⇒ 标题根本不问 PC 有多少内存。它的 12,966 MB 就是按 Xbox 的 13.5 GB 预算用满的，正常。**

**⇒ 所以「给标题设天花板」是死路：它没有可被我们影响的预算接口
（`XMemGetWorkingSetStatistics` 实测调用 0 次，正是因为标题不问）。**

**⇒ 那 20 GB 里可动的只有那 7 GB 镜像，而且它是 victory 的架构决定的（见 §六·三）。**

---

### ★ 3.2 GB 的 window 副本：搬不动（实测）

最大的一块可压缩空间是 `host copies` 里 **3,212 MB 的「windows outside buffers」** —— 标题通过描述符
直接访问的 4 MiB 窗口，我们为每个窗口做了一份宿主副本。

`shadow.rs` 里有两条路把它省掉：
- `VICTORY_CARD_WINDOWS_MB`（默认 **0** = 全部拒绝）—— 给窗口上卡一个额度
- `VICTORY_WINDOW_UPLOAD=1` —— 窗口直接建在 GPU upload heap（CPU 通过 ReBAR 直接写）

**实测（`CARD_WINDOWS_MB=3072` + `WINDOW_UPLOAD=1` + `GPU_UPLOAD=1`）：**

```
windows outside buffers and the card's memory: so far 1 on the card (4 MB),
  0 turned down for the card's room, 0 for the most asked
```

**⇒ 只有 1 个窗口（4 MB）真的上了卡，其余 37 次既没成功也没记「被拒」**
（`window_upload_for` 返回 `None`，即 `gpu_upload_buffer` 内部创建或映射失败，那条路不记日志）。

**⇒ 在 vkd3d 的 GPU upload heap 上，这条路基本不可用。3.2 GB 搬不动。**

### 内存的最终账

| 块 | 大小 | 能压掉吗 |
|---|---|---|
| 标题自己 | **12.8 GB** | **不能，也不需要** —— 等于 Xbox 的 13.5 GB 预算，它按这个用满 |
| window 副本 | 3.2–3.4 GB | **不能** —— 实测评测只能搬 4 MB |
| host textures | 3.1 GB | 部分：`TEXTURE_BUDGET_MB` 512→256 只省 120 MB |
| host copies（buffer） | 3.9–4.2 GB | 部分：`CARD_BUFFERS_MIN_KB=64` 省 577 MB |
| staging | 40 MB | 已很小 |

**⇒ 全部可压缩空间约 700 MB：20.0 → 19.3 GB。离 13–14 GB 很远。**

**⇒ 结论：要接近原生，必须让「标题内存」与「GPU 资源」是同一块物理内存 ——
即移植层的地址空间重构，不是任何开关能到的。这就是用户从第一天起的判断，
现在它有了逐项实测的数字支撑（7.2 GB / 20.0 GB = 36%）。**

---

## 六·四、帧率：开关已榨干，瓶颈在拷贝粒度

### 一帧的构成（典型，2,925 draws / 456 ms）

```
456.3 ms/frame
  133.0 preparing  (copies 69.2 ms / 112.6 MB, textures 18.6 ms / 63.9 MB)
  107.1 on the GPU
  244.2 copying back (27.7 MB)          ← 最大单项
```

### copy-back 的归一化成本

| 配置 | ms | MB | **ms/MB** |
|---|---|---|---|
| `CARD_BUFFERS_MB=3072` | 87.6 | 17.3 | **5.06** |
| `CARD_BUFFERS_MB=5120` | 63.9 | 5.7 | 11.21（离群，样本仅 5.7 MB） |
| `CARD_BUFFERS_MB=5120` 复跑 | 82.4 | 20.5 | **4.02** |
| `+JOIN_COPIES=1` | 111.9 | 24.7 | **4.53** |
| `+JOIN_COPIES +WIDE_BACK` | 127.6 | 26.4 | **4.83** |

**⇒ 4.0–5.1 ms/MB 全在噪声内。`JOIN_COPIES` 和 `WIDE_BACK` 都没有改善，不采用。**

### 根因（源码注释给了确切数字）

`host.rs:4128` 附近：

> 每次拷贝在提交时**经内核**完成，一次调用搬约 **480 字节**，一帧 **14,042 次**（6.8 MB）。

**⇒ 244 ms 搬 27.7 MB ≈ 6 万次内核调用。慢的是调用次数，不是带宽。**

**⇒ 这是 `shadow.rs` 的拷贝粒度设计，不是开关能改的。**

### 想量的天花板：测不出来

`VICTORY_COPY_MODE=none`（跳过拷贝，只为计时）—— 跑出来 `draws` 停在 10，
**没进世界**：跳过 copy-back 后标题读不到 shader 写回的数据，卡在加载期。

**⇒ copy-back 是功能必需，不是可选开销。它的成本无法单独去掉，只能减少调用次数。**

### 唯一的正面结果

`CARD_BUFFERS_MB` 3072 → 5120 时，一趟里 copy-back 从 87.6 ms / 17.3 MB 降到 63.9 ms / 5.7 MB
（更多副本被 place 到显存，`place.is_some()` 时 `copy_back` 直接返回 0）。
但复跑没复现（82.4 ms / 20.5 MB），**差异在噪声内**。

---

## 七、日志在哪（每趟一个文件夹）

**每趟一个文件夹：** `E:\victory-fork\scripts\logs\run-<时间戳>\`
```
timeline.txt   每秒一行：phys/avail/commit/vram/private/ws/disk/fps/draws/frame/pipelines + 标题原始日志
devlog\        victory 分模块详细日志（2.6 MB/趟）
```
**另有：** `E:\victory-fork\target\diag\dxgi.log`（我们 dxgi 的每个入口调用）

**看门狗**（`run_guarded.ps1`）：宽限期底线 **1.5 GB**、常规 **2.5 GB**，杀之前把原因写进 `timeline.txt`。

---

## 七·二、构建命令

```bash
# vkd3d-proton
export PATH="/e/lua/mingw64/bin:/d/Python312/Scripts:$PATH"
cd /e/vkd3d-proton && ninja -C build-win64
# 交叉文件 build-win64-local.txt（原版用 x86_64-w64-mingw32-* 前缀，本机没有）

# dxgi.dll
cd /e/dxgi-min
x86_64-w64-mingw32-gcc -O2 -c -o vkd3d_bridge.o vkd3d_bridge.c \
  -IC:/VulkanSDK/1.4.363.0/Include \
  -I/e/vkd3d-proton/build-win64/libs/vkd3d-common/libvkd3d_common.a.p \
  -I/e/vkd3d-proton/include
x86_64-w64-mingw32-g++ -std=c++17 -O2 -c -o sysmem.o sysmem.cpp
x86_64-w64-mingw32-g++ -std=c++17 -O2 -shared -static-libgcc -static-libstdc++ \
  -o dxgi.dll dxgi.cpp vkd3d_bridge.o sysmem.o dxgi.def \
  -IC:/VulkanSDK/1.4.363.0/Include -ld3d12 -ldxgi -lole32 -luuid

# victory（必须带 diagnostics，否则没有 devlog 和抓帧）
cd /e/victory-fork
cargo build --profile diag -p victory --features diagnostics
```

---

## 八、踩过的坑（省得再踩）

- **PowerShell 字符串里的 `\n` 会被 heredoc 吃掉** ⇒ 改文件用 `edit` 工具，别用 python heredoc 写带转义的代码。
- **`Get-ChildItem | Sort LastWriteTime | Select -First 1` 拿的是最早的文件**，要 `-Descending`。
- **日志行会换行**，`Substring` 前先确认整行长度。
- **本轮我误读过日志**：把 `GetBuffer in: chain <ptr>` 的第二列当成 index，得出「索引永远是 0」的错误结论。教训：**读日志前先看打点代码在记什么。**
- **vkd3d 严格、微软宽容**：`blob_length==0 && blob!=NULL` 在微软那里能过，vkd3d 拒绝。遇到「微软能跑 vkd3d 不行」，先查这类规范细节。
