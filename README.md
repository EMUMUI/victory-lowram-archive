# VIctory — 低内存移植分支存档

[English summary at the bottom](#english-summary) · 本仓库是**存档**，不是活跃开发的主线。

---

## 一、这是什么

[VIctory](https://github.com/Marvisak/VIctory)（Marvisak 及贡献者）是一个兼容层：
从用户自备的游戏文件出发，在 Windows 上原生运行某款 Xbox Series 标题。
它包含加载器、运行时服务、Direct3D 12 后端和着色器重编译器。

本仓库是 **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)** 之上的
**低内存改造分支的存档**。上游 `victory-fork` 已于 **2026-12-01 18:56 UTC 被 DMCA 下架**
（Take-Two 提交，GitHub API 返回 `451 Repository access blocked`），
因此无法在 GitHub 上建立 fork 关系；本仓库把**完整的上游提交历史**一并保留下来，
血统由提交链本身保证，而不是 fork 标记。

> **本仓库不含任何游戏文件、代码或素材。** 你需要自备游戏。
> 与游戏的开发商、发行商无关，也未获其认可。

## 二、这个分支要解决什么

目标只有一件：让它在**内存有限**的普通 PC 上真正跑起来。

| 项 | 目标 |
|---|---|
| 系统物理内存（进程工作集峰值） | **7–8 GB** |
| 显存占用 | **5–6 GB** |
| 两者合计 | **≤ 13.5 GB** |
| 目标硬件 | **16 GB 内存 + 8 GB 显存** |

判据来自主机本身：XSX 只有 13.5 GB 可用内存就能跑同一个世界。
如果加载世界就涨破 14.76 GB，那一定意味着**释放路径没实现，或被移植层挡住了**——
而不是"这个游戏就是要这么多内存"。

**指导原则不是"砍预算"**，而是让整笔开销在合理范围内**被释放与回写**：
工作集必须有界、内存要能回收 / 回写 / 复用，而不是单调只进不出。

开发机：Windows 11，RTX 5060 **8 GB**，**31.6 GB** 内存。
**永不换硬件**，全部靠软件手段达成。

## 三、当前状态（2026-12-02）

### 内存侧：已达标

同一套配置、200 秒跑局，多趟实测：

| 指标 | 实测 | 目标 | 判定 |
|---|---|---|---|
| 工作集峰值 | **7.28 / 7.93 / 8.00 / 8.00 GB** | 7–8 GB | ✅ |
| 显存占用 | 3.2 – 6.2 GB | 5–6 GB | ✅（可用 `VICTORY_TEXTURE_ROOM_PERCENT` 标定） |
| 合计 | 约 **11 – 12 GB** | ≤ 13.5 GB | ✅ |
| 可用物理最低 | 4.4 – 12.0 GB | 不濒死 | ✅ |

关键的一条：**卡死期间 private（提交量）会冲到 18.5 GB，但物理工作集仍被钉在 8.00 GB**，
机器始终还剩 6 GB 以上可用。也就是说"工作集有界、内存能回写"这一条已经成立，
涨上去的那部分是 pagefile 侧的提交量，不是物理内存。

### 功能侧：**进不了世界**

过场动画（片头字幕 → 夜色/黄昏镜头）能按序播放完，随后开始加载世界时：

1. 呈现线程阻塞在一把**被另一个线程永久持有的 Rust 锁**上
   （采样 20 次 / 20 次都落在 `ZwWaitForAlertByThreadId`，三轮心跳连续如此）；
2. Windows 把窗口标成**未响应**（消息泵停了）；
3. 其它加载线程仍在继续分配，内存一路涨；
4. 20–30 秒后，标题按自己的设计在 `victory-image+0x23cf683` 故意 fault，进程结束。

**所以"能运行游戏"这一条未达成。** 内存不是这里的瓶颈——五类方向都已被实测排除（见第六节）。

## 四、这个分支加了什么

### 开关与夹具

| 文件 | 作用 |
|---|---|
| `crates/victory-hle/src/wscap.rs` | **工作集上限**（`VICTORY_WS_CAP_MB`）。装了台"分页器"：这台机器有 31.6 GB，Windows 没有任何理由回收，于是每一页都留着，工作集才会涨到任何主机标题都不可能的尺寸 |
| `run_past_burst.bat` | 默认值全部带实测注释与回滚办法：`VICTORY_WS_CAP_MB=8192`、`VICTORY_SECTION_LAZY=0`、`VICTORY_PLACE_KEEP_ACCOUNTING=1` |

### 诊断工具（均在 `--features diagnostics` 下）

| 文件 | 作用 |
|---|---|
| `crates/victory-gpu/src/rssmap.rs` | 全量地址空间扫描：按「类型 × 地址半区 × 保护属性 × 分配大小」分类，**含驻留字节**；在**工作集创新高时**触发，不是定时采样 |
| `crates/victory-gpu/src/stuck.rs` | 卡住现场取证：挂起线程取 RIP → `VirtualQuery` 得模块 + 偏移 → **dbghelp 读 PDB 得函数名**；另有全线程快照 |
| `crates/victory-gpu/src/watch.rs` | 面包屑：带线程号，只报**呈现线程**那一条（全局 crumb 会被别的线程覆盖，无法归因） |
| `crates/victory-loader/src/thunks.rs` | 按线程的 HLE 调用环形缓冲（全局单环会被每 10 ms 轮询一次的音频线程塞满） |

### 已修掉的真问题

1. **`shadow::lookup()` 持全局 `buffers()` 锁跨驱动调用** —— 创建 D3D12 资源时不放锁，
   深加载时每次建 host copy 都卡住其它线程。已改成"锁只用于查和存"，新增 `store()` 处理竞态。
2. **7 处 `WaitForSingleObject(event, INFINITE)`** → 有界等待（`VICTORY_WAIT_LIMIT_MS`，默认 20 s），
   超时报告位置而不是永久挂死。
3. **`VICTORY_SECTION_LAZY` 的默认值**：先设 1（当时 private 15.85 → 10.89 GB），
   叠加工作集上限后实测变负收益（最长帧从 3.3 s 涨到 38.9 s），已改回 0。
4. **`census` 的 `buf UAV SYS` 补上 placed / committed 的字节数**（原来只有个数，按个数会误判成"多数是 placed"）。

## 五、跑局方法

### 构建

```powershell
cargo build --profile diag -p victory --features diagnostics   # -> target\diag\victory.exe
```

`target\diag\` 下必须有 5 个 DLL：`d3d12.dll`、`d3d12core.dll`、`dxgi.dll`、
`libgcc_s_seh-1.dll`、`libstdc++-6.dll`。缺任何一个都会在 4 秒内 `device removed`（不是代码问题）。

### 运行

```bat
cmd /c "E:\path\to\victory-lowram\run_past_burst.bat 200"
```

参数是秒数。日志在 `scripts/logs/guard-<时间戳>.{csv,err}` 与 `scripts/logs/run-<时间戳>/devlog/`。

`run_past_burst.bat` 走 `scripts/run_guarded.ps1` 的看门狗：
`-MinFreePhysGB 5.0 -GraceFloorGB 5.0 -MinFreeCommitGB 12 -MaxPrivateGB 23 -SampleMs 250`。

> **看门狗不要调低。** 它被触发是因为内存真的涨到了那一点——说明有泄漏或溢出，
> 该去查泄漏，而不是放宽阈值把问题盖住。曾经调成 `-MinFreePhysGB 2.0`，机器在看门狗动手前就已经卡死。

### 环境要求

Windows 10/11 x64、支持 AVX2 的 CPU、支持 shader model 6.6 的 Direct3D 12 显卡
（世界渲染还需要 mesh shader）、Rust（版本固定在 `rust-toolchain.toml`）。
标题在启动时需要数 GiB 可用提交量；若 `crashes.log` 报 Windows 错误 1455，请关掉其它程序或加大页面文件。

### 配置

```powershell
cargo xtask install-hooks                # 每次提交做素材策略检查
copy victory.example.toml victory.toml   # 然后填你自己的路径（放在仓库之外）
cargo test --workspace                   # 不需要游戏数据
cargo run -p victory -- config           # 检查路径
```

存档、设置与 `crashes.log` 在数据目录（默认 `%LOCALAPPDATA%\victory\data`），派生数据在缓存目录。

### 输入

XInput 手柄。没有手柄时，标题窗口获得焦点后键盘当手柄用：

| 按键 | 手柄 |
|---|---|
| W A S D / I J K L | 左 / 右摇杆 |
| 方向键 | D-pad |
| Enter、Backspace、X、Y | A、B、X、Y |
| Q / E、Z / C | 肩键、扳机 |
| F / H | 摇杆按下 |
| Esc、Tab | Menu、View |

### 命令

```
victory inspect <exe|dll> [--imports] [--exports]
victory census [paths...] [--missing] [--strict]
victory lib-exports <import.lib> [--list]
victory shader-info [paths...] [--verbose] [--disasm]
victory translate [paths...] [--validate] [--pipelines] [--list] [--jobs N]
victory run <exe> [--execute] [--unimplemented trap|zero] [--strict]
            [--console series-x|series-s] [-- <title arguments>]
victory config
```

## 六、已排除的方向（有实测依据，别再重复投入）

| 方向 | 排除依据 |
|---|---|
| 显存满 | 纹理额度收到 82%、显存只用 3.65 GB，照样卡死 |
| 管线吞吐 | workers 2→8、等待预算 500 ms→60 s，丢弃从 903 降到 135 每帧，照样卡死 |
| 我们的锁（`lookup`） | 已修，卡点从 `card copy` 挪走但没消失 |
| 围栏 / 提交 | 围栏欠账 0.00、显卡约 3% 忙 |
| 文件 I/O | 271 MB 同步读只用 263 ms，且守卫记账 0 ms |
| 丢 draw | `WAIT_IDLE=0` + `WAIT_MS=60000` 同时开、完全不丢，照样卡死 |
| 「30 秒无帧超时」 | 崩前 0–3 秒还有帧（心跳行曾被误当帧线，是测量错误） |

## 七、已知问题

- **进不了世界**（见第三节）。这是当前唯一的拦路虎，且已确认是**死锁**：
  全线程快照显示所有线程都在等，没有"正在跑且持有锁"的线程。
- 3D 世界期的帧率、抖动、以及 16 GB 机器上是否真够，**全部未测** ——
  只量过加载期的账，不能拿加载期数字冒充世界期。
- 工作集上限是**用磁盘换物理内存**：被换出的页进 pagefile，
  `private`（提交量）可达 18 GB。若换出的页立刻被读回，会变成抖动。
- 上游记录的部分已知问题（如阴影区域偏黑）在本分支未逐项复验，状态未知。
- 许多改动是针对本标题与本显卡的，代码里用 `shortcut:` 标出的地方是对主机行为的近似。

## 八、回退

这个仓库的存在意义就是**可回退**。存档点：

```
提交 3af79e2  分支 lowram/archive-2026-12-02
```

```bash
git fetch origin
git reset --hard 3af79e2          # 整个工作区回到存档点
```

只取回某个文件：

```bash
git checkout 3af79e2 -- crates/victory-gpu/src/stuck.rs
```

配套的完整交接记录在 **[`notes/交接-2026-12-02.md`](notes/交接-2026-12-02.md)**：
36 节，逐条记录每一步的证据、被推翻的假设、以及作者自己下过头又撤回的结论。
**接手请先读这一份。**

## 九、下一步

当前唯一拦路虎是一把被永久持有的 Rust 锁。下一次要做的是**给 `Mutex` 加持有者追踪**：

```
lock() 时记下「线程 id + 文件:行号」，解锁时清除；
心跳在 stuck=true 时把这张表打出来
```

这是唯一能直接点名"谁拿着锁不放"的探针。全线程快照已经排除"有线程在跑并持有锁"，
所以要记录的是**每一个** `Mutex` 的持有者，而不是再采一次 RIP。

## 十、调试开关

发布版没有调试辅助。需要时用 `--features diagnostics` 构建（见第五节）。

| 变量 | 作用 |
|---|---|
| `VICTORY_LOG=<target>=debug,...` | debug / trace 输出 |
| `VICTORY_STACKS=20,60` | 在第 20、60 秒打印所有线程的栈 |
| `VICTORY_WATCH=<rva>,...` | 标题内存某处 u32 变化时记录 |
| `VICTORY_KEYS=30:Enter,35:X` | 到点按键（有无焦点均可） |
| `VICTORY_CRASH_SAVE=<rva>:<len>,...` | 崩溃时把标题内存存到缓存目录 |
| `VICTORY_CAPTURE=<dir>` | 保存呈现帧（2 的幂帧号，或 `VICTORY_CAPTURE_FRAMES=<列表>`） |
| `VICTORY_DUMP_TARGETS=1` | 配合上两项，保存那些帧的每个渲染目标 |
| `VICTORY_D3D12_DEBUG=1` / `_GBV=1` / `_DRED=1` | 主机调试层 / GPU 校验 / GPU 故障时的分配与在飞命令 |
| `VICTORY_D3D12_WARP=1` | 主机设备跑在软件适配器上（很慢） |
| `VICTORY_PIPELINE_WAIT_MS=<ms>` | 每帧等后台管线创建的预算（默认 500） |
| `VICTORY_PIPELINE_WAIT_IDLE=0` | 不再"只在显卡空闲时才等" |
| `VICTORY_PIPELINE_WORKERS=<n>` | 管线编译线程数 |
| `VICTORY_PIPELINE_EARLY_MAX=<n>` | 未被请求的管线队列上限 |
| `VICTORY_SKIP_PIPELINES=<hash>,...` | 跳过含指定 16 位着色器哈希的绘制/派发 |
| `VICTORY_GPU_TIMING=1` | 逐列表计时，慢列表带最慢命令 |
| `VICTORY_SHADER_LOOP_LIMIT=<n>` | 翻译后着色器循环每 lane 迭代上限（默认 2^20） |
| `VICTORY_AUDIO_CAPTURE=<file.wav>` / `VICTORY_XMA_DUMP=<dir>` | 录制音频 / 导出 XMA 语音上下文 |

**本分支新增**

| 变量 | 作用 |
|---|---|
| `VICTORY_WS_CAP_MB=<n>` | 进程工作集硬上限（MB）。这就是"装回分页器"的开关 |
| `VICTORY_SECTION_LAZY=1` | 页池用 `SEC_RESERVE`（默认 0；叠加工作集上限后实测为负收益） |
| `VICTORY_PLACE_KEEP_ACCOUNTING=1` | 放置的纹理仍记一步上传队列（缓解 `+0x23cf683`，概率性，非根治） |
| `VICTORY_WAIT_LIMIT_MS=<ms>` | 提交完成等待的上限，超时报告而不是永久挂死（默认 20000） |
| `VICTORY_RSS_MAP=0` | 关掉精细内存扫描 |
| `VICTORY_HEARTBEAT=1` | 每 5 秒一行心跳：帧号 / 5 秒内帧数 / stuck / in_flight / making / 呈现线程位置 |
| `VICTORY_CALL_LOG=1` | 记录 HLE 调用（按线程），崩溃报告与卡住转储里附上 |

每次运行都会把崩溃与主机 GPU 失败追加到数据目录的 `crashes.log`。

## 十一、许可与致谢

GPL-3.0-or-later，见 [LICENSE](LICENSE)。

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak 及贡献者是这里一切的基础：
  加载器、运行时服务、Direct3D 12 后端、着色器重编译器。GPL-3.0-or-later。
- **[XCL](https://github.com/ivall/xcl)** by ivall 及贡献者（GPL-2.0-only）
  曾作为同一标题在另一层下行为的参照；受其启发的修改均在 VIctory 的代码里重写。
- 内存页视图的守卫代码来自 **myokex**（[victory-amd](https://github.com/myokex/victory-amd)，提交 `c6dc4d8`），
  它改编了本仓库的 PR #115（Spexivus）、joroyt 的修正，以及 VIctory #1122 的一部分（tightfall）。
  内核读入标题内存时的"旁读"修法来自 **Joshua Odom**（同族 fork 的提交 `10ea38e`）。
  两者除一处合并冲突外原样保留。
- 本分支的低内存改造在 [Claude Code](https://claude.com/claude-code) 辅助下完成。

---

## English summary

This repository is an **archive** of a low-memory branch of
[fxceless/victory-fork](https://github.com/fxceless/victory-fork), a fork of
[VIctory](https://github.com/Marvisak/VIctory) — a compatibility layer that runs
an Xbox Series title on Windows from files the user supplies. The upstream fork
was taken down by GitHub on 2026-12-01 (`451`, DMCA); the full upstream history
is kept here so the lineage survives without a fork marker.

**Goal:** run on a 16 GB RAM + 8 GB VRAM machine — system memory 7–8 GB, video
memory 5–6 GB, together under 13.5 GB. The rule is not to cut the budget but to
make the whole cost be *released and written back*: a bounded working set that
can be reclaimed, not one that only grows.

**Status:** the memory side is met — working set peaks at 7.28–8.00 GB against a
target of 7–8 GB, video memory 3.2–6.2 GB, about 11–12 GB together, and the
working set stays pinned at 8.00 GB even while commit climbs to 18.5 GB during
the stall. **The game cannot be played yet:** at the world load the presenting
thread blocks on a Rust lock held by another thread (20 of 20 samples in
`ZwWaitForAlertByThreadId`), the window stops responding, and the title's own
timeout then faults at `+0x23cf683`. Video memory full, pipeline throughput,
fences, file I/O and dropped draws were each ruled out with measurements.

**No game files are included.** See `notes/交接-2026-12-02.md` (Chinese) for the
full handover: 36 sections of evidence, disproved hypotheses and withdrawn
conclusions.

GPL-3.0-or-later.
