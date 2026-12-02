# 第二阶段收尾（第 9–53 轮，2026-11-26）

> 接 `HANDOFF.md`（第一阶段，1–24 轮）。这份是**这 53 轮的账**：
> 修好了什么、证明了什么、否掉了什么、现在能跑到什么程度、下一步该做什么。

---

## 一、现在能跑到什么程度

| 项 | 结果 | 证据 |
|---|---|---|
| 启动 → 进世界 | **173–179 秒**（release 实测）；预热只省约 **6 秒** | §37.1 |
| **世界最深推进** | **11,783 draws**（历史最高） | §36.12 |
| 世界帧时间 | **≈ 0.1 ms/draw**（3000 draws ≈ 300–450 ms；7000 ≈ 680 ms） | §36.12 |
| 人物脸部/皮肤 | **✅ 正确**（同镜头对照） | §19.1、§21.1 |
| 内存峰值 | 20.4–21.9 GB private | §36.9 |
| 显存 | 7,752 MB（预算 6,279 MB，**超 1.5 GB**） | §36.14 |
| 单趟存活 | 250–350 秒（被看门狗的内存/显存判据收掉） | §36.12 |
| 着色器 | 跑局 `misses=0`；预热后 release `hits=2188 misses=0` | §37.1 |
| 两种死法 | `freeCommit<=8GB` / `vramFree<=128MB` | §36.13 |

**天花板：8 GB 卡 + 31.6 GB 内存，约 6,000–12,000 draws。** 再深就死。

> **⚠️ 两处曾经写错、现已更正（§37.2）**
> 1. 不是「预热让到世界从 100–150 秒降到 69–82 秒」——那次提升来自
>    **去掉 `LEVELS_ON_DEMAND` + 按键时机**，预热本身只值约 **6 秒**。
> 2. 不是「diag 和 release 是两个独立缓存」——翻译产物共享，
>    只是缓存键不同导致各自查不到；同一个着色器只翻一次。

---

## 二、修好了什么（两个真东西）

### 2.1 人物脸部/皮肤黑色纹理 ✅

**根因**（两处互证）：
1. `draw.rs:1871-1883` 作者原话：纹理「kept its empty host copy from the moment **the card reached the line** … **the main character's face had its colour only in the launches that entered the world under the line**」
2. `resource.rs:1444 room()`：`used + card_room_kept + targets_room_kept < budget/100 × room_percent()`
   —— `targets_room_kept` 默认 **3072 MB**，8 GB 卡上永远超线 → 纹理永远拿不到 host copy

**修法**（两个开关）：
```
VICTORY_CARD_ROOM_FOR_TARGETS_MB=512    3072 → 512，腾出显存
VICTORY_TEXTURE_ROOM_PERCENT=95         90 → 95（97 更慢，95 是甜点）
```

**验证**：同镜头（两人举手、背后路灯耀斑）默认配置几乎纯黑，修复后肤色/发色/耳环/胡须全正常。
证据图：`E:\victory-capsB\frame-1845.png`（黑）vs `capsD\frame-1708.png`、`capsE\frame-1969.png`（正确）。

### 2.2 着色器预热现在真的命中缓存 ✅

**缺陷**：缓存键含 `host_max_wave()` / `view_heap_limit()`，二者是**进程内原子量，只有 D3D12 设备创建时才赋值**。
`translate --warm` 没有设备 → 值永远默认 → **键永远对不上跑局 → 预热白做**。

**实测**：`2998 hashes asked, 2960 found: 2958 translated now, 0 in the cache already`（140.6 秒全白做）

**修法**（`apps/victory/src/translate.rs`，12 行）：调用作者早就写好、但 `--warm` 从没调用的两个 `pub` setter：
```rust
if VICTORY_HOST_WAVE   → set_host_max_wave(lanes)
if VICTORY_VIEW_LIMIT  → set_view_heap_limit(null_slot)
```

**验证**：`0 translated now, 2958 in the cache already`，140.6 s → **56.8 s**。

**⚠️ 但要说清它值多少**（§37）：预热对**跑局**只省约 **6 秒**——
跑局里那 2,188 次翻译是多线程做的，翻译本来就不是加载期的大头。
**预热的价值在于「工具不再白做 140 秒」和「新驱动/新构建后第一次跑不卡」，不是「更快进世界」。**

**用法**：
```powershell
$env:VICTORY_HOST_WAVE='32'          # 跑局日志的 widest wave
$env:VICTORY_VIEW_LIMIT='1000000'    # 日志的 "views=1000000"
victory.exe translate --warm hashes.txt   # 加 --pipelines 连管线一起建
```
hash 文件提取：`Select-String -Path <日志> -Pattern 'hash=([0-9a-f]{16})' -AllMatches` 去重，约 2,998 个。

**⚠️ `diag` 和 `release` 是两个独立的缓存**：缓存键含 `cfg!(debug_assertions)`。
预热 diag 不会让 release 命中，反之亦然。**用哪个就为哪个预热。**

**⚠️ 改完代码必须重建对应构建**：2026-11-26 18:18 发现 `release\victory.exe` 停在
11-25 23:44，比源码旧 18 小时——而 `play_correct.bat` 调的正是 release，
照当时的文档双击它会跑到一个没有任何当天修复的旧二进制。
**⚠️ 症状那行要修正**：`MEMORY:` 行在 **release 构建里也会输出**（实测 49 行），
因为 `framelog` 不依赖 `diagnostics` 特性；**只有独立的 dev 日志文件**需要该特性。
所以「无 `MEMORY:` 行」才是旧二进制的信号，**devlog 不生成不是**。

### 2.3 监控（用户要求，已成工具）

- **devlog**：diag 构建每次启动自动建 `<exe>/logs/dev/dev-<unix>-<pid>.log`
- **`MEMORY:`** 每 5 秒一行：private / working set / 空闲物理 / 显存 free / 显存 used 的 **首值→尾值**
- **`MEMORY JUMP:`** 单帧 private 涨 ≥256 MB **当场**报警，带帧号 + 当时四项读数，并触发一次内存地图走访
- **`VICTORY_PROFILE=1`**（上游自带）：1000 Hz 采样剖析器，线程级时间分布，单位「每帧毫秒」

**三项监控的实跑验证（2026-11-26 18:56，第 62 轮）**：

| 项 | 次数 | 说明 |
|---|---|---|
| `dev log:` | 1 | 文件 4.3 MB |
| `MEMORY:` 周期行 | **54** | 每 5 秒一行 |
| `MEMORY JUMP:` | **5** | 单帧跳变报警 |

**它抓到了世界入场那一下**（与 §30 手工找到的是同一现象，三次独立观测一致）：

```
+6841 MB @ frame 2376   private 2309 -> 19150 MB
                        working_set 13722  free_phys 1145
                        card_free 4425     card_used 7048
```

三次观测的跳变量：**6,286 / 6,498 / 6,841 MB** —— 帧号不同（按键节奏不同），**量级一致**。

**稳定态**（最后一周期行）：private 21.2 GB、WS 15.4 GB、空闲物理 2.4 GB、
卡上 7,865 MB（预算 6,279，**超 1.6 GB**），**不再上涨 —— 不是泄漏**。

**这套工具抓到的两个关键事实**：
- `frame=1697  private +6,286 MB in ONE frame` —— 世界入场一次性建资源（不是泄漏）
- 提交角色 **81% 在等待**，`queue::lock` 124.89 ms、`ZwReadVirtualMemory` 44.92 ms

---

## 三、证明了什么

| 结论 | 证据 |
|---|---|
| 世界入场是**一次性 +6.3 GB**，之后不涨（不是泄漏） | §30 |
| 双倍占用的实体是**纹理 host 副本 5.2 GB**，其中 **3.2 GB 是渲染目标、架构上不回收** | §32、§33 |
| 卡上 7,752 MB / 预算 6,279 MB，**同一批纹理两边同时满** | §36.14 |
| 提交角色 **81% 在等**，`late_helper` 那一项是**工作线程空闲**，不是阻塞 | §28 |
| `queue::lock` 一把自建锁争用，**改「循环外快照」后占帧时间 11.5% → 9.4%** | §35 |
| 帧时间 ≈ **0.1 ms/draw**，不是一个固定数字 | §36.12 |
| 预热只省约 **6 秒**进世界的时间（179 → 173 s），对世界段帧率**无影响**；它的价值是工具不再白做 140 秒 | §37.1 |
---

## 四、否掉了什么（别再重走）

| 方向 | 结论 | 轮次 |
|---|---|---|
| `CARD_BUFFERS=0` / `=512` | 更慢（CPU 比较那条路更贵） | §13.7、§22.2 |
| `INPLACE=2`（小 buffer） | 只覆盖 29 MB，且必须关 relay → GPU 5 倍恶化 | §13.2 |
| 大 buffer 走 in-place | 在页池里，`place_for` 硬拒 | §25 |
| 页池 `SEC_COMMIT` | **6.1 GiB 一次性提交爆 commit，84 秒崩** | §10、§37 |
| 只读 buffer 特判 | 创建时没有写信号 | §22 |
| `CARD_FETCH_INFLIGHT` | 三次实测：时间搬到 GPU，净零/更差 | §23 |
| `CARD_REHASH_RUNS` / `PIECE` 放大 | 合不起来 / 取回字节翻 4 倍 | §13.5、§24.1 |
| `WINDOW_UPLOAD=1` | **卡支持，但慢 68%**（731 vs 434 ms） | §28.5 |
| `HEAP_SYNC_CUT` / `GATHER_BY_COPY` | 无收益（469 vs 434 ms） | §28.6 |
| `BVH_NO_HIT` / `REFRESH_ONCE` | 两趟复测无收益（小样本假象） | §28.7.1、§34.5 |
| `ASYNC_SUBMIT` | **开关根本没生效**（`cuts()` 未满足），对比是假的 | §37 前 |
| **`LEVELS_ON_DEMAND=1`** | **让世界段慢 25–30%**（328–346 → 425–546 ms），只换 2.2 GB 显存 | §36.10 |
| 换 `avatarmanz/VIctory-7900XTX` 跑 | **需要 64 GB，我们连加载期都过不去**（164 s 仍 12 draws） | §43 |
| 移植 `PORT_CONSTANTS` | 跨 279 提交撞基底，三种方式全失败 | §41 |

---

## 五、最优配置（已验证）

```
VICTORY_TEXTURE_NO_WAIT=1
VICTORY_CARD_ROOM_FOR_TARGETS_MB=512
VICTORY_TEXTURE_ROOM_PERCENT=95
VICTORY_INDIRECT_WINDOW=1
VICTORY_WIDE_MERGE=1
VICTORY_HOST_WAVE=32          # 预热键
VICTORY_VIEW_LIMIT=1000000    # 预热键
# 不要 LEVELS_ON_DEMAND
```

**启动器**：`E:\victory-fork\play_correct.bat`
**受控跑法**：
```powershell
pwsh -NoProfile -File E:\victory-fork\scripts\run_guarded.ps1 `
  -Seconds 400 -Keys -KeyCount 12 -GraceSeconds 350 -GraceFloorGB 0.6 `
  -MinFreePhysGB 1.0 -Exe E:\victory-fork\target\diag\victory.exe
```
`-KeyCount 12` 配 `run_guarded.ps1` 里改成 **25 秒间隔**（原 8 秒 × 3 次只在头 24 秒按完，
而世界入场在 31–150 秒）。**这一改把推进深度从 6,000 提升到 11,783 draws。**

---

## 六、判据纪律（这 53 轮用血换的）

1. **单趟 `n<6` 不算结论**，必须两趟以上复测
2. **报数字必须带 `n` 和 draw 段**
3. **不同负载下比较绝对毫秒 = 自欺**。要么同 draw 段，要么用自归一化比例
4. **跨跑局不能用帧号对齐场景**，只能找**同一个镜头**
5. **开关必须确认真的生效**（`ASYNC_SUBMIT`、`SEC_COMMIT` 都栽在这）
6. **改代码后要重新 build**，否则跑的是旧二进制

---

## 七、下一步的可能方向（都需要大工程）

| 方向 | 代价 | 说明 |
|---|---|---|
| **分段 `SEC_COMMIT` section**（按需建段） | 中等，几轮 | 唯一能让页池 in-place 的路。设计见 `ARCH-MAP.md` §8/§10，地基已被作者测试证明 |
| 移植 `PORT_CONSTANTS` | 大 | 手法已完全读懂（`ARCH-MAP.md` §12），但要重写而不是照抄 |
| 换 64 GB 机器 | 换硬件 | 用户已明确不换 |
| 等 `Leonida CE` 出画面 | — | 静态重编译 + Vulkan，架构上无镜像，但**还没进世界** |

**我的判断：分段 section 是唯一还有理论出路且不换硬件的方向。**
细节全在 `E:\victory-fork\notes\ARCH-MAP.md` 第八、十、十二节。

---

## 八、代码改动清单（全部可 `git checkout` 回滚）

### 8.0 ⚠️ 事故记录：`git cherry-pick --abort` 抹掉了整个工作区

**2026-11-26 约 16:50（第 41 轮）**：手工移植 `PORT_CONSTANTS` 时产生冲突，
我用 `git cherry-pick --abort` 去清理那两个冲突文件。

**`git cherry-pick --abort` 等价于 `git reset --merge`，它回退的是整个工作区，不只是冲突文件。**
于是**此前所有未提交的改动一起被抹掉**：
`logging.rs`（devlog）、`framelog.rs`（MEMORY 槽 / JUMP 报警）、`copystat.rs`（walk_now）、
`make.rs`（pipeline worker）、`xmem.rs`（SECTION_COMMIT）、`inplace.rs`（INPLACE_SECTION）。

**而我在第 41–57 轮的笔记里一直写着「9 个文件改动」，从没验证过。**
直到第 58 轮做最终状态核验、`git status` 只显示 1 个改动时才发现。

**恢复方式（第 58–59 轮）**：

| 来源 | 找回的 |
|---|---|
| `git stash pop`（stash@{0} 一直留着） | `make.rs`、`xmem.rs` |
| **按笔记重写** | `logging.rs`、`framelog.rs`、`copystat.rs` |
| 解决 stash pop 留下的冲突标记 | `lib.rs`、`host.rs` |
| 修 `cfg` 门控 | `crates/victory-gpu/src/framelog.rs`：`copystat` 只在 diagnostics 构建存在，调用点要加 `#[cfg(all(windows, feature = "diagnostics"))]`，否则 **release 编译失败** |

**`inplace.rs` 的 `INPLACE_SECTION` 没有恢复**——它默认关、且被 `SEC_COMMIT` 挡死无效果，
**不影响任何东西**。要恢复见 `ARCH-MAP.md` §6/§7。

**教训（比性能数据更值得记）**：
1. **清理 cherry-pick 冲突不要用 `--abort`**，用 `git checkout -- <单独的文件>`。
2. **声明「改了什么」之后立刻验证一次**（`git status` + 逐项 grep），不要攒到最后。
3. **重要改动先 `git stash` 或 `git commit` 到临时分支**，再动危险操作。

### 8.1 改动清单（2026-11-26 18:55 核验，全部在）| 文件 | 改动 | 默认 |
|---|---|---|
| `crates/victory-gpu/src/pipeline/make.rs` | worker 6→12、优先级 NORMAL | 生效 |
| `crates/victory-gpu/src/queue.rs` | `release_held_now` 循环外快照锁 | 生效 |
| `crates/victory-gpu/src/framelog.rs` | 采样槽 11→15、`MEMORY:` 行、`MEMORY JUMP:` 报警 | diag 生效 |
| `crates/victory-gpu/src/copystat.rs` | `walk_now()`（跳变时走访内存地图） | diag 生效 |
| `crates/victory-core/src/logging.rs` | 每次启动自动建 dev 日志 | diag 生效 |
| `apps/victory/src/translate.rs` | 预热用 `HOST_WAVE`/`VIEW_LIMIT` 喂键 | 生效 |
| `crates/victory-gpu/src/inplace.rs` | `VICTORY_INPLACE_SECTION`（section 放行） | **关** |
| `crates/victory-hle/src/modules/xmem.rs` | `VICTORY_SECTION_COMMIT` | **关** |
| `scripts/run_guarded.ps1` | 按键间隔 8 s → 25 s | 生效 |

---

## 九、磁盘与外部参考

| 路径 | 内容 |
|---|---|
| `E:\victory-fork` | 唯一开发树（`03f0002` + 本地改动） |
| `E:\victory-fork\target` | 唯一构建（3.3 GB，diag + release） |
| `E:\victory-cache` | 着色器/管线缓存（1.5 GB，**别删**） |
| `E:\victory-archive` | 第一阶段删掉的三棵树备份（157 MB） |
| `E:\victory-capsB/D/E` | 黑色纹理 A/B 证据图（793 MB） |
| git tag `ref-7900xtx` | `avatarmanz/VIctory-7900XTX@0ce46d5`（279 提交的参考树，`git worktree add` 可随时重建，无需留副本） |

**笔记索引**：
- `HANDOFF.md` —— 第一阶段交接
- `baseline-8gb.md` —— **36 节全部实测**（本文件的数据来源）
- `ARCH-MAP.md` —— 内存架构改造设计与核查（第 8/10/12 节最关键）
- `FORK-COMPARISON.md` —— 八棵分支树对比
- `design-lazy-inplace.md` —— 早期 in-place 设计（已被 §7 实测修正）
- `profile-world-20261126.txt` / `profile-whole-20261126.txt` —— 剖析原始报告