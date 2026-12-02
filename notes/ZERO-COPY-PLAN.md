# 零拷贝方案:让 GPU 直接读标题的内存

> **状态(2026-12-01 02:56):正在走,已打通 17%,卡在 placeholder。**
> 这条线的目标是把「我们复制的 2.677 GB」整个消掉,而不是少复制一点。

---

## 一、要解决的问题

```
现在:   标题自己的内存 13.5 GB  +  我们的副本 2.677 GB  = 16.2 GB
目标:   标题自己的内存 13.5 GB(GPU 直接读,额外锁页 0)  = 13.5 GB
```

那 2.677 GB 是今天的实测(内存地图的**驻留量**,不是提交量):

| 项 | 驻留 |
|---|---|
| our other private ≥1 MB 里属于我们的 D3D12 资源 | 1,843 MB |
| 驱动为这些资源建的 write-combined 后备 | 834 MB |

## 二、为什么这条路在原理上成立

### 主机与 PC 的差别

| | Xbox | PC |
|---|---|---|
| 内存模型 | **统一内存(UMA)**:CPU 与 GPU 共用一块物理内存 | **两个池**:显存 + 主内存 |
| 标题写一份数据 | CPU 和 GPU 都能读 | **只有 CPU 能读** |
| GPU 要读 | 直接读 | 必须复制到显存,或让那块内存「变成 GPU 看得见的 heap」 |

标题按主机的统一内存模型设计:**13.5 GiB 预算,一份数据**。
PC 上同一个预算变成 `13.5 + 复制量` —— 这就是"两个池"的账单。

### 技术机制

D3D12 有两条"把已有内存变成 GPU 可见 heap"的路:

| API | 用途 |
|---|---|
| `OpenExistingHeapFromAddress1`(**address 版**) | 把我们进程里一块**私有内存**直接开成 heap |
| `OpenExistingHeapFromFileMapping`(**section 版**) | 把我们的一个 **section** 开成 heap |

开成 heap 之后,`CreatePlacedResource` 把纹理/缓冲**放进去** ——
资源的字节就是标题的字节,**没有复制**。

### 「锁页」这个担心的实测结果

之前判这条路死刑的理由是「开 heap 会锁页,锁的量比数据还多」。**今天的探针推翻了它。**

`crates/victory-gpu/src/address_probe.rs`(独立探针,设备先建、基线后取):

```
working set with the device made: 331 MB
  16 MB:  touched 347 → heap opened 347 (+0) → buffer placed 347 (+0)   lock/byte = 0.00
  64 MB:  touched 395 → heap opened 395 (+0) → buffer placed 395 (+0)   lock/byte = 0.00
 256 MB: touched 587 → heap opened 587 (+0) → buffer placed 587 (+0)   lock/byte = 0.00
每轮释放后都回到 331 MB
```

**开 heap 锁页 = 0,放资源锁页 = 0。** 工作集的变化只来自我们自己 touch 的页 —— 那本来就要付。

对照 `section_probe.rs`(section 版):开 heap 锁 **64 MB = section 尺寸**,一分不少。

⇒ **address 版优选**:section 版会把整个 section 锁住(哪怕只用一部分),address 版只要求
"你 touch 过的页保持驻留"。

### 那个「3.3 倍锁页」是怎么来的

`ROADMAP-MEMORY.md` 记的「放 640 MB 纹理 → 标题自己的份额 +2,100 MB」是**污染测量**:
在一局真实游戏里测的,纹理、4 MiB 窗口、堆、流式加载全在一起动,**没有为这件事单独取基线**。

**教训:一个 3.3 倍的比值,先怀疑测量,再怀疑结论。**

## 三、当前实现走到哪

### 已经在跑的(`run_past_burst.bat`,已固化)

```bat
set "VICTORY_INPLACE=2"                  rem 允许 window + private 两条路
set "VICTORY_INPLACE_SECTION=1"          rem 允许 section 路径
set "VICTORY_TEXTURE_PLACE=1"            rem 纹理走 placed
set "VICTORY_TEXTURE_PLACE_MB=640"       rem 上限(实测最优点)
set "VICTORY_INPLACE_COMMIT_MB=2048"     rem 提交标题预留但未提交的页
set "VICTORY_TEXTURE_PLACE_DOORS=1"      rem 诊断
set "VICTORY_INPLACE_WHY=1"              rem 诊断
```

### 实测效果

| 项 | 现状 |
|---|---|
| placed | **193 张 / 640 MB** |
| 同刻工作集(A/B 实测) | **-868 MB** |
| 存活 | 67 s → **86 s** |
| 额外锁页 | **0** |

### 覆盖率:17%

```
host textures 总量     3,758 MB
已 placed                640 MB   ← 17%
还没覆盖              ~3,100 MB
```

## 四、卡在哪:placeholder 墙

### 证据链

`in place, why not` 的普查(11,910 次拒绝)**只有一类原因**:
`view memory or not private memory committed whole`。

细分后:`0 the query failed, 97 not committed, 0 a view of a section, ...`
⇒ 全部是**「标题预留了页,但还没提交」**。

于是打开 `VICTORY_INPLACE_COMMIT_MB`,无效。再加 `COMMIT_WHY` 分类:

```
0 mode off, 16 not reserved, 93 not one reservation, 0 over budget, 0 failed, 0 committed
```
⇒ **93/109 是「不是一整段预留」** —— `commit_reserved` 要求整段落在一个 `VirtualAlloc` 预留里,
而标题的窗口常横跨多个预留区。

**改成逐段游走提交后:93 → 3** ✅

新障碍:
```
0 mode off, 0 not reserved, 3 not one reservation, 0 over budget, 113 the commit failed, 22 committed
```

`VirtualAlloc` 返回 **487 = ERROR_INVALID_ADDRESS**。

### 根因

`xmem.rs:174` 在标题带某些标志时给的是:

```rust
kind |= MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
```

**`MEM_RESERVE_PLACEHOLDER` 区域不能用 `VirtualAlloc(MEM_COMMIT)` 提交**(487 就是这条)。
占位区域只能通过 `MapViewOfFile3(MEM_REPLACE_PLACEHOLDER)` 换成真实映射。

这与 11-24 那条记录(**split error 87、map error 487**)是同一堵墙,两个方向撞上。

## 五、下一步:三种走法

| # | 做什么 | 代价 | 预期覆盖 |
|---|---|---|---|
| **A** | **placeholder 区域改用 `MapViewOfFile3` 换视图**(而不是原地提交) | 要给我们自己的 section 建页;`XMemMapPhysicalPages` 那条路今天实测 **0 次调用**,得先弄清标题为什么不走它 | 可能到 3 GB+ |
| **B** | 让 `XMemVirtualAlloc` **不给** placeholder 标志(改 174 行) | 立即让所有预留都能原地提交 | 未测,**风险最高**(placeholder 是标题自己要的,可能用于页池语义) |
| **C** | 接受 640 MB,转去修别的 | 无 | 17% |

**A 是正路**。B 值得先做一次**只改标志、看标题会不会崩**的小实验 —— 一行改动,一趟跑局就有答案。

## 六、技术要点(踩过的坑,别再踩)

### 探针方法

1. **设备必须先建,基线后取**。第一版 section 探针把设备创建夹在两次测量之间,
   报出"锁 387 MB",实际是设备消耗(约 330 MB)。
2. **每轮释放后要确认回到基线**,否则锁量会被读成累计。
3. **探针不碰游戏、不碰标题**:自己 `VirtualAlloc` / `CreateFileMapping`,跑完释放。

### 编译与运行

```bash
# 两个锁页探针
cargo test -p victory-gpu --release --features diagnostics --lib \
    what_an_address_heap_locks -- --ignored --nocapture
VKD3D_TEXTURE_IN_PLACE=1 cargo test -p victory-gpu --release --features diagnostics --lib \
    a_section_heap_reads_what_was_written -- --ignored --nocapture
```

### 放置要真的生效,四个前置缺一不可

| 开关 | 少了它 |
|---|---|
| `VICTORY_INPLACE=2` | `place_for_at_least` 第一行 `level()<1` 就返回 |
| `VICTORY_INPLACE_SECTION=1` | `in_section` 恒 None,全落 WHY_HOLES |
| `VICTORY_SECTION_CHUNK_MB=256` | 页池 `SEC_RESERVE` 开不成 heap(**但会让 6.2 GB 全提交,今天已撤**) |
| `VKD3D_TEXTURE_IN_PLACE=1` | vkd3d 用 `ALLOW_ONLY_BUFFERS`,所有纹理被拒 |

### 判断放置是否生效

**先看 `placed=N`,N 必须 > 0。** 日志:
```
why title textures were not placed: ... counts=[...] placed=N
placed textures, by the memory under them: committed private: M placed X MB
```

`placed=0` 时这一趟什么也没测 —— 今天有四次跑局因此白跑。

### 放置的实测边界

| 上限 | 放置量 | 效果 |
|---|---|---|
| 640 MB | 193 张 / 640 MB | ✅ 同刻 -868 MB,存活 +19 s |
| 1024 MB | 287 张 / 859 MB | ❌ 每一刻都更差(t=76: ws 11,494 vs 9,506) |

**640 是最优点**。放得更多不等于占得更少。

## 七、这条线的价值判断

**能省的:2.677 GB。** 按今天的实测,每放 1 MB 能省约 1.8 MB(副本 + WC 后备)。

**省不到 6-8 GB**,因为另外 6.78 GB 是标题自己的:

| 标题自己的 | 驻留 |
|---|---|
| 页视图 | 3,186 MB |
| 4 MiB 窗口 | 2,152 MB |
| 它的堆 | 1,442 MB |

**这 6.78 GB 是它按主机 13.5 GiB 预算要的,零拷贝动不了。**

⇒ 即使零拷贝 100% 打通,总量也就从 `13.5 + 2.677` 降到 `13.5 GB`。
**目标是 6-8 GB,这条线单独不够**,但它是唯一还没走完的量级入口。
---

## 八、B 方案实测:不行,标题离了 placeholder 起不来(2026-12-01 03:09)

### 做法

加 `VICTORY_NO_PLACEHOLDER=1`,把 64 KiB 页请求从
`MEM_RESERVE | MEM_RESERVE_PLACEHOLDER` 改成普通预留:

```rust
let placeholder = kind & PAGES_64K == PAGES_64K && kind & MEM_COMMIT == 0 && !no_placeholder();
```

理由:placeholder 不能 `VirtualAlloc(MEM_COMMIT)` 提交(487),而 113/135 次提交失败全在它上面;
而 `XMemMapPhysicalPages` 实测 0 次调用,所以以为这些占位是"为一次从不发生的使用付费"。

### 结果:标题起不来

```
0s  phys 17.97  avail 18.18  commit 30.62  private 0  ws 0  fps 0
circulation: victory* processes = 0
```

**进程在 0 秒消失**,`private = 0`。`err` 里是 `BacktraceBreakpad: Added file 'upload_file_minidump'`
—— 标题自己崩了。

### ⇒ 结论:placeholder 是必需的,不是浪费

**标题依赖 64 KiB 页占位的语义。** 即使它今天一次都没调 `XMemMapPhysicalPages`,
预留的**形状**本身是它要的(可能用于它自己的页号管理,或后续某种映射路径)。
去掉形状 = 立刻崩。

**B 方案封死。** 开关留着但默认关,注释写明结论。

### 于是 A 方案成为唯一的路

`placeholder` 区域要能被 GPU 读,只能靠 `MapViewOfFile3(MEM_REPLACE_PLACEHOLDER)`
**换成我们的 section 视图** —— 这正是 XBox 的页池语义,也是 `XMemMapPhysicalPages`
本该走的路。但那条路今天实测 0 次调用,所以得先回答:

**标题为什么从不调用 `XMemMapPhysicalPages`?** 如果它从不用,那它的 placeholder 就是
"只占位、永不映射"的,而我们的 `MapViewOfFile3` 也无从下手 —— 那条路也就断了。

⇒ 下一步必须先查清:**标题的 placeholder 到底有没有被它自己映射过**。
`XMemMapPhysicalPages` 0 次调用是今天 `alloclog` 测的,但可能有别的入口
(`XMemMapPhysicalPagesScatter`、`XMemTransferMemory`)。

### 今天的净位置

| 方案 | 结果 |
|---|---|
| A:placeholder 走 MapViewOfFile3 | 未试,取决于"标题到底映不映射" |
| **B:去掉 placeholder** | ❌ **标题起不来** |
| C:停在 640 MB / 17% | 现状 |

---

## 九、★★★ 决定性数据:标题只用 `XMemVirtualAlloc`,其余分页接口全部 0 次(2026-12-01 03:29)

### 七个入口的实测(`run-20261201-032913`,110 s)

```
0 XMemAllocatePhysicalPages
0 XMemMapPhysicalPages
0 XMemMapPhysicalPagesScatter (0 pages)
0 XMemFreePhysicalPages
0 XMemTransferMemory
1 XMemVirtualAlloc          ← 全部内存只从这一个门进来
```

**标题一次 `XMemVirtualAlloc` 就预留了 58,951 MB**(`alloclog`: `reserve 5 (58951MB)`,
`commit 9 (4613MB)`),之后**自己管理这块内存,再也不问我们**。

### ⇒ A 方案也断了

placeholder 存在的唯一理由是代码里那句注释:

> `XMemMapPhysicalPages` ... **on the host only a placeholder can**

而 `XMemMapPhysicalPages` **实测 0 次调用**。所以:

- 标题给了 placeholder 形状,**却从不映射它**
- 那些区域既不能被 `VirtualAlloc(MEM_COMMIT)` 提交(487),也没有"被替换成视图"的意图可借
- 我们无法用 `MapViewOfFile3(MEM_REPLACE_PLACEHOLDER)` 去换 —— 换了就是替标题做它没打算做的事

**这是一个死结。**

### 三条路的最终状态

| 方案 | 结果 |
|---|---|
| A:placeholder 改走 `MapViewOfFile3` | ❌ **断了** —— 标题从不映射它,换视图等于替它做主 |
| B:去掉 placeholder 标志 | ❌ **标题立刻崩**(0 秒退出) |
| C:停在 640 MB / 17% | ✅ 现状,是唯一的可行点 |

### 640 MB 为什么正好是上限

普通预留(`private_whole` 里 `MEM_COMMIT + MEM_PRIVATE + PAGE_READWRITE`)能给的就是这些
—— 标题的那 58 GB 预留里,只有约 640 MB 落在"已提交的私有内存"上,其余是 placeholder 区域。

⇒ **17% 不是调参不够,是结构决定的。**

### 这一整条线的结论

**「让 GPU 直接读标题内存,把副本整个消掉」在 vkd3d + D3D12 上做不到**,原因是三层的叠加:

1. **address 版开 heap 零额外锁页**(探针证实)→ 机制本身是通的
2. **但只有"已提交的私有内存"能被开成 heap**
3. **而标题的内存是"一次大预留 + placeholder",从不映射** → 那部分永远进不去

**省下的上限就是 640 MB(17%),已经拿到,同刻 -868 MB / 存活 +19 s。**

### 那 2.677 GB 的副本消不掉,怎么办

只剩两条:

| 路 | 说明 |
|---|---|
| **降副本本身的成本** | 副本消不掉,但可以让它更便宜:更小的格式(BC7→BC1 转码)、更低的 mip |
| **减少需要副本的量** | 标题按 13.5 GiB 铺开的东西我们不动,但**我们这层的重叠**(host copies 与 host textures 同源)可以查 |

而这已经是今天第六条走到底的路。**结构性结论:PC 上要复制的量,由标题的预留言预算决定,不由我们的实现决定。**

---

## 十、★★★ 上一条结论是我测错了:标题其实用了 148,046 次 `XMemMapPhysicalPages`(2026-12-01 03:38)

### 先纠正

第九节写「标题只用 `XMemVirtualAlloc`,其余分页接口全部 0 次」。**错的。**

修正后的统计(`run-20261201-033734`,100 s,同一个 census):

```
3        XMemAllocatePhysicalPages
148,046  XMemMapPhysicalPages          ← 近 15 万次
336      XMemMapPhysicalPagesScatter (96,444 pages)
0        XMemFreePhysicalPages
0        XMemTransferMemory
19       XMemVirtualAlloc
```

**标题大量使用 `XMemMapPhysicalPages`。** placeholder 形状正是给它用的。

### 错在哪(方法教训,第四条)

`say_paging_doors()` 原来只挂在 `XMemVirtualAlloc` 里,而它**整个跑局只被调用 19 次、集中在启动期**
——那时 map 阶段还没开始。打印出来的就是"0 map"。

**而 `alloclog` 的同一趟数据早就写了 `map 69,763 (12,464 MB)`。** 两个数在一份日志里互相矛盾,
我没有先对一下就把后者当成了结论。

**规矩:两个源给出的同一个量差几个数量级时,先查采样点,不要选一个信。**

### ⇒ 这意味着什么:零拷贝这条路**没有断**

- 标题用 `XMemMapPhysicalPages` 把**物理页映射进 placeholder**(近 15 万次)→ placeholder 里有真实视图
- 那些视图是 `map()` 用 `MapViewOfFile3` 建的,**落在 section 上**
- 于是 `inplace::section_run` **本来就应该能认出来**

**所以 A 方案(placeholder → MapViewOfFile3 → section heap)不是"替标题做主",
而是正对着标题已经在做的事!**

### 那为什么还是拿不到?

现在的 census 说 11,910 次拒绝全是 `WHY_NOT_PRIVATE`(`place_part_at_least` 的失败),
而 `section_run` 那条路(能处理 section 视图的)**似乎没被走到**。

两个可能:
1. `cover()` 对「被 `MapViewOfFile3` 换过的区域」返回的不是 `Cover::Run/Holes/Scattered`,
   而是 `Cover::None`(没有视图记录)→ 于是走到 `place_part_at_least` → 失败
2. 或者 `views()` 表里没有这些视图(`xmem::map` 建的视图没有登记进 `inplace::views()`)

**这是下一步要查的,而且它可能一步就打通。**

---

## 十一、★★★ 真正的卡点找到了:`committed_sections = 0`(2026-12-01 03:46)

### 视图表不是空的

```
views = 134,081
pages = 113,446
sections = 3
committed_sections = 0     ← ★
```

分页入口同趟:
```
3 XMemAllocatePhysicalPages, 150,151 XMemMapPhysicalPages, 315 Scatter (97,941 pages)
```

**视图登记完全正常**(13 万条),`xmem::map` 确实在往 `inplace` 的表里写。

### 卡点是这一栏

**三个 section,**一个都不是 committed(`SEC_COMMIT`)。

而 `place_for_at_least` 的 section 分支要求:

```rust
let in_section = if section_place() { section_run(start, len) } else { None };
match (cover(start, len), in_section) {
    (Cover::None, _) => {}                    // ← 只有这一条还能往下走
    (_, Some(...)) => { place_section(...) }  // ← 需要 committed section
    (Cover::Run, None) => 拒 WHY_SECTION_UNKNOWN
    (Cover::Holes, None) => 拒 WHY_HOLES
    (Cover::Scattered, None) => 拒 WHY_SCATTERED
}
```

`OpenExistingHeapFromFileMapping` **拒绝 `SEC_RESERVE` 的 section**。三个 section 全是 RESERVE
→ `section_run` 恒为 `None` → 所有带视图的范围全被拒 → 只有"没有视图的私有内存"能走
`place_part_at_least` → 而那就是 640 MB / 17%。

**这解释了为什么 `WHY_NOT_PRIVATE` 是唯一的原因。**

### 而这个开关,今天上午被我撤掉了

`VICTORY_SECTION_CHUNK_MB=256` 的作用就是**把页池的 section 做成 `SEC_COMMIT`**
(`xmem.rs` 注释:"A committed section can be opened as a host heap
(`OpenExistingHeapFromFileMapping` refuses a reserved one), which is what an
in-place mapping of the title's page pool needs")。

上午撤它的理由是:**它让 6.2 GB 的页池从惰性变成全提交,private 峰值 -4 GB 是撤掉后才有的。**

⇒ **同一次改动,两个方向相反的效果:**
- 撤掉:省 4 GB private(**已实测,真实**)
- 撤掉:`committed_sections` 归 0,**placed 的上限锁在 640 MB**(现在才知道)

### 所以要重新做这个权衡

| | chunk 开(committed) | chunk 关(现在) |
|---|---|---|
| 页池 | 6.2 GB 全提交 | 惰性,0 驻留 |
| private 峰值 | +4 GB | 基准 |
| `committed_sections` | > 0 | **0** |
| placed 上限 | **可能到 GB 级** | 640 MB |
| 净效果 | ? | **未知** |

**必须实测才知道哪边赢。** 而这次测的时候,判据是**总私有内存 + 工作集**,不是单看 placed。

### 下一步

1. 打开 `VICTORY_SECTION_CHUNK_MB=256`,跑一趟
2. 看 `committed_sections` 是否 > 0、`placed` 是否暴涨、`WHY_*` 是否从 NOT_PRIVATE 变成别的
3. 同时看 private 峰值和工作集是否被 +4 GB 吃掉

**如果 placed 能到 2-3 GB 而 private 只多 4 GB,那是净亏。**
**如果 placed 能到 5 GB+,那可能是净赚。**

---

## 十二、★ 实测结论:committed section 能开门,但标题会崩(2026-12-01 03:53)

### 一次分离变量的实验(两组,唯一变量是放置上限)

| 配置 | `committed_sections` | turned down | placed | 崩溃 |
|---|---|---|---|---|
| chunk 开 + 上限 640 MB | **28**(从 0) | **3**(从 11,910) | 639 MB | ❌ 21 秒崩 |
| chunk 开 + 上限 64 MB | 28 | 少 | 63 MB | ❌ **也崩** |

### 两个结论

**1 门确实打开了。** `turned down` 从 11,910 降到 **3**,说明几乎每个 ask 现在都能通过
`section_run` —— 那 13 万条视图终于被认出来了。

**2 但标题活不过 21 秒,而且与放置量无关。**
- 上限 640 MB:21 秒崩
- 上限 64 MB:也崩(同样 38 次 Breakpad)

⇒ **崩溃来自 `SEC_COMMIT` 本身,不是来自放置。**

### 为什么

页池在 Xbox 上是**惰性提交**的:标题预留 6.2 GB,用到哪页才提交哪页。
`SEC_COMMIT` 一建就全提交,改变了它读到的状态——**它按预留/按需提交的记账被打乱了**。

这和上午那条对上了:撤 chunk 之后 `private` 峰值降 4 GB,因为页池回到"惰性 0 驻留"。
**那个收益不是巧合,是标题要的语义。**

### ⇒ 零拷贝这条线的最终判决

| 要素 | 状态 |
|---|---|
| address heap 零额外锁页 | ✅ 机制成立 |
| 视图登记(13 万条) | ✅ 正常 |
| `section_run` 能认出视图 | ✅ 只要 section 是 committed |
| **section 能是 committed 而标题不崩** | ❌ **做不到** |

**四个环节里前三个都通了,卡在最后一个是"标题要惰性、我们要 committed"的直接冲突。**

### 今天的最终结论(这条线)

**640 MB / 17% 就是天花板,不是调参不够。**
- 要更多 → 需要 committed section
- committed section → 标题崩(21 秒)
- 两条路互斥

**这是结构性冲突,不是实现缺陷。**

---

## 十三、committed section 的真实症状:不是崩溃,是「什么都没画」(2026-12-01 03:58)

### 重看那两趟的数据

| | 正常跑局 | chunk 开(committed) |
|---|---|---|
| `draws/frame` | **940-1,930** | **3-6** |
| fps | 30 | 30(满帧空转) |
| `private` 峰值 | 16.8-19 GB | **9.15 GB** |
| `avail` | 4-6 GB | **15 GB** |
| 黑帧 | 无 | `a black frame after a frame that was not frame=824 draws=3` |

**所以它不是"崩了",是"不画了"。** 38 次 Breakpad 是它自己的崩溃上报器被触发,
但真正的症状是 **draws 从上千掉到 3**。

### 这比崩溃更能说明问题

内存充足(9 GB private、15 GB 可用)、帧率满(30 fps),**但几乎不提交 draw**。
和 `ROADMAP` 记的那条是同一个形态:「上传路径一空,等待就永不满足,标题什么都不做」。

**`SEC_COMMIT` 让页池"全提交"之后,标题准备内容的过程被改变了 —— 它以为还没准备好,于是一直等。**

### 于是最后一环的判据要改写

原来以为是"section 能 committed 而标题不崩"。**实际是"section 能 committed 而标题还能正常加载"**,
而后者的答案是:**不能。**

### ⇒ 为什么这一环走不通(机理)

页池在 Xbox 上是 `SEC_RESERVE`:标题预留 6.2 GB,**写到哪页才提交哪页**。
它靠"这页还没提交"来判断"这里还没内容"。

`SEC_COMMIT` 一建就全提交 → **每一页都变成"有内容"(零页)** → 标题的状态判断失效 →
它认为资源还没到位 → draws 掉到 3。

**这不是我们能绕过的行为,是它读内存状态的固有逻辑。**

### 今天这条线的最终位置

| 环节 | 结论 |
|---|---|
| address heap 零锁页 | ✅ |
| 视图登记 13 万条 | ✅ |
| `section_run` 认出视图 | ✅(committed 时) |
| **committed 而标题照常工作** | ❌ **不行:draws 940→3** |

**640 MB / 17% 是这条路的实际天花板。** 结构性,不是实现缺陷。

---

## 十四、★★★ 突破口:vkd3d 只要求「第一页是 MEM_COMMIT」,不要求整个 section 是 SEC_COMMIT(2026-12-01 04:00)

### 读 vkd3d 源码(`vkd3d-proton/libs/vkd3d/device.c:7647`)

```c
static HRESULT STDMETHODCALLTYPE d3d12_device_OpenExistingHeapFromFileMapping(...)
{
    /* 0 size maps everything. */
    addr = MapViewOfFile(file_mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    if (!addr) return E_INVALIDARG;

    if (!VirtualQuery(addr, &info, sizeof(info)) || info.State != MEM_COMMIT)
    {
        ERR("A section opened as a heap has no committed pages.\n");
        return E_INVALIDARG;
    }
    ...
    heap_desc.SizeInBytes = info.RegionSize;
```

**它只查 `VirtualQuery(映射视图的第一页)` 是不是 `MEM_COMMIT`。**

### ⇒ 于是"最后一环"有了一条新路

**不需要把 section 做成 `SEC_COMMIT`(那会让整块全提交、标题的 draws 掉到 3)。**

需要的是:**只把「要放置的那一段」提交**。而 `xmem::commit()`(`xmem.rs:1361`)本来就在做这件事:

```rust
fn commit(base: usize, len: usize) -> bool {
    // [base, base+len) 是一个 reserved section 的视图
    if !VirtualAlloc(base, len, MEM_COMMIT, PAGE_READWRITE).is_null() { return true; }
    ...
}
```

**标题自己在用这个函数按需提交它的页。** 所以页池里"已经被标题写过"的页,本来就是 MEM_COMMIT 状态!

### 那么现在的 `committed_sections = 0` 为什么还挡路

`inplace::section_run` → `section_heap(section)` → `place_section`,而 `section_heap` 之前有个前提:
代码把 section 的 `committed` 标志记在 `Views.sections` 里(`title_memory_section(section, bytes, committed)`),
而那个 `committed` 参数传的是**"建 section 时用了 SEC_COMMIT 吗"**,不是"这页现在提交了吗"。

**所以真正的修法是:开 heap 前先确认/提交那段视图的首页,而不是要求整个 section 是 SEC_COMMIT。**

### 这条路的形状

```
页池:  SEC_RESERVE(标题要的,保持不动)
        ↓
某段视图要被放置
        ↓
把这段视图的页 VirtualAlloc(MEM_COMMIT)   ← xmem::commit 已经在做
        ↓
MapViewOfFile 拿到的第一页是 MEM_COMMIT    ← vkd3d 的检查通过
        ↓
OpenExistingHeapFromFileMapping 成功
        ↓
CreatePlacedResource 把纹理放上去 → GPU 直接读
```

**关键:提交的是"这段视图看到的页",不改变 section 的 SEC_RESERVE 语义,
也不改变标题对"未提交=没内容"的判断** —— 因为那些页本来就是它写过、已经提交的。

### 下一步

改 `inplace::section_heap` / `place_section`:在开 heap 之前,对目标范围调一次
`VirtualAlloc(MEM_COMMIT)`,并把 `committed` 的判定从"section 建时是否 SEC_COMMIT"
改成"这段范围现在是否是 MEM_COMMIT"。

**这是一次真正的修复,不是调参。**

---

## 十五、★★★ 最后一环打通了:section 保持 SEC_RESERVE,而 placed 翻 2.5 倍(2026-12-01 04:09)

### 修了什么(两处)

| 位置 | 改动 |
|---|---|
| `inplace::open`, `From::Section` 分支 | 开 heap **之前**先提交 section 的第一页(`commit_section_first_page`)—— 读了 vkd3d 源码 `device.c:7664`,它只要第一页是 `MEM_COMMIT` |
| `inplace::section_run` | 去掉 `.filter(\|s\| s.2)`(要求 section 建时是 `SEC_COMMIT`) |

**关键:页池仍是 `SEC_RESERVE`(标题要的语义不动),只补提交每段要放置的第一页。**

### 实测(同配置,唯一差别是 `TEXTURE_PLACE_MB`)

| | 修复前(640 上限) | **修复后(2048 上限)** |
|---|---|---|
| `turned down` | 11,910 | **11** |
| placed 张数 | 160 | **396** |
| `committed private` | 154 / 566 MB | 162 / 566 MB |
| **`committed mapped`** | 104 / 73 MB | **1,186 / 148 MB** |
| windows in place | 595 / 734 MB | 840 / 918 MB |
| 崩溃 | 无 | **无** ✅ |
| `committed_sections` | 0(RESERVE) | **0(RESERVE)** ✅ |

**`committed mapped` 从 73 MB 涨到 148 MB** —— 这一栏是"经过 section 放置的纹理",
说明**新路真的在通数据**,而且 section 保持 RESERVE,标题没有崩。

### 同刻对比(修复前后差不大)

| t | 修复前 ws/priv/avail | 修复后 |
|---|---|---|
| 20 | 11,131 / 9,055 / 10,379 | 11,166 / 9,067 / 10,157 |
| 40 | 11,664 / 9,296 / 10,181 | 11,751 / 9,298 / 9,753 |
| 60 | 14,445 / 12,310 / 8,631 | 14,628 / 13,421 / 8,139 |
| 70 | 20,393 / 18,490 / 3,697 | **19,056 / 17,014 / 4,810**(更好) |

**但两趟都在 70 秒附近撞底线**,阶段太浅,看不出总账。

### 这一步的意义

**零拷贝这条线的最后一环,结构上通了。**
- address heap 零锁页 ✅
- 视图登记 13 万条 ✅
- section 能认视图 ✅
- **section 保持 RESERVE 而 heap 能开** ✅ ← 今天新打通的

**还没证明的:放得更多之后,总账是不是真的更好。** 需要跑到更深的阶段(世界期)才能看。
