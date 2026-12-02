# 2026-11-29 凌晨接手：内存暴涨的源头找到了（builder 优先级）

> 一句话：**「内存只进不出」的直接源头是光线追踪结构构建器（builder）的 53 个程序没编好，
> 导致它每帧有 562 个 stage 被丢弃，标题以为 BVH 建好了继续要内存，一帧暴涨 5.7 GB。
> 给这 53 个程序最高编译优先级之后，562 丢弃归零、单帧最大涨幅从 5713 MB 降到 418 MB、零崩溃。**
> 但**世界还是没进去**（draws 最高 12），世界期的内存账仍然没有数据。

---

## 一、这一轮推翻的三条前提（都有日志硬数据，别再按旧结论走）

### 1. 「这个崩溃从 2026-11-24 就存在」——**错的**

按天统计含 `dll+0x8f92a` 这个形态的趟次：

| 日期 | 出现 / 总数 |
|---|---|
| 11-25 | 0 / 41 |
| 11-26 | 0 / 50 |
| 11-27 | 0 / 113 |
| 11-28 | 11 / 60 |
| 11-29 | 5 / 6 |

11-24 那批崩溃是标题自己的 `+0x23cf683`（4 MiB 窗口 hash 写地址 0，`VICTORY_GPU_UPLOAD` 那条），
**形态完全不同**。这个 `rdi+8 → +0x10 → +0x18` 读 `0xffffffffffffffff` 的形态
**第一次出现在 11-28 17:21**（17:17:31 那趟还干净，17:21:07 那趟 13 个崩点）。

### 2. 「BVH / 光追可以排除」——**错的，它是必要条件**

| 24 趟打印了 `ray-tracing structure builder, which is off` | builder 关 | **崩溃全 0** |
|---|---|---|
| 21 趟 builder 在跑（`runs=1`，或库已缓存不打行） | builder 开 | **18 趟崩** |

注意：`bvh_runs=0` **不能**读成「builder 关」——库已缓存时这行根本不打印。
要判断关没关，看有没有 `a stage of the ray-tracing structure builder, which is off` 这条丢弃。

### 3. 「内存暴涨是触发点」——**不成立，但它是症状**

961 次 MEMORY JUMP 只有 14 次跟着崩溃；11-26 有 6.9 GB 暴涨、空闲物理掉到 2.1 GB，照样跑到 frame 2706。

**用户的判断是对的**（2026-11-29 指出）：暴涨是「CPU 在等 GPU、GPU 没被喂满」的结果，
不是原因。实测曲线证实：

```
t         fps  draws  making  卡忙碌  CPU等卡  private      空闲物理
18:27:19  8.8    3    1601     4%    1.9 ms  8413→9630    14.3 GB
18:27:44  30.0  11    1772     6%    0.4 ms  10400→10362  13.2 GB
18:28:09  28.5  10    2316    68%   12.1 ms  12917→13629  10.4 GB
18:28:22   2.3  47    2203    13%   63.5 ms  13279→19334   4.7 GB
```

---

## 二、★ 根因：builder 的 53 个程序没就绪 → 每帧丢 562 个 stage

实锤日志（`guard-20261129-032823.err`）：

```
19:29:23  builder waits: its programs are still being made  making=17 of=53
19:29:24  the ray-tracing structure builder is on and did not submit this frame  ever_ran=false
19:29:24  dropped 1325.2/frame without a host pipeline: being made
19:29:24  dropped  562.0/frame without a host pipeline: a stage of the ray-tracing builder, which is off
19:29:24  MEMORY JUMP: private bytes grew by 5713 MB in one frame (12770 -> 18483) frame=1490
19:29:24  long frame 1490 at 57.4 s: 3015 ms
```

链条：**53 个程序里 17 个还在队列里 → builder 的 stages「all or none」全部跳过 →
562 个 stage 一帧没写 → 标题以为 BVH 建好了，继续申请下一批内存 → 一帧 +5.7 GB。**

`pipeline.rs` 的 `Builder` 文档早就写下了这个形态：
> 「a stage that runs on what a dropped stage never wrote computes its store offsets from garbage.
> The structures lie in plain title memory, between the title's own objects…
> the title died … on pointers that had become bounding-box bit patterns」

崩点寄存器里的 `0xfc00fc00fc007c00`、`0xff800000ff800000` 就是**包围盒位形**。

---

## 三、这一轮改了什么（全部编译通过 + 单测通过）

| # | 文件 | 改动 | 效果（实测） |
|---|---|---|---|
| 1 | `make.rs` `now()` / `how()` | 从「没编好就当场编」改成纯查询，编译只归 worker | 渲染线程不再被 0.4–3.4 s 的同步编译卡住 |
| 2 | `make.rs` `ready()` | 只在 `submissions_in_flight()==0`（显卡空着）时才等管线 | 卡有活在飞时不阻塞，继续录后面的 draw |
| 3 | **`make.rs` 新增 `BUILDER=4` 优先级 + `pipeline.rs::hand_out` 里 `make::builder_first`** | **builder 的 53 个程序抢占编译队列** | **见下方对比表** |
| 4 | `crash.rs` `before_death` + `runtime.rs::keep_pipelines_on_crash` + `run.rs` | 崩溃前兜底保存管线库 | **尚未验证到**（两次跑局都没崩） |
| 5 | `pipeline.rs` `Shader::translated` | 翻译日志加 `us=` 耗时 | 用于排除「翻译太慢」这个假设 |

### 3 的前后对比（同配置、同护栏）

| 指标 | 改之前（032823） | **改之后（033632）** |
|---|---|---|
| 崩溃 | 0（被看门狗杀） | **0** |
| builder 状态 | `ever_ran=false`，17/53 没编好 | **53 个全就绪，开始提交** |
| `a stage of the ray-tracing builder, which is off` | **562/帧** | **0** |
| builder 空窗警告 | 1 次 | **0 次** |
| `being made` 丢弃 | **1325/帧** | **1–2.4/帧** |
| 单帧最大内存涨幅 | **+5713 MB** | **+418 MB** |

---

## 四、这一轮排除掉的方向（别再投入）

| 方向 | 排除依据 |
|---|---|
| **让 GPU 参与 PSO 编译** | 不存在。D3D12 的 `CreatePipelineState` 全程在 CPU（vkd3d → Vulkan → 驱动），Vulkan 没有任何把 shader 编译下放到 GPU 的扩展 |
| **优化我们的翻译** | 3,089 次翻译，中位 3.2 ms、P90 8.1 ms、P99 18.6 ms、最大 206 ms，**总和 14.6 秒**；跑局 120 秒，只占 12%。8 worker 并行后墙钟 2–4 秒。不值得 |
| **「先查库、再翻译」** | 做不到。库键 `name(kind, root, code, state)` 里的 `code` 是翻译产物 DXIL 的字节哈希，`root` 由翻译后声明的绑定推出。不翻译算不出键 |
| **同 shader 重复翻译** | 不存在。3,089 次翻译对应 3,089 个唯一 hash，零重复；`shader()` 已按内容哈希去重 |
| **库被驱动拒收** | 只在 11-26 / 11-27 发生过（4 次），11-28 之后没有。当前库 830 MB / 2,774 条，健康 |
| **`VICTORY_LIBRARY_SKIP_COMPUTE=1`** | 是这一整轮崩溃的源头。它让每趟重编 ~2,300 个 compute PSO 而不是从库加载（11-26 好趟 `made=0 loaded=2469` → 14,606 draws；11-29 开它 `made=606 loaded=0` → 12 draws + 崩溃）。**已改为 0** |

---

## 五、★ 跑局铁律（2026-11-29 又一次把机器卡死，需重启）

**这次是我把看门狗调松造成的**：为了让跑局撑到世界加载点，我把闸门设成
`-MinFreePhysGB 2.0 -GraceFloorGB 2 -MaxPrivateGB 21`。采样每秒一次，
**抓不住最后那 2 GB**，机器在看门狗动手前就已经死了。

**正确值（已写死在 `run_once.bat`，不要改松）：**

```
-MinFreePhysGB 4.0      OS 还有余量从容换页时就停
-GraceFloorGB  4.5      比平时更高——宽限期只有它在看，必须更早动手
-MinFreeCommitGB 13     提交接近上限就是黑屏前兆
-MaxPrivateGB  17       标题暴涨到 19.9–21 GB；17 就拦住时还有 14 GB 空闲
```

其余照旧：`.bat` 必须 CRLF（用 `edit` 改完要重新转一次）；一律走 `scripts/run_guarded.ps1`。

---

## 六、离「6–8 GB 内存 + 6 GB 显存」还差多少

**先说结论：现在还答不了这个问题，因为从来没进过世界。**

两趟实测（都是加载期/菜单期，draws 最高只有 12）：

| 时刻 | private | 工作集 | 显存用量 |
|---|---|---|---|
| 12 s | 8.85 GB | 3.77 GB | 3.7 GB |
| 60 s | 10.04 GB | 5.56 GB | 4.2 GB |
| 77 s（雪崩那一帧） | 20.32 GB | 15.97 GB | 7.5 GB |

对照目标：

| 指标 | 目标 | 加载期实测 | 判定 |
|---|---|---|---|
| 内存（工作集） | 6–8 GB | 5.6 GB | **在范围内**（但这是菜单期，不代表世界期） |
| 显存 | ≈6 GB | 4.2 GB | **低于目标** |
| 提交内存 private | — | 10.0 GB | 含页面文件预留，不等于物理占用 |

**为什么不能说「已达标」**：handoff §六 记的 series-x 最优世界期是
**18–20 GB 提交 / 5–7 GB 显存**，而世界期的工作集通常只有提交的一半左右（约 6–7 GB 驻留）。
换句话说，**世界期内存大概率本来就接近目标，真正的缺口在显存**（历史最好 5–7 GB，8 GB 卡上到不了 6–8 GB 的合计 16 GB 预算）。

**但这一切都是推测，因为现在连世界都进不去。** 所以：

> 当前真正的瓶颈不是省内存，是**进世界**。draws 卡在 12，
> 世界期的账一笔都量不到，任何「离目标差百分之几」的说法都是拿加载期数字冒充世界期
> ——这正是 handoff §八 第 6 条记过的错误。

---

## 七、下一步（按优先级）

1. **先让 draws 上去**（当前 12，好趟次是 3,222–14,606）。
   查 77 秒那一帧的雪崩：private 10.04 → 20.32、ws 5.56 → 15.97、显存空闲 3996 → 653，
   562 个 stage 丢弃已经归零，所以**这是另一个爆点**，还没定位。
   纯查日志即可，不用跑局。
2. **验证崩溃兜底存库**（改动 4 还没被触发过）。需要一次真的崩溃；
   或者改成看门狗 `Stop-Process` 之前也走一次保存。
3. **世界期的内存账**：等 draws 上到千级，再量 private / 工作集 / 显存，
   那时候「差多少百分比」才有意义。
4. **管线库养库**：`early-pipelines.txt` 现在只记「用过的」（2,767 行），
   可以改成也记「创建过的」，下一趟预热覆盖更全。