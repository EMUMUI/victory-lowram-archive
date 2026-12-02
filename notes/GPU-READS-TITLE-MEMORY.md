# GPU 直接读标题内存：验证结果与实测边界（2026-11-27/28）

> 目标：让 GPU 直接读游戏（标题）自己的内存，消掉本层约 5 GB 的纹理副本。
> 状态：**机制已验证到可实施的程度；但这条路救不了 13–14 GB 的总目标，缺的是显存。**
> 全部结论有实测数字或单元测试支撑，标注了「实测 / 推断」。

---

## 一、已交付的代码（都在，且测试通过）

| 位置 | 内容 | 验证 |
|---|---|---|
| `victory-formats::texture::Layout::axes_bits()` | 三个轴的「地址位列表」 | 编译 + 测试 |
| `Layout::offset_from_bits(mip,x,y,z)` | 不查表、纯位折叠的字节偏移 | 20,000+ texel × 6 种布局，与 `offset()` 全一致 |
| `Layout::sample_bilinear(mip,u,v,texel)` | 手写双线性 + 边界钳制 | 平面/斜坡/边界 + 289 点与独立定义逐通道比对 |
| `crates/victory-gpu/src/inplace.rs` `a_shader_folds_the_same_addresses_as_the_reference` | **真在 WARP 上跑 HLSL**，位折叠算地址 | 3 种布局 × 1024 texel 全一致 |
| `a_shader_gathers_the_same_texels_detile_produces` | shader 式取址 == `detile()` 产出 | 5 种布局 × 各 mip 逐 texel 一致 |
| `xmem::say_pool()` + `VICTORY_POOL_WHY=1` | 页池「发出 / 曾映射」计数 | 实测出数 |

**这四件事合起来证明：控制台 swizzle 的取址可以完全用位运算表达、可移植到 HLSL、且与现有实现逐字节等价。**
（这就是「GPU 自己算地址去读标题内存」的前提。）

### 生成 HLSL 的形式（已验证可编译可运行）

```hlsl
// 位位置作为字面量内联，不查表。以 x 轴为例，bit 列表 [0,1,2,3,8,9,10,11]：
uint fx = (((x >> 0u)&1u) << 0u) | (((x >> 1u)&1u) << 1u) | ... ;
uint off = (((y / bh) * bpr) << log2) + ((x / bw) << log2) + fx + fy;
```

**踩坑**：`[RootSignature]` 里带 `RootConstants(...)` 在这台机器上 `CreateRootSignature` 返回
`0x80004005`（两种写法都失败）。**把常量内联成字面量、只留 `UAV(u0)`** 就通过。

---

## 二、三条被实测否掉的假设（别再走这三条）

### ❌ ① 多段 placed buffer 吃下「holes」

想法：一个 4 MiB 窗口跨多个 section，就放多个 buffer 拼起来。
**不成立**：`Shadow::gpu(address) = self.gpu + (address - self.start)` 是一个地址对应**一个** GPU VA，
而 `draw.rs` 的顶点/索引/常量/描述符绑定拿的是**单个 `BufferLocation` + 一段长度**。
跨 section 的区间 GPU 地址不连续，单个 buffer 表达不了，绑定点也没法把一个 draw 拆两段。

### ❌ ② 分页 bump 分配器解决分散

想法：`left.min(chunk)` 让单页分配占掉一整个 64 KiB section，是分散的元凶。
**实测否定**：改成 `Pool`/`take_page()` 从共享的 `chunk` 大小 section 里 bump 分配后：

| | 改前 | 改后 |
|---|---|---|
| holes 拒绝 | 362 / 1,452 MB | **364 / 1,468 MB**（没动） |
| scattered | 11 / 52 MB | 2 / 4 MB（好转） |

**真因**：窗口底下那 64 页是标题在**不同时刻**分配的，中间夹着成千上万次别的分配。
「一窗一 section」要求分配器事先知道窗口位置——它不知道。

### ❌ ③ `SHARED` 系统内存 heap + 映射进标题地址空间

想法：开一个可共享的 `CUSTOM/L0/WRITE_BACK` heap，放纹理，再把它的内存映射进标题的地址空间，
做到「两个池子看起来像一个」。

**实测**：
```
a shared system-memory heap: REFUSED 0x80070057        ← CreateHeap(SHARED) 被拒
（同一类型 Flags=NONE 的 heap：创建 ok，可放 buffer，可放 纹理）
```
**⇒ 共享句柄拿不到，「映射回标题地址空间」这一步失去前提。**

---

## 三、三条确认的硬约束

| 约束 | 实测证据 | 能否绕过 |
|---|---|---|
| 从应用内存开的 heap **只允许 buffer** | `ALLOW_ONLY_BUFFERS` 是 **vkd3d 自己写死的**（`device.c:7571`/`7663`），我们可改；微软运行时则固定 | 改 vkd3d 可放**纹理**，但见下一条 |
| **Xbox swizzle ≠ PC 布局** | 布局普查：linear 仅 **0.27%**（1,276 MB / 481,000 MB），其余 4 KiB/64 KiB swizzle | 只能 shader 侧自己解（已验可行） |
| **8 GB 显存装不下工作集** | VRAM budget 7,127 MB / 已用 5,706 MB / 剩 **591 MB**；世界态 GPU 工作集约 10 GB | **换卡才行** |

**注意第一条的更正**：我一度说「API 挡死」不准确。准确说法是——
**API 那层能改（vkd3d 是我们的），真正挡死的是布局**；而布局挡不住 shader 解码，只挡不住硬件采样器。

---

## 四、内存到底花在哪（实测，按区域）

一份完整的 `copystat memory map`（run 20261128-013803，世界加载后）：

```
the title's page pool (mapped, 1 GB+)      6,236 MB   (   0 MB in memory)   ← 惰性，不占物理内存
views of the title's pages (mapped)        7,723 MB   (4,370 MB in memory)   ← 大头
the title's heaps (private)                4,665 MB   (1,973 MB)
write-combined (buffers shared with card)  7,871 MB   (1,717 MB)
windows of title memory + 4 MiB allocs     2,167 MB   (2,129 MB)
other private allocations ≥1 MB            3,767 MB   (3,620 MB)
process heap segments                        636 MB   (  625 MB)
```

**两条被这份数据推翻的判断：**
- ❌ 「6.1 GiB 页池全提交很浪费」→ 实测 **6,236 MB 只保留地址空间，0 MB 在内存**（`SEC_RESERVE` 本来就是惰性的）。
- ❌ 「转译层在堆积数据」→ `VICTORY_RESIDENCY_WHY=1` 实测：5,707 张纹理**全部在 100 ms 内被采样过**，
  「10 秒没用」「从未用过」都是 **0 MB**。**没有可回收的闲置。**

**真正的账**：世界态 private 21.37 GB = 标题自己 13.13 + host textures 5.05 + host copies 3.14 + staging 0.06。
**13.13 GB 是游戏的账（≈ 主机 13.5 GB 预算），8.24 GB 是我们的账。**

---

## 五、因此能到多少

```
内存上限 = 标题自己 + max(0, GPU 工作集 − VRAM 可用)
```

| 场景 | 转译层 | 总内存 |
|---|---|---|
| 现在（8 GB 卡） | 4.75 GB | 18–21 GB |
| 8 GB 卡 + 驻留管理调好 | ~3 GB | 16–17 GB |
| **>=12 GB 显存** | **≈ 0**（副本全在显存） | **≈ 13 GB（原生水平）** |
| shader 解码全做（8 GB 卡） | 纹身副本 → 0，但采样仍读写显存 | 仍受显存限制 |

**⇒ 13–14 GB 的天花板是显存，不是代码。**

---

## 六、提交版 `DKING-GTA6-3070` 的对照（供参考）

同一个用户包在**我们这台机器**上实测（`run_submitted.ps1`，用自己的 exe + 自己环境 + `--console series-s`）：

- 外景 **15.4 / 16.8 fps**（843 / 837 draws），室内 **27.3 / 27.5 fps**（111 / 115 draws）
- private 峰值 18.02 GB（被我设的 18 GB 上限拦下），常驻 7.8–17 GB

**它内存低的原因（实测）**：它有两个**我们树里不存在**的实现——
- `victory_hle::modules::xmem::soft`（`VICTORY_SOFT_VIEWS=copies`）：页映射只记账、按需落实。
  日志 `reads from the books 6.9 GB` / `made real` ≈ 0，正对应我们那 4.37 GB 的 "views in memory"。
- `VICTORY_PIPELINE_BOOK`：加载期提前排队编译 pipeline，丢帧少得多。

**但它同时是黑屏的**：`dropped 894–1981/frame without a host pipeline`，另有
`pipeline creation method that is not implemented: slot=0x218 / 0x1c8`（这两个槽位它没实现）。
**⇒ 它的 7.8 GB 不能当成绩单——画面没渲染出来的运行当然省内存。**

---

## 七、看门狗：我把它配废过两次，都已修正

| 事故 | 原因 | 修法 |
|---|---|---|
| 黑屏重启 #1 | `-GraceSeconds` = 总时长 ⇒ 常规下限全程失效；`MaxPrivateGB=26` 在 31.6 GB 机器上无效 | `MaxPrivateGB` 默认 26→15；commit 底线下沉到宽限期（除非 `-TrustGrace`） |
| 卡死重启 #2 | `VICTORY_BAKE_TEXTURES_MS=10000` 制造加载期突发；下限 `3.5 GB` 等它出手时已晚 | 下限提到 `MinFreePhysGB 6 / MinFreeCommitGB 15 / GraceFloorGB 5 / MaxPrivateGB 15` |

**教训**：宽限期不是「关掉看门狗」；默认值要按机器算。

---

## 八、下一步（按收益排序）

1. **驻留管理**（本机唯一还有 GB 级空间的地方）：现在 `victory-gpu` 里 `MakeResident`/`Evict`/`SetResidencyPriority` **一次都没出现**。
   显存只剩 591 MB 而 5 GB 纹理在内存里，正是没人管驻留的结果。
2. **移植 `soft views`**：把「views in memory」那 4.37 GB 变成按需落实。**风险是语义正确性**，须先量「映射了但没碰」的比例。
3. **shader 侧解码**（本文件 §一 已备好数学与 HLSL 形式）：能把 2.68 GB 纹理副本降到 0，**代价是丢硬件过滤 + 帧率**。
4. **换 >=12 GB 显存的卡**：唯一能让总内存回到 13 GB 的路。

---

## 八·二、更正：BC 解码**没有**现成实现可复用

上一版这里写过「BC 解码可复用 `bcpack`」。**这是错的**，已核实：

- `victory-formats::bcpack` 解的是 **DirectStorage 的 BCPack 压缩流**（12/16 条 rANS lane、
  静态模型、回指字典），**不是 BC1–BC7 的块格式本身**；
- **CPU 侧没有任何 BC 块解码器**，因为从来不需要——`BC7_UNORM` 这类格式直接交给显卡硬件解码。

**⇒ shader 侧解码要新写的东西比预想多得多：**

| 要新写 | 说明 |
|---|---|
| BC1 / BC4 / BC5 解码 | 端点插值、块内索引 |
| **BC7 解码** | 8 种 mode，每种不同位布局 + 分区表 |
| 各向异性过滤 | 8–16 tap |

**成本从「接一下」变成「以周计的新子系统」**，且做完后仍受 8 GB 显存限制（§五）。
`Layout::sample_bilinear` 只是这套东西里最小的一块。

---

## 九、测试套件的已知噪声（别再被它骗）

整套 `cargo test -p victory-gpu --lib` 约 1/5 概率**整个进程访问违例**（`0xc0000005`），
崩溃前的最后输出总在 `profile::tests::the_sampler_finds_threads_and_writes_its_files`。

**根因（推断，边界清楚）**：`profile` 的栈遍历会去 walk **其它线程**的栈，并行跑时目标线程可能在退出中。
该测试自身的三个线程**都 join 了**，所以不是线程泄漏。

**⇒ 影响范围**：`profile` 只在设了 `VICTORY_PROFILE` 时启用，**对游戏稳定性影响小**；
但它让「测试全绿」只有约 80% 可信 —— **判断要看具体测试名，关键的单跑**。

---

## 十、跑局纪律（血换的）

- **一律走 `scripts/run_guarded.ps1`**；`play_correct.bat` 没有看门狗，曾跑飞 5 分钟 10.94 GB。
- **不要一次改两个变量**：本项目已有多条结论因同时改两处而错误归因。
- **内存只在同 draws 下比较**（菜单 3–12，世界 3,000–10,000）；否则比的是加载量。
- 抓帧大小当进度：`6 KB` 纯色/黑、`<100 KB` 早期、`0.2–0.6 MB` 加载图、`1–2 MB` 世界、`4 MB` 菜单拼图。
- **`.bat` 必须 CRLF**；PowerShell/Python 的路径转义会吃字符（本轮又踩一次，`scripts\run_guarded.ps1` 被吃成 `scriptsun_guarded.ps1`）。
---

## 十一、★ series-s 是把画面弄黑的原因（2026-11-28 实测，A/B 对照）

**结论先行：`--console series-s` 省 5.9 GB 内存，代价是画面全黑。不要用。**

| 档位 | 私有内存 | draws 峰值 | 抓帧 |
|---|---|---|---|
| `series-x` | 17.95 GB | 2,558 | **黑 52 / 世界尺寸 150 / 菜单尺寸 32**（有画面） |
| `series-s` | 15.5 GB | 3,192 | **906 张全黑，且字节数完全相同（1,586 B）** |

**证据**：`scripts/logs/cap-seriesx/` 的 `frame-688.png`（4.4 MB）是完整的 GTA6 菜单拼图；
`cap-1536/`、`cap-nowave/` 是 series-s 档下的抓帧，全部 1,586 字节纯黑。

**⇒ 「296 帧字节数完全一致」说明呈现源从头到尾是同一张空纹理**，不是内容相近。

### 这解释了 DKING 提交版为什么也黑

它也用了 `--console series-s`。**它 7.8 GB 的低内存是用画面换的，不能当成绩单。**

### 我的方法错误（记录以免重犯）

我先把 `series-s` 当「最大收益」固化进 `play_vkd3d.bat`，**只量了内存、没量画面**。
改档位/改显存额度这类配置，**必须同时验证内存与抓帧**，否则会把「画面没了」当成「优化成功」。

### 顺带确认的两条

- **`VKD3D_WAVE_RELAX=1`（我们给 vkd3d 打的第三处补丁）是有效的**：关掉后三个 `WaveSize(64)`
  compute 又被拒，draws 从 3,192 掉到 8。**它不是黑屏的原因**（带不带都黑）。
- **`CARD_ROOM_FOR_TARGETS_MB` 越小、draws 越高**（实测 3072→1,041、2048→2,262、1536→3,192），
  因为省下的显存给了纹理队列。但**在 series-s 档下这个收益是虚的**（画面本来就黑），
  需要在 series-x 档上重新量。

---

## 十二、★ 驻留管理器这条路走不通（2026-11-28 读 vkd3d 源码 + 实测）

**结论：vkd3d 的 `MakeResident`/`Evict` 只是「显存优先级提示」，不是真正的驻留控制。原来判断它「还有 GB 级空间」是错的。**

### 证据一：vkd3d 的实现只有两类操作

```c
// device.c d3d12_device_MakeResident
priority.residency_count++;
vkSetDeviceMemoryPriorityEXT(device->vk_device, memory, vkd3d_convert_to_vk_prio(priority));

// device.c d3d12_device_Evict
now_evicted = (0 == --priority.residency_count);
if (memory && now_evicted)
    vkSetDeviceMemoryPriorityEXT(device->vk_device, memory, 0.0f);
```

**没有任何“立刻驻留/立刻驱逐/搬数据”的调用。** Vulkan 的 `VK_EXT_pageable_device_local_memory`
只提供 `vkSetDeviceMemoryPriorityEXT`（优先级提示），去留由驱动决定。

### 证据二：本卡能力是真的，但帮不上

`vulkaninfo` 实测：`VK_EXT_pageable_device_local_memory` rev 1、`pageableDeviceLocalMemory = true`。
vkd3d 的 `allows_dynamic_residency` 条件（committed resource）：
```c
pageableDeviceLocalMemory && mem.chunk == NULL /* 非子分配 */ && (DEVICE_LOCAL)
```
我们的 host texture 是 `CreateCommittedResource` + `HEAP_TYPE_DEFAULT`，条件**全部满足**，所以调用返回 S_OK——
**但这只说明“优先级设成功了”，不说明内存会降**。

### 证据三：实测——调用成功，内存不降

新增探测 `VICTORY_RESIDENT_ALL=1`（`resource.rs::make_resident_all`，每秒把在册 host texture
全部设同一优先级）：

```
objects: 2 → 68 → 365 → 436 → 480 …（98 次，每秒一次）
拒绝：0 次                      ← 每次都成功
host textures: 3,983 → 4,226 MB ← 继续涨，没降
private 峰值 19.14 GB           ← 比不开探测更高
```

**原因：所有纹理设成同一个优先级 = 没有区分，驱动没有理由做任何移动。**

### 更根本的：即使做了冷热分级也没用

- 优先级只能决定「压力下先保留谁」，**不能把超额的工作集变没**；
- 而且实测**没有冷纹理**：5,707 张全部在 100 ms 内被采样，闲置 0 MB（见 §四）。
- **⇒ 纹理工作集 ≈ 4 GB，显存扣掉 render target 后约 4 GB，正好压线——溢出到系统内存是必然结果。**

### 那剩下的真选项只有三条

| 方案 | 能省 | 代价 |
|---|---|---|
| 降低纹理工作集（低 mip / 小分辨率） | 最多 4 GB | 画质下降，必须帧哈希校验 |
| GPU 直接采样标题内存（shader 解 swizzle） | 2.7 GB 纹理副本 | 手写 BC 解码、失硬件过滤；linear 仅 0.27% |
| 换 ≥12 GB 显存 | 全部 | 硬件成本 |

**⇒ 在 8 GB 显存 + 6–8 GB 内存目标下，前两条都做不到「既省内存又不降画质」。这是硬约束。**

### 留下的代码

`crates/victory-gpu/src/resource.rs::make_resident_all()` + 每小时 sweep 调用，
由 `VICTORY_RESIDENT_ALL=1` 控制，**默认关**。保留它作为可复现的探测手段，不再当作优化方案。

---

## 十三、★ BVH 终于起来了：一处转换器缺口，五处修改（2026-11-28）

**结论：`the ray-tracing structure builder runs: all of its programs have host pipelines pipelines=53`。**

### 堵塞点（证据链）

```
shader does not translate: compute f133e35efed2a48a
  error=GFX10 code at 0x1eb4: a lane mask exchanged where not every lane runs
→ Progress::Failed（今天加的 making/failed 分离正好抓住：missing=3 making=0 failed=3）
→ builder_runs() 走 failed>0 → b.off = true
→ BVH 的 53 个 stage 全不跑 → 每帧丢 335–1,481 个 draw
```

### 五处修改（全在 `victory-shader`，默认关，靠 `VICTORY_WAVE_LOCAL=any` 开启）

| # | 位置 | 内容 |
|---|---|---|
| ① | `emit/mod.rs`（`exact_only`） | `VICTORY_WAVE_LOCAL=any` 时不把它设为真，最后手段得以执行 |
| ② | `lower.rs` `exchange` 分支 | `local_any` 时接受 lane mask、不跨半波交换 |
| ③ | `lower.rs` `waveAnyTrue` 分支 | 同上 |
| ④ | **`lower.rs` `s.wave_size = Some(wave)`** | **`LOCAL_WAVES` 时声明 32——这是真正的堵点** |
| ⑤ | `lower.rs` 常量 lane mask | `local_any` 时按半波内 lane 编号取位 |

**第 ④ 条是决定性的**：所有 local 形式都能生成，却都报 `wave Some(64)`，被
`done()`（要求 `wave != Some(64)`）判为失败。改成声明 32 之后
`local waves (APPROXIMATE, any mask), without early-outs: wave Some(32)` 才被接受。

### 代价（必须记住）

这些 shader 的跨 lane 结果按「每个 32 波各算各的」，**不等于控制台的 64 波**。
⇒ **BVH 可能有细微偏差 ⇒ 光追阴影/反射可能不完全正确。** 所以是开关，不是默认。

### 副作用：内存更高了

BVH 起来后峰值 private 到 **20.52 GB**（空闲物理跌到 1.87 GB，被护栏拦下）。
**功能完整与内存目标（6–8 GB）方向相反。**
