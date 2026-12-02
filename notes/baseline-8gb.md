# 8 GB 显存 / 32 GB 内存下的实测与结论

日期：2026-11-25 晚。机器：RTX 5060 8 GB / 31.6 GB RAM / Windows 11。
树：`E:\victory-fork` @ `9376fd6`，diag 构建。

## 一、结论先说

**能跑进世界并渲染。** 4395 draws/帧、GPU 146 ms，画面在出。帧率约 1–2 fps，离可玩还远，但"显卡没参与渲染"的阶段已经过去了。

挡住之前所有跑局的不是内存不足，是两件被误读的事：

1. **6.2 GB 的 pagefile 预留被当成了内存压力**
2. **纹理刷新在等一把锁，848 ms/帧**

## 二、内存地图（实测，166,885 个 region）

`VICTORY_MEMSTAT=1`，诊断构建每六条内存行打一次。

| 类别 | committed | **实际在物理内存** |
|---|---|---|
| 标题的堆（private，控制台地址） | 4664 MB | 1947 MB |
| 标题页的视图（mapped，控制台地址） | 7294 MB | 3842 MB |
| 标题的页池（mapped，≥1 GB） | 6236 MB | **0 MB** |
| 进程堆段（private，15.8 MB × 116） | 1833 MB | 1813 MB |
| 4 MiB 窗口及其他 | 1805 MB | 1777 MB |
| 写合并（与卡共享的缓冲） | 7038 MB | 618 MB |

**物理内存真实占用 ≈ 10.0 GB。** 与 XSX 的 13.5 GB 预算同一量级，符合"标题只要 10 GB"的判断。

那个一直报的 `private 18.6–20.4 GB` 里，**6.2 GB 页池在物理内存中占 0 MB**（`SEC_RESERVE`，纯 pagefile 支撑），7 GB 写合并只占 618 MB。**看门狗对着这些预留开枪，等于在误杀。**

⇒ 判据 `-MinFreePhysGB` 必须放到 **2.0**。4.0 会在世界加载点（约 115 秒）稳定误杀。

## 三、CPU 90% / GPU 0% 的根因

`textures` 一栏 848 ms/帧，作者在 `texture.rs::no_wait` 的注释里写明了：

> 世界流式加载时 runtime 一直在改映射，每帧 150–360 次刷新全在等那把锁……1345 of 1381 ms、3630 of 3708 ms，全部是等锁

`VICTORY_TEXTURE_NO_WAIT=1` 绕开它（改走内核读，0.6 ms/MB 对 0.3 ms/MB）。

**实测：textures 848 ms → 2.7–11 ms。**

代价：正在重映射的纹理会晚一帧到，但不会读到半张。

## 四、世界模式那组开关在 8 GB 卡上反而有害

| 跑法 | 存活 | private 峰值 |
|---|---|---|
| 默认 + `TEXTURE_STAGE_MS=400` | 155 s | 18.72 GB |
| 全套世界模式（`RELAY=2` + `CARD_BUFFERS_MB=1024` 等） | **57 s** | 16.45 GB |
| `NO_WAIT` + 判据 2 GB | **156 s** | 20.35 GB |
| `NO_WAIT` + `CARD_FETCH_INFLIGHT` + 判据 2 GB | **167 s** | 20.11 GB |

`VICTORY_CARD_BUFFERS_MB=1024` 是给 12 GB 卡写的，8 GB 上会把卡往死里推。**不要照抄作者的组合。**

## 五、世界段的帧时间构成（4395 draws）

```
730.2 ms/frame
  preparing        159.1 ms  (copies 90.6 ms / 153.4 MB, textures 11.1 ms)
  on the GPU       146.1 ms
  copying back     285.9 ms  / 53.4 MB      ← 最大项，5.4 ms/MB
  (其余 ≈139 ms)
```

正常 copy-back 单价约 1.0 ms/MB，这里 5.4 ms/MB。旧树的结论：**约 90% 的时间是「为 0.18 MB 的变化去比较 1.3 GB」**。

`VICTORY_CARD_FETCH_INFLIGHT=1`（作者的 PR #648）把 copy-back 从 **285.9 → 105.4 ms**，但同趟 GPU 冒出 656.8 ms 尖峰，帧率没净涨。作者自己也写「no frame-time gain claimed」。

## 六、还没解决的

1. **管线建设**：`2319 → 1075 being made`，三分钟还没建完；`dropped 300–1837 draws/帧` 就是它们。这是帧率抖动的主因之一。
2. **copy-back 5.4 ms/MB**：要动写回粒度（按脏页而不是整段比较），不是开关能解决的。
3. **显存只剩 170–600 MB**：8 GB 是硬顶，`LEVELS_ON_DEMAND=1` 能省 3.1 GB 但作者只在软件适配器上验过。

## 七、当前可复现的跑法

```powershell
$env:VICTORY_MEMSTAT = '1'
$env:VICTORY_TEXTURE_NO_WAIT = '1'
pwsh -NoProfile -File E:\victory-fork\scripts\run_guarded.ps1 `
  -Seconds 400 -Keys -MinFreePhysGB 2.0
```

**不要**加世界模式那组。`run_guarded.ps1` 已把 `MinFreeVramMB` 设成 128（1536 会误杀）、`MinFreeCommitGB` 8。

---

## 八、2026-11-25 夜：管线通了、copy-back 通了、画面确认正常

### 8.1 画面是对的（截图证据）

`VICTORY_CAPTURE=E:\victory-caps` + `VICTORY_CAPTURE_WORLD=1`，diag 构建。抓到的帧：

- `frame-704`：GTA6 标题画（鹰、自由女神、山姆大叔），1920×1080 完整
- `frame-1200`：加载美术图（主角倚车、海边木屋，赛璐璐风），完整
- `frame-1952`：**第一个 3D 世界帧**——监狱内景，字幕「两年前，罪恶城」
- `frame-1956`：**罪恶城夜景天际线**，完整全幅

⇒ **渲染、呈现、字幕全部正常**。启动时的"白屏"是 Windows 窗口在首次 present 前的默认背景色，不是 bug。
（`present-analyst` 复证：全仓库 `ClearRenderTargetView` 只有三处且全是 `&[0.0; 4]`；present 只取 `plane.resources[0]` 照抄，无选源逻辑、无 fallback，不存在"上错目标"这条路。）

### 8.2 管线建设：`being made` 归零

改 `crates/victory-gpu/src/pipeline/make.rs`：

| 项 | 改前 | 改后 |
|---|---|---|
| worker 数量 | `available_parallelism()/2`，上限 **8**（本机 12 线程 → **6**） | 全部逻辑处理器，上限 **16**（→ 12），可用 `VICTORY_PIPELINE_WORKERS` 覆盖 |
| 线程优先级 | `THREAD_PRIORITY_BELOW_NORMAL` | `THREAD_PRIORITY_NORMAL` |

理由：标题线程在世界加载时占满所有处理器，worker 吃剩饭，三分钟只建了 133 条（要 2371 条）。

实测效果：

| 指标 | 改前 | 改后 |
|---|---|---|
| `made`（三分钟内新建） | 133 | **633**（4.8×） |
| `loaded`（库命中） | 837 | **1753** |
| 管线库文件 | 326 MB | **405 MB** |
| `being made` | 1307 一直挂着 | **0**（最终归零） |
| private 峰值 | 20.35 GB | 17.95 GB |

连带：`heap buffers` pass 从 **390 ms → 0.7 ms**（管线建完、纹理队列降下来之后）。

### 8.3 copy-back：fetch wait 打下来，但收益转移给 GPU

`VICTORY_CARD_FETCH_INFLIGHT=1` + `VICTORY_CARD_BUFFERS_MIN_MB=1`：

| | 之前 | 之后 |
|---|---|---|
| copying back | 145–252 ms | **36–60 ms** |

但同一批帧的 GPU 时间从 41–153 ms 涨到 **67–664 ms**。copy-back 原本是**干等**卡把 piece 送回来，改成在 flight 里取之后卡被塞满了。与作者 commit 里「no frame-time gain claimed」一致。

⇒ **这是总时间的搬运，不是净赚。** 要真降，得减少送回的数据量（按脏页而不是整段比较），不是改等待方式。

### 8.4 现在的账（跑满 240 s 那次）

```
3.4 fps, 298.2 ms/frame  (preparing 80.1, GPU 41.6, copy-back 145.0),  926 draws
2.3 fps, 441.9 ms/frame  (preparing 105.3, GPU 150.0, copy-back 242.5), 2092 draws
```

- 帧率 **0.5–3.4 fps**，波动主要来自 GPU 与 copy-back 的相互挤压
- 纹理队列 `waiting` 从 19455 降到 14530，**在降但没追完**（作者说 2–3 分钟，我们最长只跑到 240 s）
- 显存稳定在剩 300–600 MB，8 GB 是硬顶
- 内存判据 1 GB 时仍在 240 s 被杀（phys 0.58 GB）

### 8.5 下一步优先级

1. **让纹理队列追完**：跑满 5 分钟以上，看 `waiting` 归零后帧率是否上一个台阶（host copy 释放后内存也会自己降）
2. **copy-back 按脏页比较**：5.4 ms/MB 的根因是「为很小的变化比较整段」，要动代码不是开关
3. **`dropped (0 being made)`**：管线状态是 0 却仍在丢 draw，说明这些管线是 refused 或从没请求过，要单独查

---

## 九、2026-11-25 夜第二段：世界入场瞬间 +9.5 GB

### 9.1 真正的时间线（release 构建，`NO_WAIT` + 判据 1.5 GB）

| 秒 | phys | avail | private | ws | 说明 |
|---|---|---|---|---|---|
| 42 | 12.69 | 12.68 | 9.17 | 4.97 | 菜单/加载，健康 |
| 117 | 12.23 | 12.22 | 9.29 | 5.31 | 仍在加载，健康 |
| **156** | **2.65** | **2.03** | **18.76** | **14.40** | **突变** |

日志对应：前一帧 `12 draws/frame`，后一帧 **`2674 draws/frame`**。

⇒ **这个 +9.5 GB 是「进入世界那一瞬间」一次性分配出来的**，不是泄漏、不是纹理队列堆积。**加载期 private 只有 9.29 GB，与用户说的 10 GB 完全吻合**；世界入场时翻倍。

### 9.2 推翻了「standby 误杀」假设

改 `run_guarded.ps1` 同时记录 `\Memory\Available MBytes`（含 standby）并与 `FreePhysicalMemory` 对照：

```
phys 12.69  avail 12.68
phys  2.65  avail  2.03
```

两者几乎一致 ⇒ **standby 不是原因，之前所有跑局都不是误杀**。判据改用 `avail` 更严谨，但结论不变。（脚本已改：CSV 多一列 `available_gb`，杀局判据改判 `available<=`。）

### 9.3 为什么 9.5 GB 会翻倍：一条可疑的锁页路径

`inplace.rs` 头注释记录了两条打开方式在这台机器上的实测差异：

- `OpenExistingHeapFromAddress`：**打开时把每一页都锁进 PC 内存**（256 MiB 从未触碰：70 ms + 256 MB working set）
- `OpenExistingHeapFromFileMapping`：**不锁任何东西**（256 MiB：0.2 ms，无 working set）——但**拒绝 `SEC_RESERVE`**，而 `xmem` 的页池现在正是 `SEC_RESERVE`

⇒ 页池 6236 MB（内存地图里 `0 MB in memory`）在被打开/触碰时可能整体锁进内存，与世界入场的 +9.5 GB 形状吻合。**这是下一个要证的假设**，不是结论。

### 9.4 其他试过的开关（都不解决问题）

| 开关 | 效果 | 结论 |
|---|---|---|
| `VICTORY_LEVELS_ON_DEMAND=1` | 省下 **2189 MB 显存**（`levels on demand: 972 alive, 2189 MB not allocated`） | 显存确实省了，但 private 照样到 19.83，`textures` 反而涨到 233.8 ms/624 MB ⇒ 不解决内存墙，且拖慢 |
| `VICTORY_CARD_FETCH_INFLIGHT=1` | copy-back 145–252 → **36–60 ms** | 收益被 GPU 吃掉（41–153 → 67–664 ms），净零 |
| 全套世界模式（`RELAY=2` 等） | 57 秒就死 | 8 GB 卡上不要用 |

---

## 十、2026-11-25 深夜：page-pool in-place 这条路被否掉了

### 10.1 试的是什么

`inplace.rs` 里记着两条打开标题内存的方式，差异巨大：

- `OpenExistingHeapFromAddress`：**打开时把每一页都锁进 PC 内存**（256 MiB 从未触碰：70 ms + 256 MB working set）
- `OpenExistingHeapFromFileMapping`：**不锁任何东西**（256 MiB：0.2 ms，无 working set），但**拒绝 `SEC_RESERVE`**

而 `xmem.rs:426` 建页池时是 `PAGE_READWRITE | if on_wine() { SEC_COMMIT } else { SEC_RESERVE }`。所以假设是：**把 Windows 下也改成 `SEC_COMMIT`，页池就能走不锁页那条路，copy-back（169–323 ms）整块消失。**

### 10.2 怎么试的

`xmem.rs` 加了开关（默认关，可回滚）：

```rust
let commit_whole = on_wine()
    || std::env::var_os("VICTORY_SECTION_COMMIT").is_some_and(|v| v == "1");
...
PAGE_READWRITE | if commit_whole { SEC_COMMIT } else { SEC_RESERVE },
...
victory_gpu::title_memory_section(handle as usize, size as u64, commit_whole);
```

跑 `VICTORY_SECTION_COMMIT=1 VICTORY_INPLACE=1 VICTORY_INPLACE_MB=8192`。

### 10.3 结果：**假设不成立**

```
title memory in place: 82 windows 388 MB ... turned down: 759 view memory or not private memory
committed whole, 0 refused by the host, 0 over VICTORY_INPLACE_MB
```

- `title memory in place` 仍是 **376–392 MB**，一行没多（改前 376 MB）
- `turned down` 从 1339 降到 759–867（section 确实 committed 了，分类变了）
- **`0 refused by the host`** ← 关键：host 没拒绝，是**代码自己**判成 "view memory" 挡下的

对照 `inplace.rs` 文档：`What stage 1 covers is private memory (XMemVirtualAlloc's). View memory (the page pool) is turned down here.` ⇒ **这是硬策略，不是运行时限制。**

### 10.4 剩下的路口（以及为什么我没直接走）

要让页池真正 in-place，必须改 `inplace.rs` 放开 view memory。但同一段文档给了第二条理由：

> what a view shows changes when the title maps pages

页池的视图会随标题 map/unmap 变化，placed buffer 会**变陈旧**——这是正确性风险（画面错、可能崩），不是性能取舍。在没有单独验证的情况下不动它。

### 10.5 这一轮的净结论

- copy-back 是当前唯一可砍的大头：**169–323 ms / 12–51 MB**（合 6–10 ms/MB），构成里 `fetch 115 ms` + `等卡 45 ms`
- 内存**会稳住**：长跑 307 秒那一趟，phys 从 100 s 到 290 s 一直维持在 3.4–3.8 GB，private 19.3–20.1 GB **不再上涨**（之前的单调爬升是加载期特征，不是泄漏）
- 长跑那趟是被 **commit 判据（8 GB）** 收掉的，不是物理内存
- 稳定态帧率 **1.3–3.6 fps**，GPU 108–268 ms、copy-back 169–323 ms

---

## 十一、`VICTORY_INDIRECT_WINDOW=1` 有效（目前唯一确认的 GPU 侧大杠杆）

### 11.1 它解决什么

`draw.rs` 的文档写得很清楚：标题**每条记录发一次 mesh draw**，玩法里一帧约 3,460 次；而在每次之前，我们的 clamp 是**一次独立的 compute dispatch，夹在两次等待之间**——

> so the card went from drawing to compute and back for every record

开窗口后，一次 clamp 攒 `WINDOW_MOST = 64` 条记录，相邻记录直接读 scratch 不再起 pass。

### 11.2 实测（同 draw 量级对比）

| | 基线（无窗口） | 开窗口 |
|---|---|---|
| draws | 3890 | 3791 |
| on the GPU | **319.8 ms** | **229.4 ms**（−28%） |
| copying back | 397.7 ms | 261.7 ms |
| 帧时间 | 593.7 ms | **456.0 ms（−23%）** |

轻场景：**1339 draws → 182.4 ms（5.5 fps），GPU 只有 42.4 ms**；**508 draws → 155.1 ms（6.4 fps）**。

### 11.3 稳定性与画面（作者说它掉过两次设备，所以要盯）

- 4 趟带窗口的跑局（100 s / 121 s / 106 s / 70 s）**没有一次掉设备**，都是被内存判据收的
- 截图验证（`E:\victory-caps2`，126 帧）：加载美术图（Phil's Immigration 海报）完整；世界夜景里**两个人物、红车、路灯齐全，几何没缺**
- 画面暗是 fork 已知限制（光追的阴影/反弹光没跑），不是窗口开关造成的

⇒ **未发现它破坏正确性。** 但因为作者的两次掉设备记录，仍应视为"实验性"，长时间跑要盯 `device removed`。

### 11.4 开窗口后的帧时间构成（copy-back 变成唯一大头）

| draws | GPU | copy-back | 帧时间 | fps |
|---|---|---|---|---|
| 508 | 44.4 | 68.9 | 155.1 | **6.4** |
| 1339 | 42.4 | 83.6 | 182.4 | 5.5 |
| 2764 | 146.1 | 229.8 | 383.9 | 2.6 |
| 3912 | 150.2 | 252.0 | 427.7 | 2.3 |
| 4742 | 101.2 | 192.2 | 765.3 | 1.3 |

注意 4742 draws 那帧：GPU 101 + copy-back 192 + preparing 150 = 443，但帧时间 765 ⇒ **有 322 ms 没有归属**（等待/停顿），这也是要查的。

### 11.5 试过但无效的

| 开关 | 结果 |
|---|---|
| `VICTORY_CARD_REHASH_RUNS=1` | hash pass 仍是 316–374（`now on` 确认生效）。它只合并**相邻** piece，这里 1505 个 piece 散在 316 个 pass（≈4.8/个）⇒ 合并不起来，**无效** |
| `VICTORY_WRITE_SKIP` / `VICTORY_DIRECT_WRITES` | 都已默认开启，不是新杠杆 |
| `VICTORY_COPY_MODE=none/plain` | `none` 直接关拷贝（正确性必崩）；`plain` 只是不设守卫，不安全 |
| commit 判据放宽 8 → 4 GB | 仍被 phys/avail 1 GB 判据收掉（106 s），没换来更长观察 |

---

## 十二、2026-11-26 凌晨：并行合并与最终天花板

### 12.1 「322 ms 无归属」找到了：卡在等 CPU

```
the card's clock per frame: nothing of ours queued 594.1 ms (the card about 37% busy),
    315.0 ms of that while the submitting thread was working (the card idle behind us),
    ... the submitting thread stood waiting for the card 170.7 ms
```

**「the card idle behind us」= 315 ms/帧**：提交线程在准备时，卡完全空转。卡只有 37% 忙（重场景）/56–59%（轻场景）。

relay 其实**默认就开着**（`shadow::relay()` 为真时 `late_stage()` 直接返回 3，即最激进那档），所以不是没开并行，而是 flight 数量盖不住提交线程自己的准备时间。

### 12.2 `VICTORY_WIDE_MERGE` + `VICTORY_WIDE_REFRESH`

`wide_merge` 的文档说得很具体：

> about **630 pieces and 40 MB a frame** (run 104), each compared with the copy's CPU side byte by byte and put into title memory through the kernel ... **were then merged one after the other on the thread that settles** ... so eight threads take an eighth of them each.

实测（叠加在 INDIRECT_WINDOW 之上）：

| 配置 | draws | GPU | copy-back | 帧时间 | fps |
|---|---|---|---|---|---|
| 仅窗口 | 2764 | 146.1 | 229.8 | 383.9 | 2.6 |
| 窗口 + wide | 2538 | 102.4 | 167.9 | **288.9** | **3.5** |
| 窗口 + wide | 4140 | 132.7 | 214.6 | 397.3 | 2.5 |

约 −25%，但 draws 不完全可比，只能算**小幅收益**，不是量级变化。

### 12.3 天花板：为什么 10 fps 在这台机器上到不了

把五轮的全部世界段样本按 draw 数列出来：

| draws | GPU | copy-back | 帧时间 | fps |
|---|---|---|---|---|
| 508 | 44.4 | 68.9 | 155.1 | **6.4** |
| 1339 | 42.4 | 83.6 | 182.4 | 5.5 |
| 2538 | 102.4 | 167.9 | 288.9 | 3.5 |
| 2764 | 146.1 | 229.8 | 383.9 | 2.6 |
| 3912 | 150.2 | 252.0 | 427.7 | 2.3 |
| 4140 | 132.7 | 214.6 | 397.3 | 2.5 |
| 4742 | 101.2 | 192.2 | 765.3 | 1.3 |

真实世界的 draw 数是 **2,000–4,700**，对应 **1.3–3.5 fps**。要到 10 fps 需要 **≤100 ms/帧**，即当前速度的 **3–4 倍**。

而这一档里**每一项都已经是优化过的**：
- GPU 100–150 ms：`INDIRECT_WINDOW` 已经把 per-record clamp 从「每 draw 一次 compute dispatch」压到「64 条一次」
- copy-back 167–252 ms：`WIDE_MERGE` 已摊到 8 线程，`CARD_FETCH_INFLIGHT` 只能把时间搬到 GPU 上
- preparing 110–180 ms：拷贝 55–100 ms 已是纯内存带宽
- 另有 **315 ms 卡空转**：提交线程准备时卡无事可做，flight 盖不住

**没有任何单项剩余空间是 3–4 倍的。** 唯一量级够大的 `INDIRECT_WINDOW` 已经用掉了。

### 12.4 第二个独立封顶：跑不长

每一趟都在 **100–300 秒**被内存判据收掉（phys/avail ≤1 GB 或 commit ≤8 GB）。世界入场一次性 +9.5 GB 之后 private 稳定在 19–20 GB，而机器的 commit 上限 56.6 GB、物理 31.6 GB，还要留系统 11 GB。撑不到纹理队列追完（作者说需要 2–3 分钟）。

⇒ 就算帧率够，也**没有一次跑满过 5 分钟**。

---

## 十三、2026-11-26 凌晨续：三个新事实

### 13.1 参照系（用户提供，重要）

fork 作者跑出的最好成绩：**`10931 draws @ 277.5 ms/frame`（4 fps）**，画面里船、皮卡、木屋、棕榈树、HUD、小地图、中文地名全部正确。

**对照我这边**：3912 draws @ 427 ms。**每 draw 成本差 4 倍。** 所以「8 GB 是硬顶」的结论不成立——同样的代码别人能做到，是我没调对。

### 13.2 `VICTORY_INPLACE=2` 机制对、覆盖范围不对

实测：`3340 title buffers 29 MB (no copy, no refresh, no copy-back)` —— **3340 个 buffer 真的不再拷贝**。

但两个问题：
- 它们**合计只有 29 MB**。代码明确排除「big ones in the card's memory」（`inplace.rs:70`），而 copy-back 那 77–82 MB/帧全在大 buffer 上。
- 为满足它的正确性前提必须关 relay（`VICTORY_RELAY=0`，因为 level 2 不能与 late wait 并用），结果 **GPU 从 100–150 ms 飙到 714–808 ms**，帧率掉到 0.8–1.0 fps。

⇒ **净亏。** relay 的并行价值远大于省掉那点小拷贝。要动就得把 inplace 的覆盖范围扩到大 buffer，而不是关 relay。

### 13.3 heap pass 是「纹理 staging」，40–190 ms，尖峰 756 ms

世界段实测（`the pass over the heap per frame` 那一行，ms 全部落在「pass over textures picked by index」）：

```
11.5 → 103.6 → 79.8 → 176.9 → 33.8 → 193.0 → 75.7 → 86.6 → 104.2 → 13.8
→ 755.8 → 143.6 → 286.4 → 40.0 → 43.8 → 113.3 → 38.6 ms
```

（我早前在 §8.2 记的「390 ms → 0.7 ms」是管线建完、队列短的时候，世界段又会回来。）

### 13.4 加大 staging 预算排不动队列

`VICTORY_TEXTURE_STAGE_MB=768` + `VICTORY_TEXTURE_STAGE_MS=900` 跑一趟：

| 时间 | 队列 waiting | 已上传 |
|---|---|---|
| 13:03:24 | 24440 | 7893 |
| 13:03:30 | 22749 | 8462 |
| 13:03:35 | 20398 | 8614 |
| 13:03:41 | 20910 | 9168 |

**队列不降反升，预算不是限制。** 很可能是那些 slot 在等「它们的内存还没被标题流式写进来」（日志里的 `waiting for their memory`）——那样的话这不是我们的瓶颈，是标题自己的加载节奏。

### 13.5 本轮最好的一帧

`1259 draws @ 272.1 ms = 3.7 fps`（preparing 90.6、GPU 129.2、copy-back 162.0、heap pass 56.1）。
`3878 draws @ 394.6 ms = 2.5 fps`（GPU 161.0、copy-back 234.5）。

### 13.6 「大 buffer」的确切门槛（已定位到代码行）

`shadow.rs:3427`：

```rust
let big = cards() && size >= card_limits().0;   // card_limits().0 = VICTORY_CARD_BUFFERS_MIN_MB，默认 1 MiB
if !big && let Some(placed) = crate::inplace::place_for(key.0, len, false) {
    entry.shadow = Some(Arc::new(Shadow::placed(placed, key.0, len, false)));
    return entry.shadow.clone();
}
```

**任何 ≥ 1 MiB 的标题 buffer 都被判成 `big` → 上卡 → 必然 copy-back。** 只有 < 1 MiB 的才有资格走 in-place。这解释了 §13.2 里 `3340 title buffers 29 MB` 为什么只有 29 MB。

`inplace.rs:137 place_for` 另外三道门：窗口要 level ≥1、buffer 要 level ≥2、页池（`cover != Cover::None`）一律拒、累计超 `VICTORY_INPLACE_MB`（默认 4096 MB）也拒。

### 13.7 否定结果：不能关卡副本

试 `VICTORY_CARD_BUFFERS=0`（让 buffer 落回 CPU 可见堆，理论上免掉 copy-back）：

| | 默认（有卡副本） | `CARD_BUFFERS=0` |
|---|---|---|
| copy-back | 162–235 ms / 36–58 MB | **656.9 ms / 14.3 MB（46 ms/MB）** |
| preparing | 90–106 ms | **285–995 ms** |
| 最深 draws | 3878–4472 | 7965 |
| 存活 | 150–223 s | **340 s** |

**卡副本不能关。** 关掉之后 CPU 侧的比较与守卫开销爆炸，copy-back 一毫秒都没省下来。唯一的正面是活得久，但那来自内存压力的时间分布，不是速度收益。

⇒ copy-back 的问题不是「该不该有副本」，而是**副本同步本身太贵**（5–46 ms/MB，正常应 1 ms/MB）。要动的是同步算法，不是去掉副本。

---

## 十四、`VICTORY_PAGE_WRITES` 的位语义（重要更正）

### 14.1 我上一轮的对照实验是废的

`watch.rs:785-808` 的位定义：

```
/// 1, the guarded blocks under it are opened and count as written (host
///    copies of buffers and textures read through tables take them again);
/// 2, the placed textures picked by index that lie under it are due again;
/// 4, both also for reads to plain addresses when they have finished.
/// Unset or `guards`: bit 1 alone. `0`: nothing, counted only.
/// `1`: bits 1 and 2. `slots`: bit 2 alone. `all`: everything.
```

| 取值 | bits | 含义 |
|---|---|---|
| 未设 / `guards` | **1** | 只开守卫（默认） |
| `0` | 0 | 只计数，什么都不做 |
| `1` | **3** | 守卫 + 纹理 slot 置 due |
| `slots` | **2** | **只有 slot 置 due，把守卫关了** |
| `all` | 7 | 全都要 |

**我上一轮用 `slots`，等于把一直有效的 bit 1 关掉**，所以日志才显示 `(left as they were)`。那个对照组不能用。

作者注：「Bit 2 makes texture slots due and is the one that flooded the queue in an earlier form: still asked for by name.」——他试过会让队列冲爆，所以默认关。

### 14.2 正确配置的实测（`VICTORY_PAGE_WRITES=1`，bits 1+2）

```
79689 DirectStorage writes into physical pages (4858 MB)
 3110 guarded 64 KiB blocks of host copies lay under them (opened, taken again)   ← bit 1
 8263 slots of placed textures held their bytes, 516 of them uploaded before the write
      (made due again)                                                          ← bit 2
```

**两个位同时生效，516 个纹理 slot 被重新排队。** 默认配置下这个数是 0（那些 slot 永久留在 `left as they were`）。

⇒ **这是修「人物/皮肤黑色纹理」在机制上正确的那个配置**，代价是队列变长（作者说的 flooding）。

### 14.3 但视觉验证仍然是欠账

连续三趟（含带截图的）都在 **100–158 秒**被内存判据收掉，而世界段要 **200 秒左右**才稳定出现。抓到的最大帧全是 Leonida 加载美术图，**没有一张是有人的世界帧**。

⇒ **下一轮的第一优先级不是继续调开关，而是让跑局活过 200 秒**。否则任何纹理正确性改动都无法验证。

---

## 十五、2026-11-26 凌晨：第一次拿到「有人的世界帧」并看到正确颜色

### 15.1 怎么活到世界段的（看门狗加了保护期）

`run_guarded.ps1` 新增两个参数：

```powershell
[int]$GraceSeconds = 0,      # 保护期：这段时间内只对「真危险」开火
[double]$GraceFloorGB = 0.6
...
$inGrace = $GraceSeconds -gt 0 -and $elapsed -lt $GraceSeconds
$physFloor = if ($inGrace) { $GraceFloorGB } else { $MinFreePhysGB }
elseif ($avail -le $physFloor) { ... }
elseif (-not $inGrace -and $commit -le $MinFreeCommitGB) { ... }
```

保护期内：物理下限放到 0.6 GB、**不启用 commit 判据**；显存与磁盘（95% 持续 5 秒）两条判据始终有效。

有用的组合是 **`CARD_BUFFERS=0` + `LEVELS_ON_DEMAND=1`** ——显存占用低，内存曲线完全不同，活到 **361 秒**（历史最长）。

### 15.2 这一趟的数据

```
11,053 draws/frame @ 0.5 fps     ← 比作者的 10,931 还多
 7,162 draws @ 0.7 fps
 5,950 draws @ 1.0 fps
 3,547 draws @ 2.3 fps (426.9 ms)
 3,301 draws @ 3.0 fps (334.3 ms)
```

**纹理队列第一次真的排下去了**：`waiting 27,065 → 11,096`，累计上传 **46,252 个 / 18.9 GB**（此前几趟都停在 2 万多个 waiting 不动）。

### 15.3 画面：颜色正确（首次可验证）

配置：`TEXTURE_NO_WAIT=1` + `PAGE_WRITES=1`（bits 1+2）+ `CARD_BUFFERS=0` + `LEVELS_ON_DEMAND=1`。

抓到的世界帧（`E:\victory-caps8\frame-1901.png`）：夜景城市天际线（窗灯、绿灯、路灯），**一辆黑橙跑车，车里驾驶员红色/蓝色赛车服清晰有颜色，红色座椅**——车身、车灯、服装全都有正常颜色。

**对照**：更早那趟（`victory-caps2/frame-1722.png`）监狱场景里的两个人是**纯黑人影**。

⇒ **「人物/皮肤/建模黑色」在这套配置下有实质改善。** 这是本项目第一个可以用肉眼验证的正确性结果。

### 15.4 尚未确认的部分

- 这一趟**没有做同场景的 A/B**（没有「不开 `PAGE_WRITES`」的同一帧对照），所以还不能把改善**唯一归因**于 bits 1+2；`LEVELS_ON_DEMAND` 和 `CARD_BUFFERS=0` 也同时变了。
- 帧率**没有提升**（2.3–3.0 fps @ 3300 draws），因为 `CARD_BUFFERS=0` 的 CPU 开销很大（见 §13.7）。

⇒ 下一步：**固定住 `PAGE_WRITES` 这一个变量**做同场景 A/B，并用 `VICTORY_CAPTURE_FRAMES=<日志里的 frame 号>` 点名截图，不再靠运气。

---

## 十六、A/B 第一次尝试：变量控制住了，场景没对齐

### 16.1 两组配置（只有一个变量不同）

| | A 组（`caps8`） | B 组（`capsB`） |
|---|---|---|
| `VICTORY_PAGE_WRITES` | **`1`**（bits 1+2） | **未设**（默认，bit 1） |
| 其余 | `TEXTURE_NO_WAIT=1`、`CARD_BUFFERS=0`、`LEVELS_ON_DEMAND=1`、保护期 360 s / 0.6 GB | 完全相同 |

### 16.2 B 组干净地复现了「黑色纹理」

`E:\victory-capsB\frame-1845.png`：人物特写（帽子、头发、脸），**除发梢边缘光（紫/青/黄）与红色帽檐外，脸和身体几乎纯黑**。这和用户报的现象完全吻合。

⇒ 默认 `PAGE_WRITES`（只有 bit 1）下，人物的确拿不到颜色。

### 16.3 但场景没对齐，A/B 仍不成立

- A 组 `frame-1845.png` 是**片尾字幕**（Platform Services Direction / tom shepard / al gehring …）
- B 组 `frame-1845.png` 是**人物特写**

两趟进度不同（A 活到 361 s、B 只到 157 s），**同一帧号落在完全不同的剧情点**。所以还不能把「A 有颜色、B 黑」当成因果证据。

### 16.4 教训：截图必须按「世界相对帧」抓，不能按绝对帧号

`VICTORY_CAPTURE_WORLD` 抓的是「第一个 ≥500 draws 的帧之后的第 2/6/30/80 帧」——**这个偏移是相对世界入场算的，跨跑局可比**。下一轮应当：

1. 只看这几张世界相对帧（用文件时间或日志定位哪几个 frame 号属于这四档）
2. 或者直接用 `VICTORY_CAPTURE_FRAMES=<那四个 frame 号>` 点名

否则永远是「换了变量也换了场景」。

---

## 十七、A/B 对齐之后：`PAGE_WRITES` 的视觉效果**没有被证实**

### 17.1 世界相对帧族（这次真对齐了）

用「帧号差为 4、24」这个签名反查 `VICTORY_CAPTURE_WORLD` 抓的那四档（入场后第 2/6/30/80 帧）：

| 组 | 世界入场帧 W | 抓到 |
|---|---|---|
| A（`PAGE_WRITES=1`） | **1503** | 1505 / 1509 / 1533（+80 档未到） |
| B（默认） | **1775** | 1777 / 1781 / 1805 |

### 17.2 同档对比结果：看不出差别

- A `frame-1509.png`：夜里车内视角，很暗，青色顶光 + 红色氛围光
- B `frame-1781.png`：**同一个场景**，同样很暗

**两帧观感接近，没有可见改善。** 所以在这个帧上，`PAGE_WRITES` 的 bits 1+2 **没有证明修好了什么**。

### 17.3 为什么这帧不适合做判据

世界入场第 6 帧是**夜里的车内镜头**——本身就极暗，人物肤色根本没出现在画面里。拿它验「人物脸部/皮肤黑色」是选错了靶子。

### 17.4 计数器层面确实不同（但只证明机制，不证明效果）

| | A（`=1`） | B（默认） |
|---|---|---|
| 括号 | **`(made due again)`** | **`(left as they were)`** |

机制上 A 会把 slot 重新排队，B 不会——**这只能说明开关生效了，不能说明画面因此变好。**

### 17.5 结论与下一步

**「黑色纹理的根因是 PAGE_WRITES 缺少 bit 2」这个假设，目前未证实也未证伪。** 需要一个真正能把人物肤色放进画面的对照点。

下一轮的判据要换：**不靠世界入场帧，改用「同一段剧情里能看清人物的帧」**——具体做法是跑一趟长局，用 `VICTORY_CAPTURE_FRAMES` 在**人物特写出现的那几帧**点名截图（B 组 `frame-1845` 那种），然后在 A 组里找到同一段剧情的对应帧做比较。

而 B 组 `frame-1845`（人物特写几乎纯黑）已经**干净复现了问题本身** —— 这是目前最可靠的靶子。

---

## 十八、找到作者自己的记录：主角的脸为什么没颜色

### 18.1 `draw.rs:1871-1883` 的原话（重要）

```
// From here on a host texture is made: not without room. The slot stays due.
// Not so a slot already made from this very view: its host texture exists, and uploading it again takes none of
// the card's memory. It was refused all the same, so a texture the title filled after its first upload kept its
// empty host copy from the moment the card reached the line, which is the first world frame in eight launches of
// nine: the same slots were found changed again at every pass and never uploaded (run 179: 33,000 such findings),
// and **the main character's face had its colour only in the launches that entered the world under the line**.
```

⇒ **作者遇到过完全一样的症状，并且指明条件是「the card reached the line」（显存满了）。**
我们这张 8 GB 卡从世界第一帧起就剩 400–700 MB，**永远在那个条件里**。

### 18.2 `room()` 的三道门（`resource.rs:1444-1471`）

```rust
const FLOOR: u64 = 2 << 30;
let filled = KINDS[1] + tiles::given_total();
if let Some(limit) = limit { return filled < limit; }          // VICTORY_TEXTURE_BUDGET_MB
if filled < FLOOR { return true; }
used + crate::shadow::card_room_kept() + targets_room_kept() < budget / 100 * room_percent()
```

- `targets_room_kept()`：**默认预留 3072 MB**（`VICTORY_CARD_ROOM_FOR_TARGETS_MB`）
- `room_percent()`：默认 **90**（`VICTORY_TEXTURE_ROOM_PERCENT`）
- 8 GB 卡上 `used` 本就接近预算，再加 3 GB 预留 ⇒ **`room()` 恒为 false**，新 host copy 永远被拒
- 而 `reupload_when_full()`（默认开）只救「已经建过 host texture」的 slot（`texture_slot_made_from`）——从没建成功过的救不了

### 18.3 本轮实测（放开两个占用大户）

`VICTORY_CARD_ROOM_FOR_TARGETS_MB=512` + `VICTORY_TEXTURE_ROOM_PERCENT=97` + `LEVELS_ON_DEMAND=1`：

- 活到 **228 秒**，世界入场 W=1452，可比帧 1456 / 1462 / 1482
- 纹理累计上传 **38,093 个 / 16,494 MB**（B 组同期 13,962 个）
- `frame-1692.png`（片尾，夜景街道）：**红色跑车尾灯、路灯橙黄光晕+耀斑、蓝色霓虹招牌、湿路面反光、天际线灯火**——颜色与光照明显好于早期跑局

### 18.4 仍未完成的验证

拿到的都是**片尾字幕镜头**，**没有一张人物特写对照**。所以「放开 `room()` 就能修好主角肤色」仍**未证实**。

下一轮的唯一目标：**用 `VICTORY_CAPTURE_FRAMES` 点名抓人物特写那一帧**（B 组它在 `frame-1845`），在「放开 room」与「默认」两组各抓一次，做真正同镜头的对照。

---

## 十九、✅ 已解决：黑色人物纹理（放开 `room()`）

### 19.1 结论

配置：

```
VICTORY_TEXTURE_NO_WAIT=1
VICTORY_LEVELS_ON_DEMAND=1
VICTORY_CARD_ROOM_FOR_TARGETS_MB=512
VICTORY_TEXTURE_ROOM_PERCENT=97
```

效果（`E:\victory-capsD\frame-1708.png`）：**人物特写，肤色完全正确**——两个人的面部肤色、棕发、耳环、胡须、帽子、深色连帽衫的明暗、眼睛高光、背后路灯的镜头耀斑全部正常。

对照（`E:\victory-capsB\frame-1845.png`，默认配置）：同类人物特写**几乎纯黑**，只有发梢边缘光与红帽檐有颜色。

⇒ **「人物脸部/皮肤/建模黑色纹理」在放开 `room()` 之后修好了。**

### 19.2 原理（两处代码互证）

1. `draw.rs:1871-1883` 作者原话：纹理「kept its empty host copy from the moment the card reached the line … **the main character's face had its colour only in the launches that entered the world under the line**」——显存满了，新 host copy 被拒，纹理永远是空的。
2. `resource.rs:1444-1471` `room()`：`used + card_room_kept() + targets_room_kept() < budget/100 * room_percent()`。
   - `targets_room_kept()` 默认 **3072 MB** → 降到 **512 MB**
   - `room_percent()` 默认 **90** → 升到 **97**

两项一放开，8 GB 卡上 `room()` 才有机会为真，纹理才拿得到 host copy。

### 19.3 代价

| | 默认 | 放开 room |
|---|---|---|
| 存活 | 157–228 s | **270 s** |
| 显存空闲 | 400–700 MB | **220–500 MB**（更紧） |
| private 峰值 | 19.9 GB | **21.28 GB**（更高） |
| 帧率 | 2–3 fps | 1.4–2.3 fps |

**更吃内存和显存，帧率略降。** 这是正确性换出来的，符合「先正确性、后帧率」的既定优先级。

### 19.4 方法论教训（第三次栽在同一个坑）

想用 `VICTORY_CAPTURE_WORLD_ALSO` 的「入场后第 N 帧」对齐两趟的场景——**也不行**：两趟帧率不同（2.3 vs 3.0 fps），同样第 70 帧对应的游戏内时间就不一样，D 组的 `W+70` 落在一张黑屏过渡帧上。

⇒ **跨跑局无法用帧号对齐场景。** 可靠的判据只能是：**在同一趟里找到目标类型的画面**（例如人物特写），和另一趟**同类型的**画面做定性比较。

---

## 二十、整装：正确画面版 + 速度开关，长跑 348 秒

### 20.1 固化成启动器

`E:\victory-fork\play_correct.bat`（新建），四行修复 + 两个速度开关：

```bat
set VICTORY_TEXTURE_NO_WAIT=1
set VICTORY_LEVELS_ON_DEMAND=1
set VICTORY_CARD_ROOM_FOR_TARGETS_MB=512
set VICTORY_TEXTURE_ROOM_PERCENT=97
set VICTORY_INDIRECT_WINDOW=1
set VICTORY_WIDE_MERGE=1
```

### 20.2 长跑实测（release 构建，保护期 360 s）

| 指标 | 数值 |
|---|---|
| 存活 | **348 s**（历史最长） |
| 纹理累计上传 | **52,098 个 / 23,246 MB** |
| 队列 waiting | 33,000 → **8,815**（第一次真正排到万以下） |
| private 峰值 | 21.15 GB |
| 显存空闲 | 489–544 MB |

### 20.3 帧率**没有**跟着回来

| draws | 帧时间 | 构成 | fps |
|---|---|---|---|
| 2,960 | 477.4 ms | preparing 121.1、GPU 267.2、copy-back 241.5 | **2.1** |
| 3,316 | 634.2 ms | preparing 130.3、GPU 392.0、copy-back 352.8 | 1.6 |
| 4,160 | 785.9 ms | preparing 122.1、GPU 353.4、copy-back 413.1 | 1.3 |

对比「只开 INDIRECT_WINDOW 不开正确性修复」时的 copy-back 162–235 ms，**这趟反而涨到 241–478 ms**。

可能原因（未验证）：
- 卡上纹理多了 23 GB 的上传/驻留，copy-back 的 piece 数跟着涨
- 显存更紧（489 MB 空闲），驱逐更频繁

⇒ **正确性是拿显存和 copy-back 换来的。** 下一步要把这两笔账分开算：先确认 copy-back 上涨是不是「卡上纹理变多」的必然结果，再决定是否收紧 `room()`（例如 `ROOM_PERCENT` 90→95 而不是 97）。

### 20.4 当前最优组合（截至本轮）

**画面正确优先**（能看清人物肤色）：`play_correct.bat`，世界里 1.3–2.1 fps。
**速度优先**（人物可能黑）：只开 `TEXTURE_NO_WAIT` + `INDIRECT_WINDOW` + `WIDE_MERGE`，2.3–3.0 fps。

两者都远未到 10 fps。

---

## 二十一、✅ `ROOM_PERCENT` 95：正确性保住，速度还快 30%

### 21.1 同镜头对照（这次是干净的）

同一段剧情镜头（两人举手、背后路灯耀斑）在两组里都抓到了：

| 配置 | 画面 | draws | 帧时间 | copy-back | fps |
|---|---|---|---|---|---|
| `ROOM_PERCENT=97`（capsD `frame-1708`） | 肤色正确 | 2960 | 477.4 ms | 241.5 | 2.1 |
| **`ROOM_PERCENT=95`（capsE `frame-1969`）** | **肤色同样正确** | **3808** | **370.4 ms** | 217.4 | **2.7** |
| `ROOM_PERCENT=95` | — | 3101 | 359.9 ms | 187.7 | **2.8** |

⇒ **95 比 97 快约 30%，且人物肤色一模一样地正确。** 这是本项目第一次「正确性不降、速度上升」。

### 21.2 定为默认

`E:\victory-fork\play_correct.bat` 已改为 `VICTORY_TEXTURE_ROOM_PERCENT=95`，并写清理由与出处。

### 21.3 本轮完整的正确画面配置

```
VICTORY_TEXTURE_NO_WAIT=1
VICTORY_LEVELS_ON_DEMAND=1
VICTORY_CARD_ROOM_FOR_TARGETS_MB=512
VICTORY_TEXTURE_ROOM_PERCENT=95
VICTORY_INDIRECT_WINDOW=1
VICTORY_WIDE_MERGE=1
```

配合 `run_guarded.ps1 -GraceSeconds 340 -GraceFloorGB 0.6 -MinFreePhysGB 1.0`。

### 21.4 距离目标还差多少

目标 ≥10 fps（≈100 ms/帧）。当前最好 **2.8 fps @ 3101 draws（359.9 ms）**，其中 GPU 151.9、copy-back 187.7、preparing 130.8。

**copy-back 仍是最大单项**，且它随卡上纹理增多而上涨（97 组 241→478 ms）。下一步该回到 copy 本身：§13.2 已证明 `INPLACE` 只覆盖 <1 MiB 的 buffer，而 `big` 门槛（`card_limits().0`，默认 1 MiB）就是那把锁。

---

## 二十二、copy-back 拆到具体 buffer，以及一个否定结果

### 22.1 钱花在哪（`host copies in the card's memory` 一行）

```
97 copies 941 MB        ← 正好卡在 CARD_BUFFERS_MB=1024 的上限附近
per frame: 108–135 MB sent up in 300–400 ranges
           51,000–58,000 pieces compared on the card
           830–1,900 fetched (53–125 MB), 15–21 more waits for the card → 230–405 ms
```

**每帧上下行约 210 MB 的 PCIe 流量**（130 MB 上去 + 80 MB 下来），卡上 941 MB 的副本每帧都在同步。而 CPU 侧只比较了 25–45 MB（`shader writes looked for on the CPU`）。

⇒ copy-back 的成本 ≈ **50,000+ 个 piece 的卡上比较 + 20 次等卡**，与「卡上副本总量」直接相关。

### 22.2 否定结果：减半卡上副本（`CARD_BUFFERS_MB=512`）反而更慢

| 配置 | draws | 帧时间 | copy-back | fps |
|---|---|---|---|---|
| 默认（1024） | 3101 | 359.9 ms | 187.7 | **2.8** |
| 默认（1024） | 3808 | 370.4 ms | 217.4 | 2.7 |
| **512** | 2659 | 430.0 ms | 141.0 | 2.3 |
| **512** | 2604 | 468.7 ms | 276.5 | 2.1 |
| **512** | 4200 | 551.1 ms | 414.3 | 1.8 |

**减半卡上副本量没有降低成本，反而更慢**——少掉的副本改用 CPU 比较/守卫那条更贵的路（与 §13.7 的 `CARD_BUFFERS=0` 结论一致）。

### 22.3 目前的判断

三条路都已证否：
- 关卡副本（`CARD_BUFFERS=0` / `=512`）→ 更慢
- 小 buffer 走 in-place（`INPLACE=2`）→ 只覆盖 29 MB，且必须关 relay（GPU 5 倍恶化）
- 合并 hash pass（`CARD_REHASH_RUNS`）→ piece 不相邻，合不起来

**剩下唯一没试的方向**：把 `big` 门槛提到「能覆盖到真正的大 buffer + 保持 relay」，也就是改 `shadow.rs:3427` 的逻辑让它对**只被着色器读、不被写**的 buffer 走 in-place——那样就没有写序问题，可以和 relay 共存。这是下一步要评估的代码改动。

---

## 二十三、`CARD_FETCH_INFLIGHT` 在正确配置下重测：仍是「搬运」，不是「净赚」

配置 = 第二十一节最优组 + `VICTORY_CARD_FETCH_INFLIGHT=1`：

| 段 | 不开 inflight | 开 inflight |
|---|---|---|
| copying back | 187–217 ms | **16.7–129 ms**（大幅下降 ✓） |
| on the GPU | 92–152 ms | **281–1172 ms**（大幅上涨 ✗） |
| 帧时间 | 360–370 ms | 540–1584 ms |
| fps | **2.7–2.8** | 0.5–1.7 |

⇒ **copy-back 的时间几乎原样搬到了 GPU 上。** 这是第三次测到这个行为（§13.2、§8.3），结论稳定：**fetch 并没有变便宜，只是从「等」变成「算在卡时间里」。**

### 23.1 五轮内所有开关级杠杆的状态

| 杠杆 | 结论 |
|---|---|
| `TEXTURE_NO_WAIT` | ✅ 有效（textures 848 → 3–17 ms） |
| `PIPELINE_WORKERS`/优先级（代码改） | ✅ 有效（being made → 0） |
| `INDIRECT_WINDOW` | ✅ 有效（GPU −28%） |
| `ROOM_FOR_TARGETS_MB=512` + `ROOM_PERCENT=95` | ✅ 有效（人物肤色修好，且比 97 快 30%） |
| `LEVELS_ON_DEMAND` | ✅ 有效（省 2.2 GB 显存） |
| `WIDE_MERGE` / `WIDE_REFRESH` | ~ 小幅（−25%，draws 不完全可比） |
| `CARD_FETCH_INFLIGHT` | ❌ 搬运，净零或更差 |
| `CARD_BUFFERS=0` / `=512` | ❌ 更慢 |
| `INPLACE=2` | ❌ 只覆盖 29 MB，且必须关 relay |
| `CARD_REHASH_RUNS` | ❌ piece 不相邻，合不起来 |
| `SEC_COMMIT`（代码改） | ❌ 页池被代码硬策略拒绝 |
| `DISPLAY_MODE` | ❌ 只改报给标题的模式，不改内部分辨率 |

**开关层面已榨干。** 剩下的只能是代码改动，且都有正确性风险。

---

## 二十四、第 20 轮：`PIECE` 也关掉 + 延迟迁移设计稿

### 24.1 `PIECE` 不可调，且放大反而更糟

`shadow.rs:1257 const PIECE: usize = 64 << 10;` ——硬编码。

算一下账：每帧 **51,000–58,000 个 piece 在卡上比较，其中只有 830–1,900 个被取回**（53–125 MB）。
放大到 256 KiB ⇒ 比较数降到 1/4，**但被取回那 1,500 个 piece 的字节数翻 4 倍**（→ 200–500 MB）。
copy-back 是按字节收费的，所以**净变差**——与存档里旧树的结论一致（§旧「PIECE 从 64 KiB 放大」）。
⇒ 这条也关掉。

### 24.2 设计稿已写好（未实现）

`E:\victory-fork\notes\design-lazy-inplace.md`，核心三步：

1. **2.1 单独可先做**：把 `big` 也尝试 `place_for`，加 `VICTORY_INPLACE_BIG_MB` 上限（默认 0）。
   **约 5 行、带开关、可回滚**，能最低风险地测出「in-place 到底值不值得」。
2. **2.2 写声明钩子**：在 `write_skip()` 那条 UAV 声明路径上加迁移（`unplace_and_card()`）。
3. **2.3 正确性边界**：迁移必须在提交前完成；若拿不到 list 的提交进度，整条设计作废，
   退到「只对明确只读的 buffer 生效」。

### 24.3 验证判据（写死在设计稿里）

同镜头对照（§19.1 的具体那一帧）+ copy-back 数字 + 同 draws 帧时间 + 300 s 稳定性。
**跨跑局帧号不可比**（§19.4、§16.4 两次踩坑），只能靠「找到同一个镜头」。

### 24.4 这一轮的状态

- 没有跑局（省机器、省时间，本轮是分析轮）
- 帧率仍为 **2.8 fps @ 3101 draws（359.9 ms）**，目标 10 fps，**未达成**
- 诊断① **已完成**（黑色纹理修好，视觉验证过）
- 诊断② **未完成**，且开关层面已无路

---

## 二十五、❌ 大 buffer 走 in-place：代码已试，**确定不通**

### 25.1 做了什么

按设计稿 2.1 步改了约 5 行（`shadow.rs` + `inplace.rs`），加开关 `VICTORY_INPLACE_BIG_MB`：

```rust
let big = cards() && size >= card_limits().0;
let may_place = !big || crate::inplace::big_ok();
if may_place && let Some(placed) = crate::inplace::place_for(key.0, len, false) { ... }
```

跑 `VICTORY_INPLACE=2 VICTORY_INPLACE_MB=2048 VICTORY_INPLACE_BIG_MB=512`。

### 25.2 结果：一个字节都没多

```
title memory in place: 79–87 windows 376–408 MB, 3243–3330 title buffers 29 MB
turned down: 593–1584 view memory or not private memory committed whole, 0 refused by the host, 0 over VICTORY_INPLACE_MB
```

**`title buffers` 仍是 29 MB**，开关完全没起作用；`0 over VICTORY_INPLACE_MB` 说明也不是预算问题。

### 25.3 根因（`inplace.rs:142`）

```rust
// View memory: known from the runtime without asking Windows.
if cover(start as usize, len as usize) != Cover::None {
    STATS[4].fetch_add(1, Ordering::Relaxed);
    return None;
}
```

**大 buffer 全都躺在标题的页池里（view memory），这道门直接拒。**
所以 `INPLACE` 从第一天起就只能覆盖「< 1 MiB 的私有内存小块」——**大 buffer 从来不在可放置的类别里**，不是预算、不是大小门槛的问题。

### 25.4 顺带的坏消息

该配置下（`INPLACE=2` + relay 开）帧率 0.6–1.9 fps、copy-back 138–1401 ms——与 §13.2 一致：
level 2 与 late wait 并用的组合本身就是坏的。

### 25.5 已回滚

改动已撤回（`shadow.rs` 留一段注释记录这次否定，`inplace.rs` 恢复原样），release 构建 21.48 s 通过。

### 25.6 至此，in-place 这条线**全线关闭**

| 子路径 | 结论 |
|---|---|
| 窗口（`< 1 MiB` 私有内存） | ✅ 可用，但只有 ~400 MB 且无 copy-back 可省 |
| 大 buffer（`big`） | ❌ 在页池里，硬拒（本轮证死） |
| 页池 section 改 `SEC_COMMIT` | ❌ 代码硬策略拒绝（§10） |
| 只读 buffer 特判 | ❌ 创建时没有写信号（§22） |

---

## 二十六、着色器编译：**已经不是瓶颈**（你提的那条已排除）

### 26.1 我一开始被日志吓到

最近一趟跑局里有 **2,932 条 `INFO victory_gpu::pipeline: shader translated`**，
看起来像「每次都在现场翻译」。

### 26.2 但计数器说不是

```
shaders from the cache and translated so far  hits=917   misses=0
                                              hits=2111  misses=0
                                              hits=2757  misses=0
host pipelines all made  made=0  loaded=1810  started_early=1819
                          made=0  loaded=2488
                          made=0  loaded=2553
host pipeline library saved bytes=566,558,616  early=2553  made=2  loaded=2561
```

- **`misses=0`** —— 每一条着色器都来自缓存，**一次都没有现场重译**
- **`made=0–17`、`loaded=2561`** —— 管线库（543 MB）命中 2561 条，新建只有个位数

⇒ 那 2,932 条 `shader translated` 是「已有一条翻译」的信息行，**不是真的在翻译**。

### 26.3 缓存现状

| 目录 | 体积 | 文件数 |
|---|---|---|
| `shaders` | 513 MB | 9,369 |
| `pipelines` | 543 MB | `host-pipelines.bin` 543 MB + `early-pipelines.txt` |
| `images` | 117 MB | 5 |

### 26.4 意义

1. **「他们的着色器已经编译完成」这条差异不存在**——我们的也编译完了，`misses=0`。
2. 所以之前测到的 **2.8 fps 是稳态**，不是冷启动假象，**和作者的 277.5 ms @ 10931 draws 是可比的**。
3. 这排除了一个我一直没算清的大变量，剩余差距只能归到 copy / GPU / 内存三处。

---

## 二十七、可复现性验证：三个独立跑局，数字稳

同一配置（`play_correct.bat` 那六项）连跑三次，relese 构建，`-GraceSeconds 280 -GraceFloorGB 0.6`：

| 跑局 | 世界段最快帧 | draws | 存活 | private 峰值 |
|---|---|---|---|---|
| `guard-20261125-235144` | **2.9 fps / 348.7 ms** | 3140 | ~280 s | 20.72 GB |
| `guard-20261125-235635` | **3.2 fps / 313.5 ms** | 2130 | ~260 s | 20.71 GB |
| `guard-20261126-000129` | **2.9 fps / 344.8 ms** | 2975 | ~260 s | 20.40 GB |

**同一 draws 量级（约 3000）两趟：348.7 与 344.8 ms —— 相差 1.1%。**
存活与内存峰值也一致（260–280 s / 20.4–20.7 GB）。

⇒ **这套配置的可信数字：世界段 ≈ 3000 draws 时 2.9 fps（≈345 ms）。**
（2130 draws 那趟 313.5 ms / 3.2 fps，说明 draw 数越低越快，与 §22 的线性关系一致。）

### 27.1 交付状态（截至第 23 轮）

| 项 | 状态 | 证据 |
|---|---|---|
| ① 黑色纹理（人物脸部/皮肤） | ✅ **已修好** | §19.1 同镜头对照，§21.1 再验 |
| ① 着色器编译 | ✅ **已不是瓶颈** | §26 `misses=0`、库命中 2561 |
| ① 稳定性 | ⚠️ 260–280 s 被内存判据收掉；不掉设备、不冻机 | 本轮三次 |
| ② 帧率 | ❌ **2.9 fps，目标 10 fps** | 本轮三趟 |

### 27.2 为什么 ② 没做成（一句话）

copy-back 是「标题内存 ↔ 卡上副本」每帧约 210 MB 的同步，**这是这套 HLE 设计的固有成本**；
四条 in-place 替代路径全部证否（§25.6），开关层面也已榨干（§23.1）。要到 10 fps 需要
在放置/同步逻辑上做实质改造，而每一步都有画面正确性风险。

---

## 二十八、2026-11-26 上午：上游合并 + 第一次线程级剖析

### 28.1 上游 46 个新提交已合并（`9376fd6` → `03f0002`）

关键新东西：

| 提交 | 内容 |
|---|---|
| `2ba6e1f` / `a183ea2` | 常量缓冲视图上限 64 KiB（PR #911/#1206） |
| `025b042` | 整数渲染目标在 host 上不混合 |
| `41f9857` | 视图移到有内存的第一层时保留标题最小层 |
| `0fc6b06` | view heap pass 可跳过 host 无标题槽部分（`VICTORY_HEAP_SYNC_CUT`，默认关） |
| `96ff135` | 光线节点测试可直达「不命中」（`VICTORY_BVH_NO_HIT`） |
| `006c353` | 间接记录按 copy 收集（`VICTORY_GATHER_BY_COPY`） |
| **`profile.rs`（新模块）** | **采样剖析器 `VICTORY_PROFILE=1`** ← 就是用户要的 DEBUG 模式 |
| `cardmeter.rs`（新） | 卡上内存计量 `VICTORY_CARD_METER` |
| `shot.rs` / `renderdoc.rs`（新） | 帧画面统计 / RenderDoc 集成 |
| **`diagnostics/`** | 作者提交了 **6 次跑局完整日志 + 2 次计时跑**（16.8 万行） |

合并时两处冲突（`lib.rs`、`host.rs`）都是模块声明级，**两者都保留**：
上游的 `cardmeter/renderdoc/shot` + 我们的 `caps`；上游的 `GPUUploadHeapSupported` 探测 + 我们的 `caps::probe`。

**特别注意**：上游那句 `GPU upload heaps (the card's memory written by the CPU through a resizable BAR; VICTORY_WINDOW_UPLOAD=1 ...)` —— **这正是「统一内存 → 分离内存」双倍占用的正解方向**，值得优先试。

### 28.2 第一次线程级剖析（世界段，`VICTORY_PROFILE_AFTER=150`）

报告存在 `notes/profile-world-20261126.txt`（74 KB / 705 行）。
采样 89.9 s / 62,277 次 / **186 帧 → 483.2 ms 一帧**（2.07 fps）。

**提交角色（2 线程）：966.5 ms，在处理器上 151.4（16%），等待 784.7（81%）。**

单线程视角（`submit` 主线程）：`483.2 ms / on-cpu 30.3% / waiting 65.1%`。

#### 等在哪（784.7 ms/帧）

| 等待项 | ms/帧 | % | 性质 |
|---|---|---|---|
| `host::late_helper` 条件变量 | 343.01 | 35.5 | **relay 工作线程空闲**（不是阻塞） |
| `Host::execute_late` 条件变量 | 137.29 | 14.2 | 主线程等 relay 落地 |
| `queue::lock`（我们的锁） | 124.89 | 12.9 | **自建锁争用** |
| `host::relay_wait` 条件变量 | 84.58 | 8.8 | 主线程等 relay |
| `title+0x569f0` 事件 | 80.42 | 8.3 | 标题自己的等待 |

#### 真在烧 CPU 的（`on cpu 87%+`）

| 函数 | ms/帧 |
|---|---|
| `Host::submit` | 242.34（with） |
| `Shadow::update` | 63.01 |
| `Batch::flush` | 54.04 |
| **`ZwReadVirtualMemory`** | **44.92（on-cpu 87%）** ← `TEXTURE_NO_WAIT` 的代价 |
| `watch::writes` | 42.50 |
| `copy_mapped` | 40.69 |
| `Shadow::copy_stale` | 27.33 |
| `sync_heaps` | 24.52 |
| d3d12/D3D12Core 若干 | 23.4 |

### 28.3 relay 是有用的（差点误读）

剖析里 `late_helper` 等 343 ms 看起来像「relay 互相等」，但那是**工作线程空闲**。
干净的 A/B（同 draw 量级 ~3300）：

| 配置 | 最快帧 | 均值 |
|---|---|---|
| **relay 开** | **367.6 ms（2.7 fps）** | 427 ms |
| relay 关（`VICTORY_RELAY=0`） | 528.7 ms（1.9 fps） | 702 ms |

⇒ **relay 关掉慢 44%，不能关。** 这条排除。

### 28.4 下一步的方向（按用户指示：降占用、减重复、治膨胀）

1. **`VICTORY_WINDOW_UPLOAD=1`**（上游新增）：把窗口放进 CPU 可映射的显存——
   这是「统一内存」在 PC 上的正解，可能直接消掉一大半 copy/copy-back。
2. **`VICTORY_CARD_METER=1`**：卡上内存计量，看清显存到底被谁占。
3. **`queue::lock` 124.89 ms** 是我们自己一把锁，值得单独查。
4. **`ZwReadVirtualMemory` 44.92 ms** 是 `TEXTURE_NO_WAIT` 的代价，可考虑折中。

### 28.5 ❌ `VICTORY_WINDOW_UPLOAD=1`：卡支持，但更慢（已证否）

本机探测：`GPU upload heaps ... supported=true`（resizable BAR 可用）。

同 draw 段对比（2200–2800 draws）：

| 配置 | 均值 | draws |
|---|---|---|
| 基线（`WINDOW_UPLOAD` 关） | **434 ms** | 2413 |
| **`VICTORY_WINDOW_UPLOAD=1`** | **731 ms（慢 68%）** | 2513 |

**原因推断（未逐项验证）**：resizable BAR 的写入带宽是 PCIe 级，远低于本地 RAM；
着色器读它还要跨 BAR。所以「CPU 直写显存」在本机是**用带宽换掉了一次拷贝**，不划算。

⇒ 这条路对这台机器关闭。**但注意它只作用于「窗口（windows outside buffers）」，本就不覆盖
title buffer 的 copy-back 大头**，所以即使有效收益也有限。

### 28.6 上游新开关的第一轮筛查（判据：2200–2800 draws 段均值）

| 配置 | 2200–2800 draws | 全段均值 | 判断 |
|---|---|---|---|
| **基线**（六项最优 + relay 默认） | **434 ms @ 2413 (n=3)** | **320 ms (n=43)** | 基准 |
| `HEAP_SYNC_CUT=1` + `GATHER_BY_COPY=1` | 469 ms @ 2609 (n=4) | — | **无收益（偏慢）** |
| `BVH_NO_HIT=1` + `VIEWS_REMADE_QUIET=1` + `REFRESH_ONCE=1` | **387 ms @ 2450 (n=5)** | 474 ms (n=60) | **样本不足，待复测** |
| `WINDOW_UPLOAD=1` | 731 ms @ 2513 (n=6) | — | **❌ 慢 68%** |

**⚠️ 方法论警告**：`n=3~5` 太小，且「全段均值」被不同 draw 分布污染。
**不能凭这些数字判定 `BVH_NO_HIT` 有效**——需要同配置多趟、同 draw 段、多种子。

### 28.7 稳定性意外改善

上游合并后跑局能活到 **330–346 秒**（此前 260–280 秒），private 峰值 20.5–21.4 GB。
这可能是上游那批提交（常量视图上限、视图层保留、整数 RT 不混合等）的副作用，**值得单独确认**。

#### 28.7.1 `BVH_NO_HIT` 复测：**没有稳定收益**（两趟，2000–3000 draws 段）

| 配置 | 均值 | draws | n |
|---|---|---|---|
| **基线** | **436 ms** | 2350 | 4 |
| `BVH_NO_HIT` r1 | 441 ms | 2522 | 8 |
| `BVH_NO_HIT` r2 | **599 ms** | 2436 | 7 |

上一轮「387 ms 比 434 快 11%」是 **n=5 的小样本假象**。

#### 28.7.2 判据纪律（写死，防止再犯）

- 单趟 `n<6` 的比较**一律不当结论**，必须两趟以上、同 draw 段复测
- 报数字必须同时给出 **`n` 和 draw 段**，不许只报「快了 X%」
- 跨跑局不能靠帧号对齐场景（§16.4、§19.4 已踩三次），只能找**同一个镜头**
- **开关必须确认真的生效**（`ASYNC_SUBMIT` 那趟因为 `cuts()` 未满足而根本没开，对比是假的）

---

## 二十九、✅ 开发者 DEBUG 模式已内置（每次启动自动出日志）

### 29.1 做了什么（两处代码改动）

**(a) `crates/victory-core/src/logging.rs`** —— 每次启动自动建日志文件：

- diag 构建下，启动时在 `<exe 目录>/logs/dev/` 建 `dev-<unix>-<pid>.log`
- 一条 tracing 同时写**文件 + stderr**
- stderr 第一行打印日志路径，跑局不再是黑盒
- 开关：`VICTORY_DEVLOG=0` 关闭、`VICTORY_DEVLOG_DIR` 改目录

**(b) `crates/victory-gpu/src/framelog.rs`** —— 补内存/显存监控：

- 采样槽从 11 扩到 15：新增 **`private` / `working set` / 卡上 free / 卡上 used**（MiB）
- **每 5 秒一行 `MEMORY:`**：这一批帧的 private / WS / 空闲物理 / 显存 free / 显存 used 的 **首值 → 尾值**
- **`MEMORY JUMP:` 立即报警**：单帧 private 增长 ≥ `VICTORY_DEVLOG_JUMP_MB`（默认 256 MB）时**当场**打一行，
  带帧号、涨了多少、当时的 WS / 空闲物理 / 显存

### 29.2 第一次跑就抓到了内存墙的真身

日志里 `MEMORY JUMP` 命中 **20 次**，最关键一条：

```
frame=1730  private grew by 6498 MB in ONE frame (12261 -> 18759)
            working_set=14869 MB  free_phys=3893 MB  card_free=4426 MB  card_used=6554 MB
```

**单帧 +6.5 GB。** 另一条 `frame=1506` 是 +2198 MB。

**定位 frame 1730 在做什么**：那一帧有**大量 `first bind pipeline`**（vertex/pixel/compute 全阶段），
即**进入世界的第一帧**——标题在这一帧一次性建出世界的全部资源与管线。

⇒ **这 +6.5 GB 是标题的加载行为，不是泄漏。** 现在这条有了精确坐标（帧号 + 当时的四项内存读数），
以后任何内存问题都能用同样的方法定位到帧。

### 29.3 怎么用

正常双击 `play_correct.bat` 即可（用的是 release 构建，不含 devlog）。
**要监控就用 diag 构建**：

```powershell
pwsh -NoProfile -File E:\victory-fork\scripts\run_guarded.ps1 `
  -Seconds 340 -Keys -KeyCount 3 -GraceSeconds 290 -GraceFloorGB 0.6 `
  -Exe E:\victory-fork\target\diag\victory.exe
```

跑完去 `E:\victory-fork\target\diag\logs\dev\` 取最新的 `dev-*.log`。
关键行：`MEMORY:`（每 5 秒）、`MEMORY JUMP:`（跳变）、`frame times:`（帧时间分布）、`the frame of ...`（长帧构成）。

---

## 三十、✅ 用新监控定位到「双倍占用」的具体载体

### 30.1 世界入场那次 +6.5 GB 的确切位置

`MEMORY JUMP` 抓到 `frame=1697 grew by 6286 MB (12086 -> 18372)`。
该帧有大量 `first bind pipeline`（vertex/pixel/compute 全阶段）⇒ **进入世界的第一帧**。

跳变之后立刻触发的地址空间走访（`walk_now()`），分类如下：

| 类别 | committed | 在物理内存 |
|---|---|---|
| 标题的堆（private，控制台地址） | — | — |
| 页的视图（mapped，控制台地址） | 7793 MB | 4055 MB |
| **页池（mapped，≥1 GB）** | **6236 MB** | **0 MB** |
| 进程堆段（private，15.8 MB each） | 2283 MB | 2264 MB |
| 4 MiB 窗口 | 1923 MB | 1880 MB |
| **写合并（与卡共享的缓冲）** | **6915 MB** | **869 MB** |
| 其他 private ≥1 MB | 2555 MB | 2504 MB |
| 文件与映射 | 567 MB | 3 MB |
| 程序与库 | 546 MB | 242 MB |

### 30.2 跑深之后谁在涨（同一份日志，后来的走访）

| 类别 | 入场后 | 跑深后 | 变化 |
|---|---|---|---|
| **写合并（与卡共享）** committed | 6915 MB | **8627 → 9073 MB** | **+2.2 GB** |
| **同上，在物理内存** | 869 MB | **2617 → 3914 MB** | **+3.0 GB** ← 最大 |
| 进程堆段 | 2283 MB | 3019 MB | +736 MB |
| 文件与映射 | 567 MB | 1591 MB | +1024 MB |
| 页的视图 | 7793 MB | 6119 MB | −1674 MB（反而降） |
| 页池 | 6236 MB | 6236 MB | 0（**始终 0 MB 在物理内存**） |

⇒ **「双倍占用」的实体是 `write-combined`：从 869 MB 涨到 3.9 GB 常驻、9 GB 已提交。**
这就是「Xbox 上标题内存**就是**显卡内存」与「PC 上必须再开一套写合并缓冲喂卡」之间的税。

### 30.3 这一轮确立的方法

**内存问题现在可以按下面这条路定位到帧、再定位到类别：**

1. `MEMORY JUMP` 给出**帧号**和**涨了多少**
2. 该帧的日志里找 `first bind pipeline` / 资源创建，判断是哪个阶段
3. 同一时刻的 `memory map` 给出**哪一类在涨**（`walk_now()` 会在跳变时自动触发一次）
4. 用 `MEMORY:` 每 5 秒那一行看**长期趋势**（private / WS / 空闲物理 / 显存 free / used）

---

## 三十一、继续追写合并 9 GB：两条线的区分

### 31.1 先确认：纹理 staging **不是**元凶

`texture.rs:96-134` 的 `VICTORY_STAGING_POOL` **默认就是开的**（模式 1），
按 2 的幂大小留在备用池里复用，上限 `VICTORY_STAGING_POOL_MB`（默认 **256 MB**）。
⇒ 纹理 staging 已被池化，256 MB 封顶，**撑不起 9 GB**。

### 31.2 `shared_buffer` 也不在 write-combined 里

`host.rs:9261` 的 `shared_buffer`（标题 buffer 的 host 副本）用的是：

```rust
D3D12_HEAP_PROPERTIES {
    Type: D3D12_HEAP_TYPE_CUSTOM,
    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
    MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
```

**自定义堆 + 写回 + 系统内存**，不是 `D3D12_HEAP_TYPE_UPLOAD`（那才是 write-combined）。
⇒ 它计入「进程堆段 / 其他 private」，**不是** write-combined 那一类。

**⇒ 那 9 GB write-combined 只能来自 `Host::upload_buffer`（`D3D12_HEAP_TYPE_UPLOAD`）的调用者**：
list 的 `upload`/`scratch` chunks、`inplace.rs:547`、`tiles.rs:1035`。**这条还没查到根，是下一轮的头号目标。**

### 31.3 进程堆 3 GB 里我们只占 1.2 GB

`copystat.rs:276` 的 `Counting` 分配器统计（diag 构建）给出的 `our own allocations`：

| 尺寸档 | 字节 | 块数 | 平均 |
|---|---|---|---|
| under 4 KiB | 193 MB | **1,321,344** | 0.15 KB |
| to 64 KiB | 206 MB | 15,700 | 13 KB |
| to 1 MiB | 182 MB | 1,224 | 149 KB |
| **larger** | **600 MB** | **27** | **22 MB** |
| 合计 | **1,182 MB** | 1,338,295 | — |

两条结论：

1. **块数炸到 132 万，但只占 193 MB** ——体积上不是大头，但分配器开销和 cache 局部性会很差。
   **不能把它当主因**（我差点这么判）。
2. **真正占地方的是 27 个大块 / 600 MB。**

而 `process heap segments` 常驻约 3.0 GB，我们只占 1.2 GB，
**剩下 ~1.8 GB 是图形运行时和驱动的**——作者在 `copystat.rs` 注释里也写了这句
（"3.5 GB in run 60's gameplay, growing by some 2 MB a frame, **and nothing said whose**"）。

⇒ 现在「whose」至少答了一半：**我们的部分能精确到档位和块数，剩下的在驱动的堆里，我们管不到。**

---

## 三十二、✅ 找到 4.3 GB：**纹理的 CPU 侧 host 副本**

### 32.1 决定性的一行日志

```
the card's own in use at most 8461 MB, its budget at least 6321 MB,
the PC's shared in use at most 4312 MB
...
shared buffers 8 MB, card buffers 0 MB, 256 host copies of textures;
host textures alive 5248 MB (then 5240 MB), 24 MB of fill...
```

**`the PC's shared in use at most 4312 MB`** —— 与内存地图里 write-combined
「869 MB → 3914 MB 常驻」完全对上。**这就是那 3.9 GB。**

而 `shared buffers 8 MB` 说明**不是** `shared_buffer`（我上一轮排除得对）。

### 32.2 是谁：`host textures alive 5248 MB`

**纹理的 host 副本常驻 5.2 GB**，256 份。

**这就是「Xbox 统一内存 → PC 分离内存」双倍占用的最直白证据：**

- Xbox 上：标题的纹理内存**就是**显卡内存，一份
- PC 上：**卡上一份（纹理资源）+ RAM 一份（host 副本，5.2 GB）**

⇒ 上一轮我追的「9 GB write-combined committed / 3.9 GB 常驻」，**实体是纹理 host 副本**，
不是 list scratch、不是 staging 池、不是 shared buffer。三条都已逐一排除。

### 32.3 排除记录（这一轮和上一轮）

| 嫌疑 | 排除依据 |
|---|---|
| 纹理 staging 池 | `VICTORY_STAGING_POOL` 默认开，上限 `VICTORY_STAGING_POOL_MB` 256 MB |
| `shared_buffer`（标题 buffer host 副本） | 用 `CUSTOM + WRITE_BACK + L0` 堆，非 UPLOAD；且 `shared buffers 8 MB` |
| list scratch chunk | `take_chunk` 有 `scratch_pool()` 复用；「scratch 115 chunks 48 MB」量级不符 |
| 进程堆里我们自己的分配 | 1182 MB（27 个大块占 600 MB），且属进程堆非 write-combined |

### 32.4 下一步

**纹理 host 副本 5.2 GB 是最大可攻击目标。** 已知：
- `VICTORY_HEAP_TEXTURES=0` 能关掉这条路径（但会让纹理不出来，§13 旧结论）
- `VICTORY_LEVELS_ON_DEMAND=1` 已开（省卡上内存，不省 host 副本）
- **host 副本在什么时候可以被释放**——`let_go_idle` / `sweep` 已有机制（日志里有
  `sweep: 1 host copies of windows ... let go`），说明有释放路径但**阈值太保守**

下一轮：查 `HostTexture` 的释放条件（`resource::let_go_idle`、`texture::unstage`），
看 5.2 GB 里有多少是「标题已经不再用、但我们还留着」的。

---

## 三十三、✅ 5.2 GB 的构成查清了：3.2 GB 是**架构上必需**的渲染目标副本

### 33.1 释放条件（`resource.rs:1783-1839`）

`let_go_idle()`（即 `VICTORY_TEXTURE_SWEEP`，默认开）要**四道门同时满足**才放：

```rust
if !fills(&r.desc) || crate::texture::host_wrote(at) { continue; }   // ① 标题填充 + host 未写过
crate::host::long_ago(r.host.used.load(), idle_ms, IDLE_FRAMES)      // ② 空闲超时
    && Arc::strong_count(host) == 1                                  // ③ 无其他引用
    && crate::host::references(&host.texture) == 1                    // ④ 无 list/slot 持有
```

日志里 `sweep: 1 host copies ... let go (4096 KiB)` —— 一次只放走 1 份 / 4 MB。

### 33.2 为什么放不掉：`targets_census` 的分项

```
host copies the sweep never lets go: 882 — the host renders to or writes — 3224 MB
   (0 of them have title memory not mapped now, 0 unused 30 s with no list/slot)
   and 8 copies of textures the title fills that the host copied into — 57 MB
```

**882 份 / 3224 MB，全部卡在 ①：`texture::host_wrote(at)` 为真——host 自己渲染或拷贝过的纹理。**

`texture.rs:645-648` 的注释说明了原因：

> Whether the host GPU wrote `resource` by a copy or resolve: **its host copy cannot be
> made again from title memory.**

⇒ **这些副本不是冗余，是「重建不了的」**：内容已被 host 改写，删了恢复不出来。

作者在 `resource.rs:1851-1856` 也记录了同一现象：
> Render-target copies grew from 2,319 MB at the world's first frame to **3,075 MB** 150 s later in run 197 **and never shrank**

### 33.3 结论：这 3.2 GB 在当前架构下省不掉

| 构成 | 体积 | 能否回收 |
|---|---|---|
| **渲染目标 / 深度 / UAV 纹理的 host 副本** | **3.2 GB** | ❌ 架构上必需（host 改写过的内容无法从标题内存重建） |
| 标题填充纹理的 host 副本 | ~2 GB（5248−3224） | ✅ 已在做（`let_go_idle`），受空闲/引用条件限制 |
| 已放掉的累计 | 26,517 份（作者 run 197） | — |

**这正是「统一内存 → 分离内存」双倍占用的核心形态**：
Xbox 上渲染目标在统一内存里**只有一份**；PC 上必须
**卡上一份给 GPU 渲 + 内存一份给标题将来读**。

**唯一能省掉它的方法**是让标题直接读卡上的 RT——即 in-place，
而那条路已被页池（`SEC_RESERVE` / `cover() != Cover::None`）硬挡死（§25.6）。

### 33.4 方向调整

**不要再想省这 3.2 GB**（省不掉），改成：

1. **少造 RT**——`VICTORY_ASYNC_PRESENT` / `VICTORY_BACK_OWN_VIEW` / `VICTORY_BACK_OWN_CHECK`
   /`VICTORY_CARD_ROOM_FOR_TARGETS_MB` 这条线上游新增了一批开关，值得逐个试
2. **让 RT 副本更早可用**——`VICTORY_REFRESH_ONCE`、`VICTORY_LIGHT_REFRESH`
3. **接受它，改攻其它**——copy-back（167–252 ms）、queue::lock（124.89 ms）

---

## 三十四、✅ 量化「重复计算」：每帧检查 8 GB，98% 什么都没变

### 34.1 `VICTORY_REFRESH_ONCE` 的动机（作者原话）

> a list of dispatches records "refresh this range, shaders write it" for **every dispatch**,
> and each of those refreshes was done **on its own** … **some 1,800 to 2,700 a frame and
> 23 to 29 ms, nearly all finding nothing new**

作者还给了 `=alt` 模式：20 秒开、20 秒关**交替**，同一场景自比——
**正好解决我踩过的「跨跑局场景漂移」问题**。

### 34.2 实测：`watches` 那一行把「白做」量出来了

```
3701 watches 36.45 ms, 8365.5 MB checked, 8213.4 MB unchanged   ← 98.2% 白做
3840 watches 39.04 ms, 7894.1 MB checked, 7737.5 MB unchanged   ← 98.0%
1954 watches 33.66 ms, 6736.9 MB checked, 6638.3 MB unchanged   ← 98.5%（REFRESH_ONCE=ON 时段，次数减半）
4550 watches 51.84 ms, 8528.7 MB checked, 8332.4 MB unchanged   ← 97.7%
```

**每帧检查 6,700–8,500 MB 的标题内存，其中 97.7–98.5% 什么都没变。**

⇒ **这就是「重复计算」的量化答案**：不是算力不够，是**每帧都在重新确认同一批内存没变**。

### 34.3 `alt` 模式生效了

日志确认切换点：
```
04:46:17  refreshes once a submission from now (VICTORY_REFRESH_ONCE=alt): off, as usual
04:46:37  refreshes once a submission from now (VICTORY_REFRESH_ONCE=alt): ON
         texture staging buffers ... (VICTORY_STAGING_POOL=alt): ON
```

`REFRESH_ONCE=ON` 时段 watches **从 3700–4550 降到 1954（减半）**，且 ms 从 36–52 降到 33.66。
**但 checked 字节也降了**（6737 vs 8365），所以**还不能直接算净收益**——
需要同 draw 段、同 alt 相位对比，这趟样本不够。

### 34.4 这一趟的副作用：活得更短

`STAGING_POOL=alt` 的「off」时段（每次新建/释放 staging）**可能加剧内存波动**：
这趟 154 s 就被 `available<=0.6GB` 收掉（前几趟 330–346 s）。

⇒ 下轮 `STAGING_POOL` 固定为默认（开），只让 `REFRESH_ONCE=alt` 单独跑，避免两个 alt 互相干扰。

### 34.5 隔离复测：`REFRESH_ONCE` 三指标全部无收益（甚至反向）

单跑 `VICTORY_REFRESH_ONCE=alt`（`STAGING_POOL` 保持默认），同一趟内按 alt 相位切分：

| 指标 | ON 相位 | OFF 相位 | 判断 |
|---|---|---|---|
| `watches` 次数 | **1,985**（n=30） | **1,919**（n=34） | 几乎相同 |
| `watches` 耗时 | **20.5 ms** | **21.5 ms** | 差 1 ms，噪声内 |
| 帧时间（2000–3000 draws） | **569 ms**（n=6） | **447 ms**（n=4） | **反向，慢 27%** |

**三项没有一项显示收益，帧时间方向还是反的。**
（n=6/n=4 仍低于「n≥6 才算结论」的纪律，所以只能说「不支持」，不能说「一定有害」。）

**修正 §34.2 的解读**：上一轮看到的 OFF 相位 `3700–4550 watches` 是**加载期瞬态**，
不是稳态。稳态下两相位都是 ~1,950 次。

⇒ **`REFRESH_ONCE` 不采纳。**

### 34.6 判据纪律再次生效

这一轮我差点直接报「ON 470 ms vs OFF 953 ms，快一倍」——
**那是 draw 数 2329 vs 2909 造成的假象**。按同 draw 段过滤后方向就反了。

**没有同 draw 段过滤的帧时间对比，一律作废。**

---

## 三十五、✅ 第一刀：`queue::lock` 争用（`release_held_now` 每轮重取锁）

### 35.1 改动

`queue.rs` `release_held_now`：原来**每轮循环都 `lock(&WAITING).clone()` 一次**，
循环轮数 × 队列数 = 锁获取次数。

改成**循环外快照一次**：

```rust
let queues = lock(&WAITING).clone();
loop {
    let mut moved = false;
    for &q in &queues {
```

**为什么安全**：一次 `release_held_now` 期间新加入的队列，会由**那次提交自己在结束时触发的
`release_held`** 收拾（提交线程 push 完立刻调它），所以不会漏。语义未变。

### 35.2 剖析结果（`VICTORY_PROFILE_AFTER=60`，118.3 s / 1611 帧）

| 等待项 | 改前（§28.2，483 ms/帧） | 改后（118.5 ms/帧等待） |
|---|---|---|
| `host::late_helper` 条件变量 | 343.01 (35.5%) | 56.34 (**38.4%**) |
| `title+0x569f0` 事件 | 80.42 (8.3%) | 22.25 (15.1%) |
| **`queue::lock`（我们的）** | **124.89 (12.9%)** | **13.86 (9.4%)** ← **↓3.5 点** |
| `frame::wait` 的 sleep | — | 13.35 (9.1%) |
| `Host::execute_late` | 137.29 (14.2%) | 5.58 (3.8%) ← ↓10.4 点 |
| `relay_wait` | 84.58 (8.8%) | 4.15 (2.8%) |

**绝对值降 9 倍，占比降 3.5 个点。改动安全（多趟不崩）。**

⚠️ **诚实限制**：两次剖析覆盖的阶段不同（`AFTER=150` 世界段 vs `AFTER=60` 含加载），
**绝对值不可直接比**；占比下降是有效信号，但**严格结论需同条件 A/B（撤改动再跑一次同参数）**。

### 35.2b 同条件 A/B 结果（`PROFILE_AFTER=60`，两趟都同参数）

| | 改前 baseline | 改后 |
|---|---|---|
| 采样时长 | 258.4 s | 118.3 s |
| 平均帧 | **138.6 ms** | **73.4 ms** |
| `queue::lock` 等待 | **31.75 ms（11.5%）** | **13.86 ms（9.4%）** |

**更正 §35.2 那句「绝对值降 9 倍」：那是假的。**
两趟的场景负载差一倍（138.6 vs 73.4 ms/帧），绝对值天然差一倍以上。

**按占帧时间比例看**（自归一化，可比）：**11.5% → 9.4%，这一项等待减少约 18%**。

⇒ **真实收益：`queue::lock` 这一项等待少约五分之一。小，但确实，且改动安全。**

**判据教训（第三次同类）**：**不同负载下比较绝对毫秒数 = 自欺。**
要么同 draw 段，要么自归一化的比例（占帧时间 %）。

### 35.3 顺带确认的两件事

1. **显存先满**：其中一趟死在 `vramFree<=128MB for 5s`（107 s），**不是内存**——
   印证作者那句 "the card reached the line"，也正是黑纹理的触发条件。
2. **卡远没被算力压满**：空闲时 `nvidia-smi utilization.gpu = 9%`。
   ⇒ 用户「风扇都不转」的观察成立，**「GPU 时间」里大部分是等待，不是执行**。

---

## 三十六、着色器预热（`translate --warm`）：能跑，但**缓存永远不命中**

### 36.1 先纠正我第 22 轮的判断

第 22 轮我看到 `hits=917 misses=0` 就断言「着色器已全暖、不是瓶颈」。
**这个判断在「运行期」是对的，但它掩盖了一件事**：缓存条目是我早期跑局一条条翻译出来的。

**实测 `translate --warm`：**

```
2998 hashes asked, 2960 found: 2958 translated now, 0 in the cache already,
2 do not translate; 140.6 s on 4 threads
```

**`0 in the cache already` —— 一个都没命中，2,958 个全部重译，140.6 秒。**

### 36.2 根因：缓存键里有一个「只有设备才知道」的量

`emit/mod.rs:199 translation_fingerprint()` 的组成：

```rust
out.extend_from_slice(env!("VICTORY_SHADER_SOURCE_HASH").as_bytes());  // 构建期，同一个二进制 → 相同
out.push(u8::from(cfg!(feature = "diagnostics")));                     // diag → 相同
out.push(u8::from(cfg!(debug_assertions)));                            // diag → 相同
// 逐个读 shader 相关的 VICTORY_* 开关值
out.extend_from_slice(&lower::host_max_wave().to_le_bytes());          // ← 元凶
out.extend_from_slice(&shader::view_heap_limit().to_le_bytes());       // ← 元凶
out.extend_from_slice(&loop_limit().to_le_bytes());
out.push(group_sync());
out.extend_from_slice(&shader_opt().to_le_bytes());
```

而 `host_max_wave()`（`lower.rs:1039`）读的是**进程内原子量**：

```rust
HOST_MAX_WAVE.load(Relaxed)     // 只有 D3D12 设备创建时才被设置
```

⇒ **`translate --warm` 没有设备 ⇒ `HOST_MAX_WAVE` 永远是默认值 ⇒ 键永远对不上跑局时的 32。**

**`VICTORY_HOST_WAVE=32` 这个环境变量不进这个函数**（我试过，仍是 0 命中）。

### 36.3 结论：用户提的「预热」想法，卡的正是这里

**不是「没做预热」，而是「预热出来的东西用不上」。**

要让它成立，需要改造其中之一：
1. **让 `host_max_wave()` / `view_heap_limit()` 能由环境变量直接喂**（`--warm` 时用跑局日志里的值）
   —— 改动最小，但会削弱「改设备参数就自动失效」这个安全性质
2. **让 `--warm` 起一个最小 D3D12 设备**，问出真实值再翻译
   —— 更正确，改动中等
3. **把这两个量从缓存键里拿掉**，改为「键只含翻译器源 + 开关」
   —— 最激进；风险是换卡后用了错 wave 的翻译结果

**第 2 条最稳。** 这也回答了「为什么他们的 README 要写 'Set `VICTORY_HOST_WAVE` and `VICTORY_VIEW_LIMIT` to what the run's log says of the host'」——
**说明上游也发现过这个问题，但那个环境变量在那条路径上并不生效。**

### 36.4 附带确认：这棵树的子命令

`victory.exe --help` 里**没有 `warm`**，只有：
`inspect` / `census` / `lib-exports` / `shader-info` / `translate` / `run` / `config`

`warm --used` 是那 279 个提交里新增的。**我们这棵树上，预热只能走 `translate --warm <hash 文件>`。**

### 36.5 怎么提取 hash 文件（以后要用）

```powershell
Select-String -Path <跑局日志> -Pattern 'hash=([0-9a-f]{16})' -AllMatches |
  ForEach-Object { $_.Matches } | ForEach-Object { $_.Groups[1].Value } |
  Sort-Object -Unique | Set-Content hashes.txt -Encoding ASCII
```

一次跑局约 **2,998 个**唯一哈希。

### 36.6 ✅ 已修好：预热现在真的命中缓存

**改动**（`apps/victory/src/translate.rs`，12 行）：

```rust
// The two host facts the shader cache's key carries are the device's to give,
// and a warm-up makes no device: they stay at their defaults and every
// translation lands under a key no run ever asks for.
if let Some(lanes) = env("VICTORY_HOST_WAVE") { victory_shader::emit::set_host_max_wave(lanes); }
if let Some(null_slot) = env("VICTORY_VIEW_LIMIT") { victory_shader::emit::set_view_heap_limit(null_slot); }
```

**两个 setter 作者早就写好了、都是 `pub`，只是 `--warm` 从来没调用过。** 补上即可，不动任何翻译逻辑。

**实测（同一个 2,998 哈希文件）：**

| | 修前 | 修后 |
|---|---|---|
| 命中缓存 | **0** | **2,958** |
| 现场翻译 | 2,958 | **0** |
| 耗时 | **140.6 s** | **56.8 s** |

（56.8 秒里前 2,000 个只用 1 秒——大头是**扫描容器匹配哈希**，不是翻译。）

**用法（现在可用）：**

```powershell
$env:VICTORY_HOST_WAVE = '32'          # 跑局日志里的 widest wave
$env:VICTORY_VIEW_LIMIT = '1000000'    # 跑局日志里的 "views=1000000"
victory.exe translate --warm hashes.txt
```

**这两个值从跑局日志里取**：
- `host view heaps hold 1000000 views` → `VICTORY_VIEW_LIMIT=1000000`
- widest wave（本机 32）

**注意**：仍要 `--pipelines` 才会连 host D3D12 管线一起建；我们这棵树没有 `warm --used`。

### 36.7 预热后的实跑（2026-11-26 17:25）

| 项 | 结果 |
|---|---|
| `shaders from the cache` | **`hits=854 misses=0`** → **`hits=2838 misses=0`** |
| 时间到世界（首个 ≥2000 draws） | **约 69 秒**（此前 100–150 秒） |
| 世界段 2000–3000 draws | 1,006 ms @ 2,226（**n=3，不作结论**） |
| private 峰值 | 21.85 GB @ 351 s |

**两件事要分开说：**

1. **预热确实生效**：`misses=0`，2838 个全部命中缓存。
   （但**修正**：前几轮跑局也是 `misses=0`——所以「预热让它命中」这件事
   **对实跑没有增量**，它修的是「`--warm` 工具本身白做 140 秒」。
   我之前那句「每次跑局都在现场翻译 2,958 个」**过头了**，收回。）
2. **时间到世界从 100–150 秒降到约 69 秒** —— 但这个**只有一次观测**，
   且世界段帧时间样本只有 n=3（1,006 ms，明显差于 345 ms 基线，
   **但不能当结论，可能是场景不同**）。

### 36.8 诚实的结论

**预热工具修好了（0 → 2,958 命中），但它对「世界段帧率」没有任何影响**——
那是启动期的事。

**「到世界更快」这条待验证**：需要同条件多跑几趟，而不是一次观测。

### 36.9 ✅ 三次同条件复测（预热后）

同一套开关（`play_correct` 那六项 + `HOST_WAVE=32` `VIEW_LIMIT=1000000`）：

| 跑局 | 到世界 | 2000–3000 draws | n | private 峰值 |
|---|---|---|---|---|
| 17:25 | **69 s** | 1,006 ms @ 2,226 | 3 | 21.85 GB |
| 17:33 | **82 s** | 546 ms @ 2,676 | 7 | 20.96 GB |
| 17:38 | **69 s** | **425 ms @ 2,644** | 8 | 21.29 GB |

**结论：**

1. **「到世界」确实快了：69 / 82 / 69 秒**，此前 100–150 秒。**三次一致，可信。**
   （机制：预热把 2,958 个着色器连同正确的键放进缓存，加载期不再翻译。）
2. **世界段 425–546 ms（n=7/8）**，比 345 ms 基线**差**。
   但**这两组不是同一套开关**：345 ms 基线跑的是
   `CARD_ROOM_FOR_TARGETS_MB=512` + `TEXTURE_ROOM_PERCENT=95`
   **没有** `LEVELS_ON_DEMAND`；这三趟都带了 `LEVELS_ON_DEMAND=1`。
   ⇒ **不能直接比，需要同开关复测。**
3. **17:25 那趟的 1,006 ms（n=3）是异常值**，已被后两趟覆盖。**n=3 不能当结论**——
   又一次验证了 §28.7.2 的纪律。

### 36.10 ★★ `LEVELS_ON_DEMAND` 让世界段慢 25–30%（干净 A/B）

同一套开关，只切 `VICTORY_LEVELS_ON_DEMAND`：

| 配置 | 2000–3000 draws | n | max draws | 到世界 |
|---|---|---|---|---|
| **带 `LEVELS_ON_DEMAND=1`** | **546 / 425 ms** | 7 / 8 | 6503 / 7775 | 82 / 69 s |
| **不带** | **346 / 328 ms** | **9 / 10** | 6114 / **7722** | 74 / 31 s |

**⇒ `LEVELS_ON_DEMAND` 让世界段慢 25–30%。**

**已排除场景差异**：两组 `max draws` 相当（6114–7775），不是「场景不同」。

**这是真实的取舍：**

| | 显存 | 世界段帧时间 |
|---|---|---|
| `LEVELS_ON_DEMAND=1` | 省 **2.2 GB** | **425–546 ms** |
| 关掉 | 吃紧 | **328–346 ms** ✅ |

**而且关掉后跑到 7,722 draws 也没崩。**
⇒ **我此前把它当成「✅ 有效杠杆」（§23.1 总表）是错的**——
它省显存，**但用帧率付账**。**在 8 GB 卡上，这笔账不划算**（我们不死于显存不足，死于内存/commit）。

### 36.11 修正后的最优配置

```
VICTORY_TEXTURE_NO_WAIT=1
VICTORY_CARD_ROOM_FOR_TARGETS_MB=512
VICTORY_TEXTURE_ROOM_PERCENT=95
VICTORY_INDIRECT_WINDOW=1
VICTORY_WIDE_MERGE=1
VICTORY_HOST_WAVE=32          # 预热用
VICTORY_VIEW_LIMIT=1000000    # 预热用
# 不要 LEVELS_ON_DEMAND
```

**预期：世界段 328–346 ms（约 2.9–3.0 fps），到世界 31–74 秒。**

### 36.12 ★★ 基线的正确定义：帧时间 ≈ 0.1 ms/draw，不是固定数字

同一配置（KeyCount=12，按键分散到全程）三趟：

| 跑局 | 到世界 | **max draws** | 2000–3000 | ≥5000 | 死法 |
|---|---|---|---|---|---|
| 18:01 | ~145 s | **11,783**（历史最高） | 541 ms (n=6) | 676 ms (n=6) | freeCommit |
| 18:08 | ~143 s | **2,817** | 290 ms (n=1) | — | **vramFree<=128MB** |
| 18:11 | ~150 s | **6,632** | 451 ms (n=7) | 534 ms (n=9) | freeCommit |

**同样配置，`max draws` 差 4 倍（2,817 → 11,783）。**

⇒ **「世界段帧时间」是 `draws` 的函数，约 0.1 ms/draw：**

| draws | 帧时间 | fps |
|---|---|---|
| 2,500 | ~290–450 ms | 2.2–3.4 |
| 5,000 | ~530 ms | 1.9 |
| 7,000 | ~680 ms | 1.5 |
| 11,783 | ~1,100 ms（推算） | ~0.9 |

**以前那句「345 ms 基线」只在某个特定深度成立，作为基线是不完整的。正确的说法是
「约 0.1 ms/draw，3000 draws 时约 300–450 ms」。**

### 36.13 按键策略的副作用（重要）

`-KeyCount 12` 按键分散到全程，**能把游戏推进到 11,783 draws（历史最高）**，
但也让跑局**更容易死在深处**（draws 越多，内存/显存越紧）。

**两种死法都出现了**：
- `freeCommit<=8GB`（内存记账满）
- `vramFree<=128MB for 5 s`（**显存真满**）

**⇒ 玩得越深，越需要更大内存。8 GB 卡 + 31.6 GB 内存的天花板大约在 6,000–12,000 draws。**

### 36.14 显存死亡那趟的精确原因（2026-11-26 18:08）

```
the card's own in use at most 7752 MB, its budget at least 6279 MB   ← 超预算 1.5 GB
the PC's shared in use at most 4248 MB
host textures alive 5006 MB
```

**同一批纹理，卡上 5 GB、PC 上 5 GB，两边同时满。**

⇒ **这就是「Xbox 统一内存」的代价的精确形态**，与 §32 的结论一致：
3.2 GB 渲染目标副本 + 其余纹理副本，**架构上必需，没有开关能减**
（`HEAP_TEXTURES=0` 会让纹理根本不出来）。

**`VICTORY_TEXTURE_BACK` 不是元凶**：它按纹理**种类**回读，默认只覆盖 4 种水的格式，
注释写「about a megabyte per such list」——量级完全不够解释 5 GB。

**⇒ 显存这条路也到头了。** 与 §25.6（in-place 四条子路径）、§23.1（开关榨干）合并，
**「降占用」这个方向已经全部探尽。**

---

## 三十九、★ CGBJ 构建 + `max` 内存挡：目前最好的成绩（2026-11-26 20:18）

### 39.1 配置

`mem-optimize.ps1` 的 **`max` 挡内存上限** + **`perf` 挡性能开关**（两者原本互斥，手动组合）：

```
# max 挡（比 leanperf 更省）
TEXTURE_BUDGET_MB=512  INPLACE_MB=768  KEEP_SNAPSHOTS_MB=32
SNAPSHOT_POOL=64       DSTORAGE_STAGING_MB=64  CARD_WINDOWS_MB=512
JOIN_PARTS=2           THIN_THREADS=2  TEXTURE_STAGE_MB=128
# perf 挡
MAP_THREADS=auto  MEMORY_CARD_MB=2048  LAND_SKIP=1  LAND_ECHO=0
UNDER_WIDE=0      REFRESH_AHEAD=0
# 其余同 leanperf（DISPLAY_MODE=800x600, THIN=1, CARD_AWAKE=1, …）
```

跑在 `E:\CGBJ-cool_fox\victory-3d-rtx-pareto-residency.exe` 上。

### 39.2 成绩：**285 ms @ 4,662 draws（3.5 fps）**

| draws | 帧时间 | fps | 构成 |
|---|---|---|---|
| 584 | **126.8 ms** | **7.9** | preparing 109.1（copies 13.5 / 31.2 MB, textures 2.9）, GPU 2.8, copy-back 36.8 |
| 2,160 | 365.1 ms | 2.7 | preparing 161.3, GPU 18.7, copy-back 95.3 |
| 3,301 | 390.9 ms | 2.6 | preparing 159.9, GPU 0.0, copy-back 94.7 |
| **4,662** | **285.4 ms** | **3.5** | preparing 161.6, GPU 17.5, copy-back 66.8 |

**对照我们自己的树：451 ms @ 2,630 draws。⇒ 同量级下快约 25–35%。**

### 39.3 一个反直觉的观察

**4,662 draws 只要 285 ms，而 3,301 draws 要 391 ms** —— draws 多反而更快。
⇒ **帧时间不由 draws 数决定**，`126 ms @ 584` 那种是**加载期尾声**（资源未铺满），
**真正稳态是 285–391 ms。**

**⇒ 修正 §36.12 那句「≈0.1 ms/draw」：只在窄区间近似成立，跨场景不成立。**

### 39.4 但只活了 118 秒

`available<=0.6GB (grace)`，private 峰值 **19.95 GB @ 118 s**。
**比 leanperf 那趟（108 秒）只多 10 秒。**

⇒ **内存压到 `max` 挡也只多活 10 秒。** 说明瓶颈不是这些可调预算，
而是**标题自身的堆（40–46 GB 口径）**——`mem-optimize.ps1` 自己也写着
「页面文件不到 64 GB 的话，进世界照样可能内存不足」。

**⇒ 要真正跑长，必须动页面文件（系统级改动，需用户同意）。**

---

## 三十七、★ 预热的真实收益：约 6 秒，不是「快一半」

### 37.1 同构建 A/B（release，只差预热）

| 跑局 | `hits / misses` | 起 → 到世界 | 耗时 |
|---|---|---|---|
| 预热**前** | **`hits=0 misses=2188`** | 10:22:49 → 10:25:48 | **179 s** |
| 预热**后** | **`hits=2188 misses=0`** | 10:28:49 → 10:31:42 | **173 s** |

**⇒ 预热把 2,188 次现场翻译变成 2,188 次命中，但只省约 6 秒。**

**为什么这么少**：跑局里那 2,188 次翻译是**多线程**做的（约 0.003 s/个）；
而 `--warm` 工具那 140 秒是**单线程扫容器 + 翻译**。
⇒ **翻译从来不是加载期的大头。**

### 37.2 必须收回的两个说法

1. **§36.9「到世界从 100–150 秒降到 69–82 秒」——归因错了。**
   那次提升来自 **`LEVELS_ON_DEMAND` 去掉 + 按键时机**，不是预热。
   **预热只值约 6 秒。**
2. **§36.6 说「diag 和 release 是两个独立缓存」——说过头了。**
   实测 release 预热时 `2958 in the cache already`（diag 翻好的直接复用）。
   **准确说法**：键不同导致查不到，**但同一个着色器只翻一次**。

### 37.3 那预热还值得做吗

**值得，但理由不是「更快」**：
- 它让 `--warm` 工具**不再白做 140 秒**（这是工具本身的缺陷，已修）
- 它让「新驱动/新构建后第一次跑」不卡（他们 README 提到的 stutter）
- **对稳态帧率、对加载期总时长，几乎没有影响**

**这是诚实的结论：预热是个正确的修复，但它不是性能热点。**

---

## 三十八、★ CGBJ / cool_fox 打包版实测（2026-11-26 19:19）

### 38.1 材料

| 路径 | 内容 |
|---|---|
| `E:\CGBJ-cool_fox\` | `victory-3d-rtx-pareto-residency.exe`（9.5 MB）+ `Play-VIctory.cmd` + README |
| `E:\cool_fox\` | 完整源码树 + `release-pareto` + **`800x600-leanperf.ps1` / `mem-optimize.ps1`（小内存专用启动方案）** |
| `E:\cool_fox\logs\mem-*.csv` | **群友在本机跑过的 19 趟记录** |

**他们的 exe 比我们多两个子命令**：`shaders`（全量翻译）、`warm`（预热管线）。

### 38.2 `800x600-leanperf.ps1 -DryRun` 的体检结论

```
[OK] 物理内存：总计 31.6 GB，可用 19.6 GB
[OK] 提交额度：上限 56.6 GB，可用 33.9 GB          ← 印证了我们的 56.6 GB
[!]  提交可用只有 33.9 GB，标题峰值要 40–46 GB，进世界后大概率「内存不足」闪退
[!]  办法：页面文件放到 NVMe 盘并设为 64 GB
[OK] 预计削减标题自身内存 约 2–3 GB
```

**它设 42 个开关，其中 6 个我们树里没有**：
`DISPLAY_MODE=800x600` + `WINDOW_MAX=800x450`（**真降分辨率**）、
`MEMORY_CARD_MB=2048`（卡上预算压到 2 GB）、`LAND_SKIP=1`、
`TEXTURE_BUDGET_MB=1024`、`THIN=1`/`THIN_THREADS=4`、`SKIP_PIPELINES=none`。

### 38.3 ★ 实测：它比我们快，但死得更早

`E:\CGBJ-cool_fox\victory-3d-rtx-pareto-residency.exe` + leanperf 全套 + 我们的看门狗：

| 指标 | CGBJ 构建 | 我们的树 |
|---|---|---|
| 世界段最好一帧 | **363 ms @ 4,408 draws = 0.082 ms/draw** | 328–346 ms @ 2,644 = 0.11 ms/draw |
| 同量级对比 | 378 ms @ 2,161 draws | 451 ms @ 2,630 |
| 世界入场巨帧 | **26,256 ms @ 1,075 draws** | 约 6–7 GB private 跳变 |
| private 峰值 | **20.12 GB @ 108 s** | 20.4–21.9 GB @ 250–350 s |
| **存活** | **108 秒**（available<=0.6GB） | 250–350 秒 |

**⇒ 每 draw 成本低约 25%（0.082 vs 0.11 ms/draw），但吃内存更快、死得更早。**

**两个跑局的一个教训**：第一趟我照抄他们 `VICTORY_LOG=warn`，
**帧率行是 INFO 级、被抑制了，`fps lines: 0` 白跑一趟**。
→ **要看帧率必须 `VICTORY_LOG=info`**。

### 38.4 结论

**这个构建是真实可用的，而且世界段比我们快。** 但它**需要更多内存**
（脚本自己说峰值 40–46 GB，本机 commit 可用只有 33.9 GB）。

**下一步两条路**：
1. **给这个构建配 64 GB 页面文件**（用户同意的系统改动前提下），把它的速度吃下来
2. 或者**从它的 42 个开关里挑出「不依赖大内存」的那几个**，搬回我们树（但多数开关我们树不认）






