# Foxhound 技术参考（写给 lowram 优化用）

> 2026-12-02 编写。来源：`E:\foxhound`（readmet3xt-lab/foxhound，tag `v0.8.3`，commit `4caeda2`，2026-12-02，浅克隆）。
> 对照：`E:\victory-lowram`（HEAD `03f0002` + 当前未提交改动）。
>
> **证据分级**（全文遵守）：
> - **[源码]** —— 直接读到 foxhound/lowram 仓库里的实现与注释，带文件:行号。
> - **[文档]** —— foxhound 自己的 README / docs，是作者的自述，未在 lowram 机器上复现。
> - **[推测]** —— 我的推断，需要实测才能定论。凡标 [推测] 的不要当结论用。
>
> **路径前缀**：`F:` = `E:\foxhound\`，`L:` = `E:\victory-lowram\`。

---

## 一、先说结论：两个项目的强项是错位的

这一点比任何单个技术点都重要，直接影响你该抄什么。

| | Foxhound | lowram |
|---|---|---|
| **内存准入体系** | 强：`residency` / `fetchmem` / `ahead` / `heap` 四件套，压力分级、逐级退让、永不因此杀进程 | 弱：靠外部 `VICTORY_WS_CAP_MB` + 看门狗硬压，进程内没有准入层 |
| **观测体系** | 弱：只有 `copystat`（诊断构建）+ `trail` + DRED | **强**：`stuck.rs`（线程 RIP 采样 + PDB 符号）、`rssmap.rs`、`framelog.rs`、`cardmeter.rs`、`backreads.rs`、`copystat.rs`、心跳 + 按线程调用日志 |
| **管线供给** | 强：100 ms 预算 + `victory warm` 独立进程预热 + title profile 的 `scene_input`/`bake`/`face_shapes` 提前预备 + `leave_out` 砍掉上千条 | 弱：500 ms 预算，深加载时 `making` 峰值 461 |
| **纹理队列** | 强：`QUEUE_SNAPSHOT` 让纹理 pass 走队列副本，标题线程不等 | 未查（lowram 的纹理 pass 在提交流程里同步跑） |
| **零拷贝 / placed** | 走通用路线 | **强**：`inplace.rs` 5631 行，address 路 / section 路都跑通，画面已验证 |

**所以：`foxhound 能进游戏、lowram 卡在加载` 这件事，最不可能的解释是"内存不够"**——因为 lowram 的 ws 已经稳定压在 7.28–8.00 GB [源码 `L:notes/交接-2026-12-02.md` §19.2/§26.2]，而 foxhound 自己在 32 GB 机器上跑到 27 GB committed / 14–21 GB 驻留 [文档 `F:docs/status.md:16`]。

lowram 内存比 foxhound 省得多，还是卡住 ⇒ 卡的是**功能性**，不是**容量性**。候选差异在管线供给和"标题在加载世界那一刻撞上没预备好的东西"。

---

## 二、Foxhound 模块地图（lowram 没有的那些）

`F:crates/victory-gpu/src/lib.rs:18-118` 的 mod 列表里，以下模块 lowram **没有**：

| 模块 | 作用 |
|---|---|
| `residency.rs` (698 行) | 主机内存准入 / 压力分级 |
| `fetchmem.rs` (172 行) | 抓取缓冲逐级退让 |
| `ahead.rs` (226 行) | 64 KiB 缓冲预建池，压力下收缩 |
| `heap.rs` (112 行) | mimalloc 分配器 |
| `pooled.rs` / `pool.rs` | 池化 |
| `land.rs` | 落地（landing）批处理 |
| `safecopy.rs` | 安全拷贝 |
| `tilepool.rs` / `tiles.rs` | 平铺池 |
| `texback.rs` | 纹理回读池 |
| `streamline/*` (9 个文件) | DLSS / FSR / 帧生成 |
| `replay/*` (14 个文件) | 帧录制 / 重放 / 对比 |
| `timeline/*` (4 个文件) | 阶段计时 |
| `hwrt.rs` | 硬件光追 |
| `upload.rs` | 上传地址空间预留 |
| `titlewrite/*` | 标题写回 |
| `title.rs` | title profile 的角色查询 |
| `switch.rs` | 开关注册 |

反过来，lowram 有而 foxhound 没有的：`stuck.rs`、`rssmap.rs`、`framelog.rs`、`cardmeter.rs`、`backreads.rs`、`spread.rs`、`plaincopy.rs`、`drvwatch.rs`、`fpsbox.rs`、`shot.rs`、`renderdoc.rs`、`profile.rs`、`queue2.rs`、`vkd3d_probe.rs`、`vkd3d_cost.rs`、`address_probe.rs`、`section_probe.rs`。

**⇒ 别整体拉分支覆盖。两边的 GPU crate 有 35 个同名文件，只有 2 个内容一致**（前一轮实测：`crates/victory-gpu/src/` 下 foxhound 120 个、lowram 47 个，路径重合 35 个，blob 完全相同的 2 个）。整体合并会打烂 lowram 的 placed 成果。

---

## 三、技术点逐个解剖

### 3.1 主机内存准入：`residency.rs`

这是 foxhound 最成体系的一块，也是 lowram 最缺的。

#### 3.1.1 把"分页文件还能长多少"算进可用量

[源码] `F:crates/victory-gpu/src/residency.rs:18-98`

```
available_commit = commit_left(ullAvailPageFile, commit_growth)
commit_left(now, growth) = if now < 512 MiB { now } else { now + growth }
```

`commit_growth()` 每 5 秒刷一次，从注册表 `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PagingFiles` 读每个分页文件的最大尺寸，再按卷去重，每卷最多留 `free - 8 GiB`。

作者自己记的动机（原文注释，`residency.rs:35-44`）：
> 只看当下的 commit 上限，这一层在"还剩 0.9 GB commit、但有 23 GB 物理空闲"时报出了 host memory pressure（RTX 5070 Ti，61.6 GB RAM，7.9 GB 系统管理分页文件，同一趟里 Windows 把它长到了 13 GB），然后把纹理预取压到 16 MB/帧，纹理全迟到了。

**这条对 lowram 的直接意义**：lowram 的 `private` 峰值到 17–18 GB 时，`ws` 仍被压在 8 GB [源码 §26.2]，说明大头在 pagefile 侧。如果 lowram 有类似判断，就能区分"物理紧"和"提交紧"——现在它只能靠外部 `VICTORY_WS_CAP_MB` 一刀切。

开关：`VICTORY_COMMIT_GROWTH=0` 关掉，回到只看当下上限。

#### 3.1.2 双阈值滞回（进入/退出分开）

[源码] `residency.rs:454-460`

```
next_pressure(was, physical, commit):
    if was  { physical < 5 GiB || commit < 6 GiB }    // 退出线
    else    { physical <= 3 GiB || commit <= 4 GiB }  // 进入线
```

相对版（`VICTORY_PRESSURE_RELATIVE=1`，`residency.rs:444-452`）：

```
commit_line = max(3 GiB, commit_limit * 8%)
physical_in = total_phys * 6%,  physical_out = total_phys * 10%
```

注释里明说了这个开关为什么存在（`residency.rs:431-433`）：
> 固定的 3/4 GB 进入、5/6 GB 退出，对 32 GB 机是全程处于压力、对 16 GB 机则永远出不来。

**这条直接对上 lowram 的目标机（16 GB 内存）**。固定阈值在 16 GB 上会饱和失灵。

#### 3.1.3 三档压力，不是一刀切

[源码] `residency.rs:536-564`

| 档位 | 判据 | 动作 |
|---|---|---|
| `pressured` | 见 3.1.2 | 纹理预取限 `min(64 MiB)`；相对模式下改成**减半** |
| `commit_close` | commit ≤ 4 GiB 或 critical | 缓存池不补充、裁剪（`ahead`、`shadow::trim_snapshot_pool`） |
| `critical_commit` | commit < 1.5 GiB **或刚刚 E_OUTOFMEMORY** | 预取限 `min(16 MiB)`；`ahead` 池清 0 |

`prefetch_limit()` 的关键写法（`residency.rs:553-564`）：

```rust
if critical { bytes.min(16 << 20) }
else if pressure && pressure_relative() && !(limited && staging >= GIB) { bytes / 2 }  // 渐进，不是悬崖
else if pressure || (limited && staging >= GIB) { bytes.min(64 << 20) }
else { bytes }
```

注释原文：`(Graded: half the budget, not a cliff.)` —— 相对模式下压力不是把预取砍到 64 MB，而是对半。这是"别让压力判断本身变成卡顿源"的设计。

#### 3.1.4 采样失败保留上次状态

[源码] `residency.rs:462-464`：`refresh()` 由每秒一次的提交流程调用，`memory_status()` 返回 `None` 时直接 `return`，不把状态翻成"无压力"。lowram 的看门狗是外部进程，没有这个问题；但 lowram 进程内任何自研压力判断都该照抄这一条。

#### 3.1.5 `limited_host_ram`：≤32 GB 机器默认开一套更小预算

[源码] `residency.rs:410-427`

```
limited = (VICTORY_RESIDENCY_LIMITED) 或 (ullTotalPhys <= 32 GiB)
```

注释（`residency.rs:410-412`）：
> 在一台 48 GiB + 12 GB RDNA2 卡的机器上，驱动在世界流式加载进来时照样丢设备，直到这些被强制打开（Belobug 复现循环，第 17–18 次迭代）。

**这条对 lowram 有直接参考价值**：lowram 是 31.6 GB 内存 + 8 GB 显存，正好落在这个档。foxhound 的结论是"世界流式加载阶段是显存/内存压力最危险的时刻，必须有一套小机器预算"，而 lowram 恰恰是在**加载世界**那一刻卡死的。

---

### 3.2 抓取缓冲逐级退让：`fetchmem.rs`

[源码] `F:crates/victory-gpu/src/fetchmem.rs:1-82`

foxhound 原来的行为（注释原文，`fetchmem.rs:5-9`）：
> 抓取缓冲每次按 16 MiB 建，好让后续抓取装得下；系统拒绝时这一层就结束运行（"no memory to fetch what shaders wrote to the card's memory"）——一次小抓取要了标题的命，而 PC 明明有空间放下它需要的那几 MB。

现在（`fetchmem.rs:38-47`）：

```rust
sizes(total, tight) = [
    (必要时跳过) total 向上取整到 16 MiB,
    total 向上取整到 1 MiB,
    total 向上取整到 64 KiB, 最小 64 KiB,
]
```

流程（`fetchmem.rs:56-82`）：按顺序试；全失败 → `pause()` 后把最小的再试一次（这期间卡上会退役一些东西）→ 还不行就 `skipped()`：计数、大声记 error、**标题继续跑**，那几页在标题内存里保持旧值，等下一次抓取。

计数器（`fetchmem.rs:87-99`）：跳过次数、累计陈旧字节、降级次数。

**这条是 lowram 该抄的第一名候选**。理由：lowram 的 `+0x23cf683` 崩溃现场是"写 0x0"，出现在 worker 线程；而 lowram 有多处"申请失败 → 返回 None/失败 → 标题零容忍"的路径（`L:notes/PROJECT-STATUS-2026-12-01.md` §五 记录过 `MAP_RATE 拒绝秒崩`、`去掉 placeholder 标题 0 秒崩`）。把"申请失败"从"结束/失败"改成"降级 + 跳过 + 继续"，是风险最低、最符合低内存目标的一类改动。

开关：`VICTORY_FETCH_STEPDOWN=0` 回退。

---

### 3.3 预建缓冲池在压力下收缩

[源码] `F:crates/victory-gpu/src/ahead.rs:104-126`

```rust
const SHARED_PRESSURE_FLOOR: usize = 64;

fn should_refill_shared(shared, want, pressured, critical) -> bool {
    !pressured && !critical && shared < want          // 压力下不补充
}
fn shared_trim_len(len, pressured, critical) -> usize {
    if critical { 0 } else if pressured { len.min(64) } else { len }
}
```

卡上侧（`ahead.rs:172-176`）：

```rust
let card_room = card_wanted
    && host.video_memory().is_none_or(|[budget, used, ..]| used + SIZE <= budget / 100 * 70);
```

即：只有显存用到 70% 以下才往卡上放预建缓冲，不能抢纹理要用的空间。

注释里还有一个坑值得记（`ahead.rs:151-155`）：
> 上游（MiniVI 4c9282361）在"任意 host memory pressure"下就这么做；而一台 32 GB 机器**全程**都处于压力之下。所以这里用 `commit_close()` / `critical_commit()` 而不是 `pressured()`。

**这条正是 lowram 这种 8 GB 显存档的死穴所在**：预建缓冲和纹理抢显存。foxhound 的选择是"70% 天花板 + 压力下不补 + critical 清 0"。

---

### 3.4 自有分配器：`heap.rs`

[源码] `F:crates/victory-gpu/src/heap.rs:1-112`

动机（注释原文，`heap.rs:4-11`）：
> 在 run y-prof60（2026-11-26）的 release profile 里，提交线程约十分之一的样本花在进程堆上（`RtlAllocateHeap`、`RtlFreeHeap` 以及没有符号的堆代码）：这一线程每帧都要等，一个提交里分配释放几千个小块（plans、ranges、maps），而我们另外八个翻译列表的线程和驱动的线程共用同一个堆和它的锁。mimalloc 每线程一个堆，跨线程释放不加锁。

三条硬约束（`heap.rs:13-17`）：
1. **只接管我们自己 Rust 代码的块**。标题、它的 C 运行时、图形运行时、驱动继续用进程堆（**不开 mimalloc 的 `override`**）。
2. 首次分配时决定，之后永不改变 ⇒ 每个块还给创建它的分配器。
3. 诊断构建里前面套 `copystat` 的计数分配器（`heap.rs:87-91`）。

```toml
F:Cargo.toml:44  mimalloc = { version = "=0.1.48", default-features = false }
```

开关：`VICTORY_ALLOCATOR=system`。

**这条对 lowram 是低风险高确定性的收益**：lowram 现在用默认系统堆，而它有多达 8 个管线 worker + 提交线程 + 翻译线程（`L:notes/PROJECT-STATUS-2026-12-01.md` §三 记载 CPU 850–950% → 130–320%）。mimalloc 只影响我们自己的 Rust 分配，不碰标题，回滚只是一个环境变量。

需要留意：lowram 的 `copystat.rs` 已经在诊断构建里做了计数分配器，两者要串起来（foxhound 的写法可以直接照抄）。

---

### 3.5 纹理队列不阻塞标题线程

这是"能不能进游戏"最可能相关的一块。

#### 3.5.1 `QUEUE_SNAPSHOT`：纹理 pass 走队列副本

[源码] `F:crates/victory-gpu/src/descriptor/host.rs:1792-1803`，开关 `VICTORY_QUEUE_SNAPSHOT=1`（7.8.3 起默认开 [文档 `F:README.md:133`]）。

注释说的问题（`descriptor/host.rs:1789-1791`）：
> 不拿锁的情况下，pass 通过一份拷贝去做，**让程序的线程不用等它**。

`QUEUE_SNAPSHOT` 的机制：在锁内把队列里所有条目复制到 `into`，pass 之后扫这份副本，不再持锁。

#### 3.5.2 `TEXTURE_STAGE_MS`：纹理 pass 每帧的时间预算

[源码] `F:crates/victory-gpu/src/draw.rs:1367`（注释）与 `draw.rs:3913`（读取）：

```rust
std::env::var("VICTORY_TEXTURE_STAGE_MS")...unwrap_or(250)
```

[文档] `F:README.md:134` 写的是「the texture pass may take 24 ms a frame instead of 16 ms」，7.8.3 默认 24。

⚠️ **代码里的 fallback 是 250，README 说默认 24** —— 这两个数对不上，可能 launcher 显式设了 24，也可能 3913 处的 250 是另一个量纲。**移植时以现场实测为准，不要照抄 250。**

#### 3.5.3 `KEEP_SHOWN`：槽位换纹理时保留旧图

[源码] `F:crates/victory-gpu/src/descriptor/host.rs:7431-7440`，默认 1（`README.md:132` 说 7.8.3 默认 2）。

语义：一个槽位被写入新纹理时，先继续显示旧的那张，直到新的就绪，而不是显示灰色。

**这条对 lowram 的"进世界那一刻"有直接意义**：加载世界时所有槽位同时换纹理，如果一律先置灰/NULL，标题可能读到 NULL 视图。lowram 的 notes 里明确记过「标题对 null 零容忍」（`L:notes/PROJECT-STATUS-2026-12-01.md` §五）。

#### 3.5.4 纹理 pass 有自己的线程

[源码] `F:crates/victory-gpu/src/host/aside.rs:186-232`：`TEXTURE_PASS`、`last_spans`、「Asks the thread for a texture pass over the heap at `heap`」。纹理 pass 在**旁边的线程**上跑，列表线程只在必要时接过来自己跑一遍（`aside.rs:232`）。

对照 lowram：`L:crates/victory-gpu/src/host.rs:8124-8135` 的注释是「A submission brings some sixty copies up to date, **one after the other on the submitting thread**」，`VICTORY_WIDE_REFRESH=1` 才能多线程（默认关）。

**⇒ 这是两边最结构性的一条差异**：foxhound 把纹理 pass 挪到副线程，lowram 默认还在提交线程上串行跑。加载世界时纹理量剧增，这一条会直接变成渲染线程的等待。

---

### 3.6 管线：foxhound 的核心答案

lowram 的 §24 已经发现「深加载时管线供不上 → 帧停 → 标题超时 → `+0x23cf683`」，`making` 峰值 461。foxhound 在这块有**四层**处理，lowram 只有第一层。

#### 3.6.1 层一：帧内等待预算 100 ms（lowram 是 500 ms）

[源码] `F:crates/victory-gpu/src/pipeline/make.rs:15-27`

> 默认预算是每标题帧 100 ms（`VICTORY_PIPELINE_WAIT_MS`）。它原来是半秒：在 RTX 5070 上，从未见过的效果第一次出现时，帧被卡住 490 ms，最长到 2.5 s。降到 100 ms 后这些停顿消失了，25 分钟里每帧被丢的 draw 少于一个。

推导过程（`make.rs:1-8`）：
> 翻译一个 shader 加上主机驱动编译，每个从几毫秒到几秒（最大的 compute 程序结构化为 ~0.4 s，有些驱动编译 3.4 s），而**标题的第一个世界帧要超过 1,200 条新管线**：在录制线程上做，那一帧花了 30 多秒，标题自己的 GPU 看门狗结束了运行。

对照 lowram `L:crates/victory-gpu/src/pipeline/make.rs:15`：「The default budget is half a second per title frame」，`make.rs:104` `.unwrap_or(500)`。

**⇒ 第一层差异：lowram 的等待预算是 foxhound 的 5 倍。** 深加载时这 500 ms 会直接变成"渲染线程被扣住"，而标题的等待上限只有 30 秒量级。

#### 3.6.2 层二：屏幕 pass 有自己更长的预算

[源码] `make.rs:20-27`

> 全屏 pass（无顶点输入、无深度）有自己的一组 worker 和更长的预算（`screen_budget`）：标题在**世界第一帧**用它填光照表，被一个世界的管线量挡在后面时这些 draw 被丢掉了；那一趟从头到尾没有灯、没有漫反射光。

`Pending::screen` 的判定（`make.rs:156-158`）：

```rust
let screen = (graphics.as_ref().is_some_and(|g| g.screen_pass())
    && shaders.iter().all(|s| s.stage != "mesh"))
    || scene_input;
```

**这条极可能就是 lowram 卡死的一个具体机制**：如果标题在世界第一帧用全屏 draw 填光照表，而那些 draw 因为管线没编好被丢掉，标题后面会一直等一个"光照表已就绪"的信号。lowram 的 §33 记「完全不丢 draw 仍冻」，但那是把 `WAIT_IDLE=0 + WAIT_MS=60000` 一起开——那是"不丢"，不等于"编好了"，如果当时管线仍在编（`making=251`），draw 只是变成长时间阻塞而不是丢弃。

#### 3.6.3 层三：`leave_out` —— 砍掉上千条不需要的管线

[源码] `make.rs:105-131`

```rust
// Without BVH, ~1,000 hit-resolve shaders shade no hits while
// clogging the cold compiler queue; skip unless VICTORY_RT_RESOLVE=1.
let skip_rt = !BVH_BUILDER;
if skip_rt && named_role(shaders, "rt_resolve") {
    return Some("shades ray-tracing hits without BVH, left out");
}
```

外加 profile 里的 `leave_out` 角色 + `VICTORY_LEAVE_OUT=<16 hex hash>,...` 手工指定。

[文档] `F:docs/status.md:41-45`：
> 被测程序有两个 pass 在 title profile 命名它们时被略过（角色 `leave_out`）：一个把像素块涂糊，另一个一帧花 5.6 ms GPU。**没有 title profile 时它们会跑**。

**⇒ 这是 lowram 最该算的一笔账**：lowram 的 `making` 峰值 461，如果其中一部分是 RT 相关（lowram 的 `VICTORY_BVH` 状态见 `L:notes/交接-2026-12-01...` 系列），先把它们从冷编译队列里摘出去，比加 worker 有效得多——这与 lowram §24.4 的结论完全一致（「不是加 worker，而是减少深加载时要新建的管线数量」）。

#### 3.6.4 层四：`scene_input` / `bake` / `face_shapes` 在创建时就预备

[源码] `make.rs:133-138`

```rust
/// Confirmed first-scene producers (the title profile's `scene_input` role)
/// and the bake's pixel shaders (`bake`). Prepare these at creation even on a
/// cold launch so first scenes and bakes never miss their first frame.
fn scene_input(shaders: &[Arc<Shader>]) -> bool {
    shaders.iter().any(|s| crate::title::plays(&s.hash, "scene_input")
                       || crate::title::plays(&s.hash, "bake"))
}
```

`face_shapes`（`make.rs:55-58`）：
> 面部 blend-shape map 的程序（profile 的 `face_shapes`）：标题每个头 dispatch 一次，所以在它第一次使用时创建、**整个等完**，而不是让一帧的等待预算在它身上耗尽（那会让该场景的脸消失）。

**⇒ 这直接对上 lowram 的现象**：亚瑟的观察是「男角色/女角色 夕阳持枪画面之后开始加载世界」。如果 lowram 在过场结束、世界首帧时缺几条"必须有"的管线（面部/光照/bake），而它们又落在 500 ms 预算之外，那帧就会被丢或被扣住。

#### 3.6.5 层五（独立进程）：`victory warm`

[源码] `F:apps/victory/src/warm.rs:1-180`

设计要点：
- **独立进程预热**：编译器崩了/挂了只损失它那批，之后逐条重做（`warm.rs:1-3`）。
- `AT_ONCE = 40`（每个进程编 40 条就换新进程，因为编译器和翻译的内存跟着走，`warm.rs:27-29`）。
- `LONGEST = 180 s`（超过就算编译器挂了，`warm.rs:30-31`）。
- `PROCESSES = 8`（受驱动缓存分区数限制，`warm.rs:36-38` + `warm.rs:104-109`）。
- 记账：`warm-done.txt`（带指纹）、`warm-bad.txt`、`early-pipelines.txt`、`slow-pipelines.txt`。
- **按 `early-pipelines.txt` 排序**（`warm.rs:88-97`）：早先跑局先画的那些排前面。
- 指纹失效：改了翻译就整批重编（`warm.rs:77-85`）。

[文档] `F:docs/status.md:32-35`：
> **首次运行**：每条管线第一次被画时由驱动编译：每个新场景大约一分钟里画面只有几帧、物体缺失。每个场景一次。foxhound 或驱动更新后、或换目录后，驱动在加载画面上把它们全部重编（**这里 88,604 条管线用了 16 分钟**；"Skip" 可以不等）。

**⇒ 这条是 lowram 最该整体搬的东西**，也是最不涉及 GPU 语义、风险最低的一块。lowram 已经有 `early-pipelines.txt`（`L:notes/交接-2026-12-02.md` §24.4 提到「检查 `early-pipelines.txt` 现在多少条」），说明这套记账机制两边同源，差的只是**独立进程预热**这一步。

---

### 3.7 title profile：把"这个标题的特殊性"挪出仓库

[源码] `F:docs/title-profile-format.md:1-118`，`F:crates/victory-profile/`

- 位置（`title-profile-format.md:9-13`）：`VICTORY_TITLE_PROFILE_DIR` → 可执行文件旁边 → `%LOCALAPPDATA%\foxhound\profiles\<blake3>`。
- 校验：`[image] blake3 = "…"` 必须匹配，否则整个 profile 拒绝（`title-profile-format.md:106`）。
- patch 组：全有或全无，`stock_blake3` 逐字节校验（`title-profile-format.md:77`）。
- 角色表（`title-profile-format.md:85-100`）：

| 角色 | 引擎做什么 |
|---|---|
| `bake` | 在它画之前按索引上传它挑的纹理 |
| `bake_geometry` | 当作 bake 的几何阶段 |
| `interface_composite` | 取前一张图作为"去掉界面后的场景"（帧生成） |
| `scene_kernel_64` | 按 64 lane 跑 |
| `leave_out` | 默认不跑 |
| `early_pipeline` | 提前做它的管线 |
| `face_shapes` | 在创建时给 blend-shape map |
| `ambient.*` | 间接光的替代估算 |
| `water.*` | 水面修复 |
| `pass.*` | 计入 culling census |
| `scene_input` | 在创建时就把管线做好 |
| `rt_resolve` / `probe_ray_activation` | 从冷管线队列里排除 |

**⇒ 对 lowram 的启示不是"去搞一套 profile 格式"，而是承认这件事**：`哪个 shader 扮演什么角色` 是必须外部化的知识，硬编码在源码里会不断被新场景打脸。lowram 现在把这些散在 `make.rs` 的 `named_role` / `leave_out` 和多处 `VICTORY_*` 开关里。哪怕不搞完整格式，至少该有一张集中表。

---

### 3.8 两个具体的内存泄漏修法

[文档] `F:docs/status.md:83-85`

> **内存**：程序放进内存的视图里，未使用字段的残留字节被清零，**这结束了每 20 分钟约 3 GB 的泄漏**；驱动的 helper 列表被池化（**活着的约 190 个而不是 1,100 个**）；日志点名每一个程序拿不到的资源或堆（issue #9）。

**这两条值得 lowram 直接对账**：
1. **placed 视图的未使用字段残留字节** —— lowram 的 placed 路径是核心成果，`inplace.rs` 5631 行。foxhound 在这里找到过每 20 分钟 3 GB 的泄漏。lowram 现在 ws 达标（8 GB cap），但 cap 是外部压的，不代表没有泄漏。**这一条可以解释"卡死期间内存持续上涨"**（§25/§32 观察到冻结时加载线程仍在分配）。
2. **驱动 helper 列表池化（1100 → 190）** —— lowram 的 `rssmap` 已经测到 `views of title pages` 常驻 4.3–4.8 GB、committed 14.5 GB（别名虚高）。如果里面有大量驱动 helper 列表，池化能直接降。

---

### 3.9 提交分离 / relay / 回收（了解即可，别急着搬）

[源码] `F:crates/victory-gpu/src/host.rs:3942-4029`

- `VICTORY_SUBMIT_SPLIT=1`：一个线程准备下一个提交，另一个线程发当前提交（端口自 Biskwit/VIctory-reloaded `d5bd9d8`，**foxhound 里默认关**，注释说「off until measured on more machines」）。
- `VICTORY_OFF_LINE=1`：卡上步骤的描述符槽由 sender 写（同样默认关）。
- `late_most() = 256`（`host.rs:3895-3910`）：飞行中的 host list 上限，超过就结算。
- `VICTORY_BURY_ASIDE`：释放的对象交给独立线程。

**判断**：这些是帧时间优化，解决的是"12 GB 卡上 30 fps 达不到"的问题 [文档 `F:docs/status.md:22-24`]，不是"能不能进游戏"。lowram 现在的瓶颈不在帧时间（浅加载趟 30 fps、ws 3.91 GB 跑 198 秒不崩）。**先别动。**

---

## 四、关于"Foxhound 能进游戏、lowram 卡在加载"

### 4.1 lowram 已经排除掉的（不要重复劳动）

来自 `L:notes/交接-2026-12-02.md` §33.2：

| 方向 | 证据 |
|---|---|
| 显存满 | 纹理额度收到 82%，显存只用 3.65 GB，照冻 |
| 管线吞吐（加 worker） | workers 2→8、等待预算 500 ms→60 s，丢弃 903→135，照冻 |
| 我们自己持有的锁 | `lookup()` 全局锁跨驱动调用已修，卡点从 `card copy` 挪走但没消失 |
| 围栏 / 提交 | 围栏等待 0.00、显卡 3% 忙 |
| 文件 I/O | 271 MB 同步读只用 263 ms |
| 丢 draw | 完全不丢仍冻 |
| **我们的层直接阻塞呈现线程** | crumb 改成按线程后，冻结期间呈现线程**没有设置过任何 crumb**（§32.2，连续 6 次心跳 `where_="another thread"`） |

**§32.2 是最硬的一条证据**：它不是"没找到"，是"已经证明呈现线程不在我们层里"。这条要当真。

### 4.2 "不在我们层"排除了什么、没排除什么

排除了：我们的函数把呈现线程扣住（锁、循环、等待）。

**没有排除**：
1. **我们给错了返回值 / 返回了 NULL / 返回了失败 HRESULT**，标题据此走进自己的死循环。呈现线程不进我们层，正是因为它已经进了死路。
2. **我们承诺了但没兑现的异步完成**（`XAsync`、事件、overlapped I/O 的完成信号）。标题在等一个完成通知，那个通知我们没发。
3. **我们丢掉了标题认为已经提交的东西**（一个 draw、一次拷贝、一个 tile mapping），标题等它的结果永远等不到。
4. **标题渲染走 D3D12 COM vtable 不进 import thunk**（§33.3 明确记了这是盲区）——所以"我们层没被调用"这个观测本身有盲区：**D3D12 侧的调用我们看不见**，而冻结恰恰可能停在某个 D3D12 调用上。

第 4 条很重要：§32 的结论「不在我们层」是**基于 crumb 的**，而 crumb 只打在 HLE 的 import thunk 和 victory-gpu 的少数点上。如果标题在 `Present` 或 `ExecuteCommandLists` 的 vtable 里被扣住，crumb 打不到——虽然 `queue.rs:1034/1105` 和 `host.rs:9157/9295` 有打点，覆盖不全。

### 4.3 按证据强度排的候选假设

| # | 假设 | 证据强度 | 怎么验证 | foxhound 的做法 |
|---|---|---|---|---|
| **H1** | 加载世界首帧需要的一批管线（面部/光照表/bake）没编好，标题等它们，而 500 ms 预算外的东西被丢或长时间阻塞 | **中高**：`making` 曾到 461；深加载才崩、浅加载 198 秒不崩；亚瑟观察的位置正好是世界首帧 | 用 `stuck.rs` 采样呈现线程 RIP，映射到 PDB 符号；同时看那一刻 `making` 与 `ready()` 的等待栈 | 100 ms 预算 + `screen_budget` + `scene_input`/`bake`/`face_shapes` 创建时预备 + `leave_out` 砍 RT |
| **H2** | 某个我们返回 NULL/失败的调用，标题走进死等 | **中**：`MAP_RATE 拒绝秒崩`、`NO_PLACEHOLDER 标题 0 秒崩` 都证明过这类脆弱性 | 冻结期间看按线程调用日志里**哪条线程彻底不动**；对比 foxhound 的 `fetchmem` 降级策略 | `fetchmem` 逐级退让 + 跳过而不是结束 |
| **H3** | placed 视图的未使用字段泄漏，被外部 `WS_CAP` 压住，但 cap 压的是 ws，pagefile 侧涨到 18 GB 后某次分配真的失败 | **中**：`private` 到 18.5 GB、`ws` 压 8 GB（§26.2）；foxhound 在这个位置找到过每 20 分钟 3 GB | 查 placed 视图描述符的未使用字段是否清零；看 pagefile 峰值与分配失败的日志 | 清零未使用字段 + helper 列表池化 |
| **H4** | 标题自己的加载线程之间互相等（跟我们无关） | **低中**：§32 说是"标题自己的代码"，但没证明不是我们造成的 | `stuck.rs` 全线程采样 | foxhound 没有对应物（它没遇到这个问题） |
| **H5** | tile mapping / 资源状态之类的 D3D12 语义错误 | **低**：lowram 已知 `UpdateTileMappings` 在 inplace heap 上会移除设备（`vkd3d_probe.rs:22` 注释），但那是爆炸式失败不是静默冻结 | 打开 DRED / 看设备移除原因 | `VICTORY_D3D12_DRED=faults`（低成本形式） |

### 4.4 下一步该做什么（一次跑局能定性）

`L:crates/victory-gpu/src/stuck.rs` **已经写好了**（143 行，`SuspendThread` + `GetThreadContext` 采 RIP，`image_of` 用 `VirtualQuery` 定位模块，`symbol_of` 用 dbghelp 读 `victory.pdb`）。`host.rs:929-970` 的心跳已经在调它。

所以 lowram 不需要新建工具，只需要：
1. **确认心跳的 `stuck::sample` 真的采到了**（`stuck.rs:33-36` 自己记录了第一次版本因为 CONTEXT 没 16 字节对齐而一次都没采到）。
2. **对全部线程采样，不只呈现线程**：`stuck.rs:16` 的 `sample(thread)` 是单个线程的，需要枚举进程线程。
3. 把采到的 RIP 喂给 `symbol_of`，拿到 `victory!func+0x..` 或标题 `+0x23cf683` 最近的函数名。
4. **同时记录那一刻的 `making` / `ready()` 等待情况**，用来判 H1。

判据：
- 如果 RIP 落在 `victory-gpu` 的某函数里 → 推翻 §32 的结论，回到我们层。
- 如果 RIP 落在标题 `.text` 的某个等待函数，且 `making > 0` → **H1 成立**，去做管线。
- 如果 RIP 落在标题的 `WaitForSingleObject`/`NtWaitForSingleObject` 且 `making == 0` → **H2 或 H4**，去看哪条线程该 signal 而没 signal。

---

## 五、可移植清单（按收益 / 风险排）

| # | 改动 | 收益 | 风险 | 落点 | 参考 |
|---|---|---|---|---|---|
| 1 | **`fetchmem` 式的降级跳过**：所有"申请失败 → 返回 None/失败"改为"逐级缩小 → 再不行就跳过 + 计数 + 继续" | 高（直接消除一类"秒崩/静默死等"） | **低**（只是把失败路径变宽容） | `L:crates/victory-gpu/src/host.rs` 里所有 `let Some(x) = make(..) else { return None }` 的热路径 | `F:fetchmem.rs:38-99` |
| 2 | **管线等待预算 500 → 100 ms**，并给全屏 pass 单独更长的预算 | 高（深加载时渲染线程不被扣住） | 中（可能丢一次性 pass；但 foxhound 实测 25 分钟每帧少于一个） | `L:crates/victory-gpu/src/pipeline/make.rs:104` | `F:pipeline/make.rs:15-27, 156-158` |
| 3 | **`victory warm` 独立进程预热**，按 `early-pipelines.txt` 排序 | 高（把"进世界要现编"变成"进世界前编完"） | **低**（纯离线，不影响运行时） | 新建 `L:apps/victory/src/warm.rs` | `F:apps/victory/src/warm.rs:1-180` |
| 4 | **`leave_out` 砍掉不需要的 RT hit-resolve 管线** | 高（直接减少 `making` 峰值） | 中（要逐个确认可以砍） | `L:crates/victory-gpu/src/pipeline/make.rs` | `F:pipeline/make.rs:105-131` |
| 5 | **mimalloc 只接管我们自己的 Rust 分配** | 中（提交线程 ~10% 样本在堆锁） | **低**（`VICTORY_ALLOCATOR=system` 一键回滚，不碰标题） | `L:Cargo.toml` + 新建 `heap.rs` | `F:heap.rs:1-112` |
| 6 | **placed 视图未使用字段清零** | 中（可能正是那个"每 20 分钟 3 GB"） | 中（要确认哪些字段真的未使用） | `L:crates/victory-gpu/src/inplace.rs` | `F:docs/status.md:83-85` |
| 7 | **加上 fx 的 DRED 低成本形式** `VICTORY_D3D12_DRED=faults` | 中（设备移除时有现场） | **低** | `L:crates/victory-gpu/src/host.rs` | `F:docs/status.md:75-77` |
| 8 | **纹理 pass 挪到副线程**（`TEXTURE_PASS` / `aside.rs`） | 中高 | **高**（lowram 的纹理 pass 与 placed 深度耦合） | `L:crates/victory-gpu/src/host.rs:8124-8135` | `F:host/aside.rs:186-232` |
| 9 | **`QUEUE_SNAPSHOT`** | 中 | 中 | `L:crates/victory-gpu/src/descriptor/host.rs` | `F:descriptor/host.rs:1789-1803` |
| 10 | **`KEEP_SHOWN`：槽位换纹理保留旧图** | 中（加载世界时避免 NULL 视图） | 中（显存多占） | `L:crates/victory-gpu/src/descriptor/host.rs` | `F:descriptor/host.rs:7431-7440` |
| 11 | `residency` 的 `commit_growth` + 相对阈值 | 中（16 GB 目标机上固定阈值会饱和） | **低** | 新建 `L:crates/victory-gpu/src/residency.rs` | `F:residency.rs:18-98, 444-460` |
| 12 | `ahead` 的 70% 显存天花板 + 压力下收缩 | 中 | 低中 | 新建 `L:crates/victory-gpu/src/ahead.rs` | `F:ahead.rs:104-176` |

**排前面的理由是"低风险且直接对着卡死症状"**，不是因为收益最大。第 8、9、10 条收益不小但会碰 placed，最后做。

---

## 六、不要照搬的

1. **`docs/status.md` 里的内存数字**（27 GB committed / 14–21 GB 驻留 / 11.7 GB 显存）：那是 32 GB + 12 GB 卡的 Series X 1440p 数值 [文档]。lowram 的目标是 16 GB + 8 GB 显存、合计 ≤13.5 GB，量级完全不同。
2. **`README.md:36` 的「RAM 和分页文件加起来至少 52 GB」「一趟提交约 48 GB」**：foxhound 接受大 pagefile。lowram 的目标是压 ws + 显存合计，不是靠 pagefile 兜。
3. **`README.md:87-95` 的推荐设置表**：作者自己写了「**只在 12 GB NVIDIA RTX + 32 GB RAM 的一台机器上测过**」，其余每一行都是"按规则推的，没测"。
4. **`VICTORY_TEXTURE_STAGE_MS` 的 250**（`draw.rs:3913`）：与 README 的 24 对不上，没确认前别抄。
5. **提交分离 / `OFF_LINE` / `SUBMIT_SPLIT`**：foxhound 自己默认全关，注释写「off until measured on more machines」。这是帧时间优化，不是能不能进游戏。
6. **整体合并分支**：35 个同名文件只有 2 个内容一致，会打烂 placed。

---

## 七、验证计划

每一步都要能自己复验，不要把"没报错"当"修好了"。

### 第 0 步：先把卡死定性（不做这步，后面全是猜）

1. 跑一趟深加载（能到 `regions > 150,000` 的那种），跑到冻结后**不要立刻杀**，等 8–10 秒让心跳采满。
2. 确认日志里有 `stuck::sample` 的输出（`where_` 后面的 `rip=` 之类）。如果只有 `where_="another thread"` 而没有 RIP，说明采样没成功——先修 `stuck.rs:33-41` 的 16 字节对齐。
3. 拿到 RIP → `symbol_of` → 函数名。
4. 同一时刻记录：`making`、`in_flight`、`ready()` 是否在等、`private`/`ws`、pagefile 峰值。

**判据**：能回答"冻结那一刻呈现线程的 RIP 在哪个模块的哪个函数"。做不到这一步，后面 12 条移植全是盲改。

### 第 1 步：`fetchmem` 式降级（移植 #1）

- 只改失败路径，不改成功路径。
- 判据：跑一趟深加载，日志里出现"降级/跳过"计数 > 0，且**不再有秒崩**；ws 不上升。
- 回滚：一个开关。

### 第 2 步：管线预算 100 ms（移植 #2）

- 判据：深加载时 `making` 峰值下降；`ws` 峰仍 ≤8.5 GB；**关键时刻（世界首帧附近）不再出现长时间 `frames_in_5s=0`**。
- 注意：这一步可能**变差**——如果标题在等一条必须有的管线，砍预算只是把"等 500 ms"变成"丢 draw 然后标题等更久"。所以要配合第 3 步。

### 第 3 步：warm 预热（移植 #3）

- 先只做记账（哪些管线在 `early-pipelines.txt` 里、深加载实际需要多少），不急着上独立进程。
- 判据：能说出"进世界那一刻还缺多少条管线"。这个数字直接决定 H1 成不成立。

### 第 4 步：`leave_out`（移植 #4）

- 判据：`making` 峰值明显下降，画面无退化（用 `VICTORY_CAPTURE` 抓帧比对）。

### 第 5 步起：内存侧（#5–#7、#11–#12）

- 内存已经达标，这些是**为了不让它变成卡死的原因**，不是为了提高分数。
- 判据：`ws`/显存不变或更低，且 `private` 峰值下降（说明降级生效而不是被 cap 压住）。

---

## 八、附录：文件行号索引

### Foxhound

| 位置 | 内容 |
|---|---|
| `F:crates/victory-gpu/src/residency.rs:18-98` | `available_commit` / `commit_growth` / `room_to_grow` / `pagefiles_in_use` |
| `F:crates/victory-gpu/src/residency.rs:410-427` | `limited_host_ram`（≤32 GiB 默认开） |
| `F:crates/victory-gpu/src/residency.rs:429-452` | `pressure_relative` / `next_pressure_relative` / `next_pressure` |
| `F:crates/victory-gpu/src/residency.rs:462-525` | `refresh()`、压力进入/退出日志（带各池大小） |
| `F:crates/victory-gpu/src/residency.rs:536-564` | `commit_close` / `critical_commit` / `prefetch_limit` |
| `F:crates/victory-gpu/src/fetchmem.rs:38-99` | `sizes` / `buffer` / `skipped` |
| `F:crates/victory-gpu/src/ahead.rs:104-176` | `SHARED_PRESSURE_FLOOR` / `should_refill_shared` / `shared_trim_len` / 卡上 70% |
| `F:crates/victory-gpu/src/heap.rs:1-112` | mimalloc 分配器 |
| `F:crates/victory-gpu/src/pipeline/make.rs:1-27` | 为什么离开标题线程、100 ms 预算、屏幕 pass 预算 |
| `F:crates/victory-gpu/src/pipeline/make.rs:105-138` | `leave_out` / `rt_resolve` / `scene_input` / `bake` / `face_shapes` |
| `F:crates/victory-gpu/src/pipeline/make.rs:146-175` | `Pending::new` 的 `screen` / `scene_input` 判定 |
| `F:crates/victory-gpu/src/descriptor/host.rs:1789-1803` | `queue_snapshot` / `VICTORY_QUEUE_SNAPSHOT` |
| `F:crates/victory-gpu/src/descriptor/host.rs:7431-7440` | `KEEP_SHOWN` |
| `F:crates/victory-gpu/src/host/aside.rs:186-232` | `TEXTURE_PASS` 线程 |
| `F:crates/victory-gpu/src/draw.rs:1367` | `VICTORY_TEXTURE_STAGE_MS` 注释 |
| `F:crates/victory-gpu/src/draw.rs:3913` | `VICTORY_TEXTURE_STAGE_MS` 读取（fallback 250，与 README 的 24 不一致） |
| `F:crates/victory-gpu/src/draw.rs:1730-1740` | 未监视内存每帧全量刷新（曾试 120 帧导致标题卡死） |
| `F:crates/victory-gpu/src/texture.rs:738-814` | `host_written` / `placed_in_host_written` / `host_wrote` |
| `F:crates/victory-gpu/src/texture.rs:816-867` | `LIVE` 索引 / `live_add` / `live_freed`（`STREAM_BOUND`） |
| `F:crates/victory-gpu/src/host.rs:3942-4029` | 提交分离 / `OFF_LINE` / `SUBMIT_SPLIT`（默认关） |
| `F:apps/victory/src/warm.rs:1-180` | 独立进程预热 |
| `F:apps/victory/src/title_profile.rs:1-131` | profile 加载与安装 |
| `F:docs/title-profile-format.md:1-118` | profile 格式与角色表 |
| `F:docs/status.md:5-55` | 实测数据与已知故障 |
| `F:docs/status.md:56-110` | 逐版本改动清单（含两个泄漏修法） |
| `F:README.md:79-138` | 推荐设置表（仅一台机器实测） |

### lowram

| 位置 | 内容 |
|---|---|
| `L:crates/victory-gpu/src/pipeline/make.rs:15` / `:104` | 500 ms 预算 |
| `L:crates/victory-gpu/src/pipeline/make.rs:1-13` | "第一个世界帧要 1,200 条管线"的原始注释（两边同源） |
| `L:crates/victory-gpu/src/stuck.rs:1-143` | RIP 采样 + 模块定位 + PDB 符号（**已有，未充分利用**） |
| `L:crates/victory-gpu/src/host.rs:898-975` | 心跳线程，已在调 `stuck::sample` |
| `L:crates/victory-gpu/src/host.rs:8124-8135` | 一次提交约 60 个拷贝在提交线程上串行 |
| `L:crates/victory-gpu/src/watch.rs:1781-1845` | `crumb` / `crumb_of` / `presenter_crumb`（按线程） |
| `L:crates/victory-gpu/src/inplace.rs:1-134` | placed 路径（address/section 两条路、`.victory` 约束） |
| `L:crates/victory-gpu/src/shadow.rs:4225-4312` | `card copy` 路径与 crumb 打点 |
| `L:notes/交接-2026-12-02.md` §19 | 四趟内存实测（ws 7.28–8.00） |
| `L:notes/交接-2026-12-02.md` §20–§24 | 卡死探针迭代（含两次下过头结论的撤回） |
| `L:notes/交接-2026-12-02.md` §25 | 亚瑟现场观察：进世界时未响应、先阻塞后涨内存 |
| `L:notes/交接-2026-12-02.md` §30–§33 | 按线程转储、ReadFile 排除、按线程 crumb、五类方向排完 |
| `L:notes/PROJECT-STATUS-2026-12-01.md` §五 | 六条封死的路（含 `MAP_RATE 拒绝秒崩`、`NO_PLACEHOLDER 0 秒崩`） |

---

## 九、一句话总结

**lowram 的内存已经够了，缺的是"进世界那一刻不要撞上没准备好的东西"，和"准备好之前不要死等"。**
foxhound 在这两件事上的答案是：管线提前编（warm + 角色预备）、不需要的管线砍掉（leave_out）、当场要不到就降级而不是失败（fetchmem）、压力判断用相对阈值而不是固定值（residency）。

先把 `stuck.rs` 的 RIP 采样跑通拿到冻结现场，再决定抄哪一条。
