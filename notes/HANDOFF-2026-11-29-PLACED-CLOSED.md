# 2026-11-29 夜：placed 挖到头了——而且在这个量级下是负收益

> **最终结论：placed 已关闭。** 用 4 次重复的连续量测量（`scripts/measure.py`），
> 最大的安全配置（96 个纹理、92 MB）下 private 字节**没有变化**（17.09 vs 关闭时 17.11 GB），
> 而到达的帧数**掉了 6.6%**（中位 1,551 对 1,661）。
>
> **这条路到此为止。** 下面保留了完整过程与三处纠正，供以后查证。

---

## 一、先说结论的来路：为什么单次跑局不可信

同一配置跑两次能一次零崩、一次崩。faults 是每次跑局一个"是/否"，
所以在 50% 的真实故障率下，0/3 和 3/3 各有一成左右的概率出现。
**这就是为什么前面几次"找到边界"的结论互相矛盾——把噪声读成了信号。**

三处纠正：

1. **崩溃是概率性的**，单次跑局什么都不说明 → `scripts/runs_n_times.py`（连跑 N 次）
2. **`CreatePlacedResource` 的三种布局是三次同一个答案**：vkd3d 的 tiling 由 **format** 决定
   （`resource.c:919`），`desc->Layout` 只参与校验，三种布局产出同一张 VkImage →
   那个 `for layout in [...]` 循环是 3 倍无效开销，已改成单次调用
3. **被拒的真因是「驱动要的比 title 给的大」**：`resource.c:4738`
   `Heap too small for the texture`，实测 `heap=65536 offset=0 size=89088 align=1024`，
   八个样本差 **5%–36%**（optimal tiling 的 mip tail 与 tile 粒度）→
   heap 尺寸改为 `max(标题 footprint, GetResourceAllocationInfo 的驱动需求)`，
   f67（BC2）与 f42 的 refused **归零**
   （`f19` 的 41 MB 是另一条：`resource.c:751` 直接拒 depth-stencil 建在 host 内存上）

---

## 二、最终测量：连续量，四次一组

faults 是二值、噪声大；**帧数与 private 字节是连续量，噪声小得多**。工具 `scripts/measure.py`。

| 配置 | frames（逐次） | frames 中位 | private 中位 | placed |
|---|---|---|---|---|
| **placed 关（基线）** | 1575 / 1661 / 1671 / 1634 | **1661** | **17.11 GB** | 0 |
| **cap 96 + 只放 title-placed** | 1544 / 1551 / 1542 / 1590 | **1551** | **17.09 GB** | 96 个 / 92 MB |

两组帧数几乎不重叠（基线最低 1575 > placed 最高 1590，仅一处擦边），所以 **−6.6% 是真实的**。
private 一模一样 —— **92 MB 放在 17 GB 里是 0.5%，看不出来。**

**结论：在这个量级下 placed 是净损失。已默认关闭。**

---

## 三、岔路记录：为什么曾经以为是"突破"

用 3 次样本时曾看到这些，现已知都是噪声范围内的读数：

| 配置 | placed | 字节 | faults | 当时的解读 |
|---|---|---|---|---|
| cap 96，不筛 | 96 | 158 MB | 0 / 6 | 「安全」 |
| cap 192，不筛 | 188–192 | 617–660 MB | 3 / 3 | 「超了」 |
| cap 192，只放 title-placed | 192 | 328 MB | 0 / 3 | 「突破，翻倍」 |
| cap 512，只放 title-placed | 214 | 333 MB | 3 / 3 | 「边界 330 MB」 |
| 只放 f28，cap 1000 | 32–37 | 2.8–6.7 MB | 2 / 3 | 推翻了上面两条 |

最后一行（只放 32 个、几 MB 就崩）彻底推翻了「字节上限 330 MB」和「个数上限 200」两个说法。
**样本不足时，任何"边界"都可能是噪声。**

---

## 四、崩溃的形态（留作以后对照）

卡住时心跳（`VICTORY_HEARTBEAT=1`）：
```
frame=73  moved=0  stuck=true  in_flight=0  making=1679
frame=73  moved=0  stuck=true  in_flight=0  making=1530   ← 卡在 ~1519 降不下去
```
帧停住、没有提交在飞、管线还在缓慢完成 —— 主线程卡在标题自己的等待循环里。

标题自写的崩溃上下文（`E:\victory-data\7952987A\temp\victory-<时间>-<pid>.crash.log`）：
```
Frame: 957
TileHeap: used (271Mb) - total (6236Mb)
Streaming Requests: 0
Player Position: <0,0,0>   Camera: <262144,262144,21600>
所有 POOLS: 0/0
```
**根本没进世界**，卡在加载阶段；流式系统认为没事可做，但主线程在等。

见到的崩点（各不相同，说明是状态坏掉后的次生伤害）：
`+0x2215c35`（30 秒超时后调 NULL 回调）、`+0xf6349`（虚函数返 NULL 不判空）、
`+0xf2c78d`（21 位位图索引越界）、`+0x15f12d0`、`+0x12deb4d`、`+0x4ffe63`。

`vkd3d_probe.rs` 里当初就记下的一条，可能是这一族问题的总根：
> **Never** call `UpdateTileMappings` on a heap opened this way:
> `inplace` measured it as refusing the call **and removing the device**.

---

## 五、画面验证：通过（这是本轮唯一无损的正面结论）

`VICTORY_CAPTURE=<folder>`（`capture.rs`，diagnostics 构建下每个 2 的幂帧存 `frame-<n>.png`）：

- `frame-512`：GTA 宣传拼贴图（老鹰、枪、火焰、拳师犬、"MY FREEDOM"/"PHIL'S" 等）
- `frame-1024`：女性角色持枪站在敞开的车尾箱旁，粉色黄昏、棕榈树，
  招牌 "CHECKS CASHED"/"GET CASH NOW"/"JAVIER'S Barbershop"/"DIEGO HOT SANDWICHES" 全部可读

**无黑块、无错色、无布局错乱。** vkd3d 那句「驱动布局可能与控制台不一致」没有兑现。

---

## 六、账要算清：天花板从来不是 5 GB

| 项 | 峰值趟 | 能不能动 |
|---|---|---|
| 渲染目标 host copy | **2,215 MB** | 不能 placed（GPU 要往里写） |
| 标题填充 host copy | **2,041 MB** | 能 placed，但实测只吃下 92–330 MB |
| 无 host copy（懒加载未触发） | 6,896 MB | 还没用到 |
| 标题自己 | **13 GB** | 未挖 |

所以 placed 的理论天花板是 2,041–2,834 MB，而**安全且不亏的量级只有 92 MB 左右**。

---

## 七、下一步该去哪儿

1. **标题自己那 13 GB**（private 17 GB 的主体）—— 最大的未挖块
2. **渲染目标 2,215 MB** —— GPU 要写，但也许能减少副本层数/格式
3. 关闭 placed（已完成），别让它拖慢正常跑局

---

## 八、当前配置

`VICTORY_TEXTURE_PLACE` **已注释关闭**。其余不变：
`VKD3D_TEXTURE_IN_PLACE=1`、`VICTORY_INPLACE=1`、`VICTORY_INPLACE_SECTION=1`、
`VICTORY_INPLACE_WHY=1`、`VICTORY_HEARTBEAT=1`。护栏 `4.0 / 4.5 / 13 / 20`。
基线表现：frames 中位 **1,661**、private 中位 **17.11 GB**、零崩溃（0/4）。

---

## 一、怎么走到这一步的（三个关键纠正）

### 纠正 1：崩溃是概率性的，单次跑局什么都说明不了

同一配置 cap 112 跑两次：一次零崩（帧 1,303），一次崩（placed 109、帧 87）。
**此前所有基于单次跑局的阈值/格式结论全部作废。**

写工具 `scripts/runs_n_times.py`：连跑 N 次，逐次报 result / faults / placed / frames。
此后每个配置一律跑 3 次。

### 纠正 2：`CreatePlacedResource` 的三种布局是三次同一个答案

vkd3d 的 tiling 由 **format** 决定（`resource.c:919`：`image_info->tiling = format->vk_image_tiling`），
`desc->Layout` 只参与校验。所以 `64KB_STANDARD_SWIZZLE` / `64KB_UNDEFINED_SWIZZLE` / `UNKNOWN`
产出**同一张 VkImage、同一份 memory requirements**——那个 `for layout in [...]` 循环是 3 倍无效开销。
已改成单次调用（保留 `64KB_STANDARD_SWIZZLE`，它最接近控制台自己的布局）。

### 纠正 3（最大的一处）：被拒的真因是「驱动要的比 title 给的大」

vkd3d `resource.c:4738` 的话：

```
ERR("Heap too small for the texture (heap=%llu, offset=%llu, size=%llu, align=%llu)")
```

实测样本：`heap=65536 offset=0 size=89088 align=1024` —— 驱动要 89 KB，堆只有 64 KB。
八个样本的差值 **5%–36%**，来自 optimal tiling 的 mip tail 与 tile 粒度差。

修法：**heap 尺寸取 `max(标题 footprint, GetResourceAllocationInfo 报的驱动需求)`**。
- `inplace.rs` 加 `place_part_at_least(device, start, len, want)` 与 `place_for_at_least(start, len, want, window)`
- 注意 `want` 是从纹理首字节算的，堆从页边界开始，所以要 `want + (start - at)`
- `resource.rs` 在开 heap **之前**问 `GetResourceAllocationInfo`，再传给 `place_for_at_least`

**效果：f67（BC2）与 f42 的 refused 全部归零。**

另：`f19` 的 41 MB 走的是另一条 —— `resource.c:751` 直接拒 depth-stencil 建在 host 内存上
（`E_NOTIMPL`），它连「尺寸不够」那关都没走到。

---

## 二、真正的安全边界：放哪一类，不是放多少个

| 配置 | placed 个数 | placed 字节 | 崩溃率 |
|---|---|---|---|
| cap 96，不筛 | 96 | 158 MB | **0 / 6** |
| cap 192，不筛 | 188–192 | 617–660 MB | 3 / 3 |
| cap 192，**跳过** title-placed | 62–77 | — | **3 / 3** |
| **cap 192，只放 title-placed** | **192** | **328 MB** | **0 / 3** |
| cap 512，只放 title-placed | 214–215 | 332–335 MB | **3 / 3** |

**第四个是突破，第四个和第五个之间就是边界。**

两个要点：

1. **`r.host.placed == true` 才是能放的那一类。** census 的账：
   `host copies the title fills: 2881 alive 1022 MB (2845 of them placed)`
   —— 98.7% 的标题填充副本本来就属 title-placed。之前 cap>96 就崩，是因为从另外 1.3% 里挑。
2. **限制是字节量，约 330 MB。** 328 MB 稳、333 MB 崩，而这两者的**个数**是 192 对 214
   —— 所以不是个数，是字节。

开关：`VICTORY_TEXTURE_PLACE_TILED_ONLY=1`（只放 title-placed）/
`VICTORY_TEXTURE_PLACE_SKIP_TILED=1`（只放其余，已验证会崩）。
实现在 `inplace::tiled_filter()` + `place_allows_title_placed(title_placed)`。

---

## 三、崩溃的形态（当时记录，供以后对照）

卡住时心跳（`VICTORY_HEARTBEAT=1`）：
```
frame=73  moved=0  stuck=true  in_flight=0  making=1679
frame=73  moved=0  stuck=true  in_flight=0  making=1530   ← making 卡在 ~1519 降不下去
```
**帧停住、没有提交在飞、管线还在缓慢完成** —— 主线程卡在标题自己的等待循环里。

标题自写的崩溃上下文（`E:\victory-data\7952987A\temp\victory-<时间>-<pid>.crash.log`）：
```
Frame: 957
TileHeap: used (271Mb) - total (6236Mb)
Streaming Requests: 0
Player Position: <0,0,0>   Camera: <262144,262144,21600>
所有 POOLS: 0/0
```
**根本没进世界**，卡在加载阶段；流式系统认为没事可做，但主线程在等。

崩点先后见过五个，各不相同（这也印证它是状态坏了之后的次生伤害）：
`+0x2215c35`（30 秒超时后调 NULL 回调）、`+0xf6349`（虚函数返 NULL 不判空）、
`+0xf2c78d`（21 位位图索引越界）、`+0x15f12d0`、`+0x12deb4d`、`+0x4ffe63`。

`vkd3d_probe.rs` 里当初就记下的一条，可能是这一族问题的总根：
> **Never** call `UpdateTileMappings` on a heap opened this way:
> `inplace` measured it as refusing the call **and removing the device**.

---

## 四、画面验证：通过

用现成的 `VICTORY_CAPTURE=<folder>`（`capture.rs`，diagnostics 构建下每个 2 的幂帧存 `frame-<n>.png`，半尺寸）：

- `frame-512`：GTA 宣传拼贴图（老鹰、枪、火焰、拳师犬、"MY FREEDOM"/"PHIL'S" 等）
- `frame-1024`：女性角色持枪站在敞开的车尾箱旁，粉色黄昏、棕榈树，
  招牌 "CHECKS CASHED"/"GET CASH NOW"/"JAVIER'S Barbershop"/"DIEGO HOT SANDWICHES" 全部可读

**无黑块、无错色、无布局错乱。** vkd3d 那句「驱动布局可能与控制台不一致」没有兑现
—— placed 在视觉上是干净的。

---

## 五、账要算清：天花板不是 5 GB

| 项 | 峰值趟 | 说明 |
|---|---|---|
| 渲染目标 host copy | **2,215 MB** | GPU 要往里写，**不能 placed** |
| 标题填充 host copy | **2,041 MB** | 能动，但其中 98.7% 是 title-placed |
| 无 host copy（懒加载未触发） | 6,896 MB | 还没用到 |

所以 placed 的理论天花板是 **2,041–2,834 MB**，而实测安全上限是 **330 MB**。

**已拿到 330 MB**，占目标的 7%。

---

## 六、当前推荐配置（稳定、零崩溃）

```
VICTORY_TEXTURE_PLACE=1
VICTORY_TEXTURE_PLACE_TILED_ONLY=1
VICTORY_TEXTURE_PLACE_COUNT=192
VICTORY_TEXTURE_PLACE_FORMATS=28,42,65,56,67,98,77,71,61,87
VKD3D_TEXTURE_IN_PLACE=1
VICTORY_INPLACE=1
VICTORY_INPLACE_SECTION=1
VICTORY_INPLACE_WHY=1
VICTORY_HEARTBEAT=1
```
护栏 `4.0 / 4.5 / 13 / 20`。表现：placed 192 个 / 328 MB、零崩溃（0/3）、
帧数 1,559 / 2,343 / 1,563、host textures 4,338–4,470 MB、private 16.8–17.2 GB。

---

## 七、下一步：330 MB 这个数字本身可疑

`330 MB ≈ 5 × 64 MiB`，而且卡得那么干脆（328 稳、333 崩），
不像"逐渐变差"，更像撞上某个**固定大小的池**。

候选：标题的 `TileHeap`（账上是 `used 271Mb - total 6236Mb`），
或者把 placed 的纹理算进去的某个固定上限。

查清它才可能突破 330 MB；查不清，这条路就到此为止，330 MB 落袋。