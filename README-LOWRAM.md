# VIctory — 低内存移植分支（GTA6 Xbox 版 → PC）

本仓库是 [fxceless/victory-fork](https://github.com/fxceless/victory-fork) 的**分支存档**，
用于在原有工程之上记录「把内存开销压到低配 PC 能跑」这条改造线的工作。

**它是存档，不是新项目。** 目的有两个：一是留一个可回退的存档点（后续改动可能会破坏代码），
二是把每一步的实测数据和踩过的坑原样留下，方便接手的人不必重跑。

---

## 这是什么

原项目 `victory-fork` 是一个 Xbox 版 GTA6 的 PC 移植层：把标题的 Xbox 可执行文件加载起来，
用自研的 HLE 层实现它的系统调用（`xmem`/`apu`/`files`/`d3d12` 等），
再通过 vkd3d-proton 把 D3D12 翻到 Vulkan。

本分支做的事**只有一件**：让它在**内存有限**的机器上跑起来。

## 目标与判据

| 项 | 目标 |
|---|---|
| 系统物理内存（工作集峰值） | **7–8 GB** |
| 显存占用 | **5–6 GB** |
| 两者合计 | **≤ 13.5 GB** |
| 目标硬件 | **16 GB 内存 + 8 GB 显存** |

判据来自主机本身：XSX 只有 13.5 GB 可用内存就能跑同一个世界，
所以加载世界就涨破 14.76 GB 一定意味着**释放路径没实现、或被移植层挡住了**。

**指导原则不是"砍预算"**，而是让整笔开销在合理范围内**被释放与回写**：
工作集必须有界、内存要能回收 / 回写 / 复用，而不是单调只进不出。

## 现状（2026-12-02）

**内存侧已达标**，多趟一致：

| 指标 | 实测 |
|---|---|
| 工作集峰值 | **7.28 / 7.93 / 8.00 / 8.00 GB** |
| 显存 | 3.2 – 6.2 GB（可用 `VICTORY_TEXTURE_ROOM_PERCENT` 标定区间） |
| 合计 | 约 11 – 12 GB |
| 卡死期间 | private 冲到 18.5 GB 时，工作集仍被钉在 8.00 GB |

**但"能运行游戏"这一条未达成**：过场动画结束、开始加载世界时，
呈现线程阻塞在一把被永久持有的 Rust 锁上（`ZwWaitForAlertByThreadId`），
Windows 显示「未响应」，20–30 秒后标题按自己的设计在 `+0x23cf683` 故意 fault。

## 这个分支加了什么

**夹具 / 开关**
- `crates/victory-hle/src/wscap.rs` — 工作集上限（`VICTORY_WS_CAP_MB`）。装了台"分页器"：
  这台机器有 31.6 GB，Windows 没有任何理由回收，所以每页都留着，工作集才会涨到
  任何主机标题都不可能有的尺寸。
- `run_past_burst.bat` 里的默认值，每个都带实测注释与回滚办法：
  `VICTORY_WS_CAP_MB=8192`、`VICTORY_SECTION_LAZY=0`、`VICTORY_PLACE_KEEP_ACCOUNTING=1`。

**诊断工具**（都在 `--features diagnostics` 下）
- `crates/victory-gpu/src/rssmap.rs` — 全量地址空间扫描：按类型 × 地址半区 ×
  保护属性 × 分配大小分类，**含驻留字节**；在工作集创新高时触发，不是定时采样。
- `crates/victory-gpu/src/stuck.rs` — 卡住时的现场取证：挂起线程取 RIP →
  `VirtualQuery` 得模块 + 偏移 → **dbghelp 读 PDB 得函数名**；另有全线程快照。
- `crates/victory-gpu/src/watch.rs` — 面包屑（带线程号，只报呈现线程的那条）。
- `crates/victory-loader/src/thunks.rs` — 按线程的 HLE 调用环形缓冲。

**文档**
- `notes/交接-2026-12-02.md` — **主交接文档**，36 节，记录每一步的证据、
  被推翻的假设、以及我自己下过头又撤回的结论。接手先读这一份。

## 已修掉的真问题

1. `shadow::lookup()` 持全局 `buffers()` 锁跨驱动调用（创建 D3D12 资源时不放锁）。
2. 7 处 `WaitForSingleObject(event, INFINITE)` → 有界等待，超时报告位置而不是永久挂死。
3. `VICTORY_SECTION_LAZY` 的默认值：先设 1，实测叠加工作集上限后变成负收益，改回 0。
4. `census` 的 `buf UAV SYS` 补上 placed / committed 的**字节数**（原来只有个数）。

## 已排除的方向（有实测依据，别再重复投入）

| 方向 | 排除依据 |
|---|---|
| 显存满 | 纹理额度收到 82%、显存只用 3.65 GB，照样卡死 |
| 管线吞吐 | workers 2→8、等待 500 ms→60 s，丢弃 903→135，照样卡死 |
| 围栏 / 提交 | 围栏等待 0.00、显卡约 3% 忙 |
| 文件 I/O | 271 MB 同步读只用 263 ms |
| 丢 draw | 两个开关一起开、完全不丢，照样卡死 |
| 「30 秒无帧超时」 | 崩前 0–3 秒还有帧（心跳行曾被我误当帧线） |

## 怎么用

需要自备游戏文件，本仓库**不含任何游戏数据**（见 `.gitignore` 顶部的 RULE #1，
以及 `docs/asset-policy.md`）。构建：

```
cargo build --profile diag -p victory --features diagnostics
```

跑局（参数是秒数）：

```
cmd /c "E:\path\to\run_past_burst.bat 200"
```

`target/diag/` 下需要 5 个 DLL：`d3d12.dll`、`d3d12core.dll`、`dxgi.dll`、
`libgcc_s_seh-1.dll`、`libstdc++-6.dll`。

## 下一步

当前唯一拦路虎是一把被永久持有的 Rust 锁。下一次要做的是**给 `Mutex` 加持有者追踪**
（`lock()` 记下线程 id + 文件:行号，卡住时把这张表打出来）——这是唯一能直接点名
"谁拿着锁不放"的探针。全线程快照显示所有线程都在等，没有持有者在跑，是死锁特征。

## 致谢

全部基础工作来自 [fxceless/victory-fork](https://github.com/fxceless/victory-fork)。
本仓库只在其之上做低内存方向的改造，并保留完整历史以便对比与回退。
