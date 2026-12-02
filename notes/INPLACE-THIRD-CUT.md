# 第三刀：页池就地映射（2026-11-27 下午，实测）

> 目标：让标题的页池（page pool）能被 GPU 直接读写，消掉 host copies 那一层镜像。
> 状态：**机制打通，实测 private 20.3 → 17.2–19.1 GB**；还剩两类拒绝要处理。
> 前提全部有跑局数字，不靠推断。

---

## 一、结论先行

| 项 | 结果 |
|---|---|
| vkd3d 的 `OpenExistingHeapFromFileMapping` | **有 bug，已修**（见 §二） |
| 就地窗口（4 MiB 级） | 4 MB → **820 MB**（166 个） |
| 就地 title buffer | **41 MB**（3,361 个，都是小块） |
| private 峰值 | 20.3 GB → **17.2–19.1 GB**（多趟，见 §五） |
| 别名正确性（`VICTORY_INPLACE_VERIFY=1`） | **16 个放置点全部一致，0 个读到别的内存** |

## 一·二、画面/正确性验证（2026-11-27 18:58）

**抓帧对比不是好判据**：错堆也能渲染出"看起来正常"的画面。**决定性判据是别名**——
卡通过 placed buffer 读到的字节，是否等于标题在那个地址的字节。

`VICTORY_INPLACE_VERIFY=1`：放置后（采样之前）用 `Rig::fetch` 从卡上拷回 64 KiB，
与 `std::slice::from_raw_parts(at, 64 KiB)` 逐字节比较。第一个 8 个放置点 + 之后每 256 个抽查一个。

```
in place, the card's bytes against the title's (VICTORY_INPLACE_VERIFY=1):
    16 placements checked, 0 of them another memory
```

**⇒ 别名是真的。** 再叠加 §二·二 那个补丁（导入失败即硬失败），"静默给了一块别的内存"这条
现在既不可能发生、也会被抓到。

**仍未做**：`VICTORY_CAPTURE` 抓 PNG 看画面本身（世界、阴影、纹理）。别名对了不代表
每一处放置的范围都对，但那属于 §八 的多段 buffer 工作。


---

## 二、★ vkd3d 的 bug：导入的 host 指针被立刻解除映射

**症状（探针 `VICTORY_INPLACE_PROBE=1`，vkd3d 路线）**
```
a section made committed (OpenExistingHeapFromFileMapping): ok
  the GPU reads the view's bytes false
  the CPU reads through the view what the GPU wrote false
VERDICT: the page pool's section in place: reads false, writes false
```
而且 **3 秒后设备被移除**（`0x887A0005` / `VK_ERROR_DEVICE_LOST`）。

**根因**：`libs/vkd3d/device.c` 的 `d3d12_device_OpenExistingHeapFromFileMapping`
`MapViewOfFile` 整段 → `OpenExistingHeapFromAddress` → **立刻 `UnmapViewOfFile(addr)`**。
而 `vkd3d_import_host_memory` 拿这个指针去 `vkAllocateMemory(VkImportMemoryHostPointerInfoEXT)`，
**指针在返回前就没了**。对照：私有内存那条路（指针一直活着）探针是 `true`。

**修法（三处，我们自己的 vkd3d）**
1. `vkd3d_private.h`：`struct d3d12_heap` 加 `void *host_mapping;`
2. `device.c`：直接 `MapViewOfFile` + `VirtualQuery` 取 `RegionSize` + `d3d12_heap_create(device, &desc, addr, &object)`，
   把 `addr` 存进 `object->host_mapping`，**不解除映射**
3. `heap.c` `d3d12_heap_destroy`：`vkd3d_free_memory` 之后 `UnmapViewOfFile(heap->host_mapping)`

**修完**
```
VERDICT: the page pool's section in place: reads true, writes true, whatever the views do true
```
跑满 30 秒不崩。成本：64 MB committed section 打开 16.7 ms，工作集只 +70 MB。

## 二·二、第二个 vkd3d 补丁：导入失败不许静默降级

`memory.c` `vkd3d_import_host_memory` 原来导入失败会**静默回退**成普通 host-visible 分配
（注释说 "generally the app will access the memory through the main host pointer, so it's fine"）——
那一回退**不别名**，画面会静默错。改成失败即返回错误（除非显式设 `use_host_import_fallback`）。
这样 victory 会退回拷贝，而不是给错误字节。

---

## 三、victory 侧：分段 SEC_COMMIT section

`XMemAllocatePhysicalPages`（`xmem.rs`）加 `VICTORY_SECTION_CHUNK_MB`（0 = 关，保持原来的单段 `SEC_RESERVE`）。

- 打开时每段 `chunk` 字节、**`SEC_COMMIT`** 建，逐段 `CreateFileMappingW`；
- **全部建成功后才**逐段 `victory_gpu::title_memory_section(handle, bytes, true)`（免得失败留脏登记）；
- 页号仍按 `FRAMES=16` 步进连续递增（`slice_at(per, index)`），标题侧完全透明；
- 单测 `chunked_sections_keep_pages_consecutive_inside_one`。

**为什么必须分段**：整段 6.1 GiB `SEC_COMMIT` 在第二刀实测 84–90 秒崩 `0x8007000E`；
分段后每段 256 MiB，峰值降下来，不再崩。

## 三·二、victory 侧：`VICTORY_INPLACE_SECTION`

`inplace::place_for` 现在吃页池：
- `section_run(start, len)`：从**含 `start` 的那个 view** 出发（不是从 `start` 在地址空间向下取整！见 §四），
  在**section 空间**对齐到 64 KiB 行，得到 `(section, off, at, bytes)`；
- 逐页校验：该页要么是**同一 section、同样偏移**的 view，要么**根本没映射**（`VirtualQuery` 不是 `MEM_COMMIT`）——
  空洞页不是拒绝理由，因为 heap 就是整段已提交 section，读出来本来就是零；
- `place_section()`：`OpenExistingHeapFromFileMapping` 开 heap（**一个 section 一个 heap，缓存**），
  `CreatePlacedResource` 在 `off` 处放 buffer；
- `section_heap()` 里 `DuplicateHandle` 一份 section 句柄**永不关闭**——防止标题释放 section 时抽走还在被读的内存。

---

## 四、踩过的坑（重要，别再犯）

### ① 锚点取错：从地址空间向下取整 → `0 pages walked`

第一版 `section_run` 用 `at = start & !(K64-1)` 去找 view，再回头算偏移。
**窗口的 `start` 可能落在某个 64 KiB 行的中间**，向下取整后 `at` 落在那个 view **之前**，
于是 `range(..=at).next_back()` 找到的是**更早的、已经结束的 view** ⇒ 直接返回 None。
诊断结果：`3489 the nearest view ended before it, 0 pages walked`。

**修**：锚点从 `start` 本身取 view，再在 section 空间里对齐。
修完：`13,076 → 17,279 pages walked`，就地窗口 820 MB。

### ② 计数只有次数没有字节 → 排序错了优先级

`WHY` 只数次数时，"holes" 看着只是 400 多次；加了 `WHY_BYTES` 才知道**是 1.4–1.8 GB**，
是最大的一块。**先量字节再排优先级。**

### ③ PowerShell 的 `play_correct.bat` 不走看门狗

`play_correct.bat` 直接 `target\release\victory.exe run ... --execute`，**不经过 `run_guarded.ps1`**，
传进去的秒数被忽略，跑飞了 5 分钟、10.94 GB。**跑局一律走 `run_guarded.ps1`。**

### ④ `.bat` 是 LF 结尾 → cmd 解析炸

`'ard's' is not recognized…`、`%REPO%` 展开失败。五个 `play_*.bat` 已全部转 CRLF。

---

## 五、多趟实测数字（同一 build，`CHUNK_MB=256 INPLACE=2 INPLACE_SECTION=1 INPLACE_MB=8192`）

### 五·一、⚠️ 「同一 build 开关对照 5.1 GB」——**这个结论不成立，已撤回**

一度写进本节的说法是：开关全关 22.36 GB、全开 17.23 GB，差 5.1 GB。
**那是错的**，错在拿两趟不同进度的跑局对比：

| 趟 | 开关 | 峰值 private | **最高 draws** | 到过哪里 |
|---|---|---|---|---|
| run 194807 | 全关 | 22.36 GB | **12** | 全程菜单，**从未进世界** |
| run 193442 | 全开 150 s | 17.23 GB | — | 菜单 + 开头演职人员表 |
| run 195949 | 全开 300 s | **21.63 GB** | **3,626** | 进世界了 |

**关键在最后一列**：关着的那趟一直停在菜单（draws 6–12），全开那趟 193 s 进了世界
（draws 3,626）。**菜单态和省了 5 GB 不是一回事，是两种工作负载。**

同一时间窗（60–130 s）看似差 10 GB，也是因为进度不同（OFF 已经在爬加载内存，
ON 还在菜单）。**没有「两边都在世界」的对照，就不能声称省了多少。**

**⇒ 本节原先的数字全部作废。** 正确的做法见 §五·三。

### 五·二、早期几趟（供参考，混了 build 差异）

| 趟 | 时长 | private 峰值 | 就地窗口 | host copies |
|---|---|---|---|---|
| 旧基线（无 inplace） | 167 s | 19.47–20.3 GB | 4 MB | 3,428 MB |
| run 174000 | 167 s | 18.89 GB | 808 MB | 2,857 MB |
| run 182548 | 99 s | 18.79 GB | 832 MB | — |
| run 184953 | 149 s | 17.23 GB | 820 MB | 2,888 MB |
| run 193442（含抓帧） | 148 s | **17.23 GB** | 840 MB | 2,860 MB |

**注意**：这些趟的 `min free phys` 与标题自身驻留波动很大（10.2–14.0 GB），
**单趟绝对值不可直接相比，要看 §五·一 那种同 build 对照。**

---

## 五·三、★ 比较内存的正确方法（这几轮吃过亏，写死）

**内存数字只在「同一进度」下可比。** 菜单态约 9–12 GB，世界态 17–21 GB，
差的那 8–9 GB 是加载，不是镜像。

判据按顺序取：

1. **draws 数** —— 菜单 3–12，世界 3,000–10,000。**draws 不同，别比内存。**
2. **两趟都要到世界**（draws ≥ 1,000）才能比世界段 private 峰值。
3. 抓帧文件大小当辅助：`6 KB` 纯色/黑、`<100 KB` 早期、`0.2–0.6 MB` 加载图/演职人员表、
   `1–2 MB` 世界、`4 MB` 菜单拼图。
4. **一趟跑局里 private 会一直长到它自己的稳态**，所以 150 s 的峰值和 300 s 的峰值
   不是同一个量；**要么固定时长，要么比稳态平台值。**

**已犯过的错**：拿「150 s 菜单态」去比「300 s 世界态」，得出「省 5.1 GB」的结论。
差的是 8–9 GB 的加载量，不是镜像。

### 五·四、★ 世界态的真实账（run 195949，300 s，进世界）

```
private 峰值            21.63 GB（世界段稳态 20.8–21.5 GB）
  ├─ 标题自己           13.13 GB
  └─ 层镜像              8.24 GB
       ├─ host textures  5,045 MB   ← 比菜单态涨了 600 MB
       ├─ host copies    3,141 MB   ← 比菜单态涨了 280 MB
       └─ staging           57 MB
就地（世界段）: 90 windows / 424 MB（菜单态是 171 / 840 MB）
```

**⇒ 两个必须说清的事实：**

1. **世界态的就地覆盖比菜单态更差**（424 MB vs 840 MB）。世界段的窗口更分散，
   holes 更多 —— 也就是说**就地化真正最需要它的地方，恰恰是它最弱的地方**。
2. **世界态层镜像 8.24 GB，比最早记录的 7.1 GB 还高**（纹理和副本都随场景增长）。

**⇒ 「就地化把内存压到 17.2 GB」只在菜单/加载段成立。进世界后是 20.8–21.6 GB，
相对旧基线（同样进世界时 20.1–20.3 GB）**没有确定的净收益**。**

**这是一条负面结论，但它是对的**：之前所有「省了 X GB」的说法都建立在菜单态对比上。

---

## 六、剩下的拒绝（用字节排序）

| 原因 | 次数 | 字节 |
|---|---|---|
| 一个 view，但有空洞（holes） | 362 | **1,452 MB** |
| 非私有整段提交 | 121 | 484 MB |
| view 分散（scattered） | 11 | 52 MB |
| 跨 section 末尾 | 13 | — |
| 被 host 拒绝 / 超预算 | 0 | 0 |

**holes 的真实原因是页分散**：逐页校验停在 `360 a view of a section` ——
那一页属于**另一个 section**（或同一 section 的不同偏移）。

### 六·一、❌ 多段 placed buffer：设计上不成立（想清楚才动手）

原本的判断是「让 `Shadow` 持多个 buffer 段就能吃下这 1.4 GB」。**查完绑定点，这条路是错的**：

- `Shadow::gpu(address) = self.gpu + (address - self.start)` —— 一个地址**只对应一个 GPU VA**；
- `draw.rs` 里顶点/索引/常量/描述符绑定拿的是**一个 `BufferLocation` + 一段长度**
  （638、1047、1065、1374、1405、1479、2336 等）。

⇒ 一个标题区间如果跨两个 section，GPU 地址就不连续，**单个 buffer 表达不了**；
而绑定点没法把一个 draw 的顶点缓冲拆成两段。**所以多段放置对跨洞区间根本不成立。**

### 六·二、❌ 分页 bump 分配器也救不了 holes（实测，假设被推翻）

**假设**：`left.min(chunk)` 让**一次单页分配**就占掉一个 64 KiB section，
所以 4 MiB 窗口（64 页）必然落在 64 个 section 里 —— 是**我们自己造成的分散**。
若把页从「按 chunk 切、页序连续」的 section 里 bump 分配出去，窗口应该能落进一个 section。

**改法**：`xmem.rs` 加 `Pool`/`take_page()`，页从 `chunk` 大小的 section 里一页一页发出，
直到发满才开下一段（`VICTORY_SECTION_CHUNK_MB` 打开时生效）。单测
`the_pool_keeps_pages_consecutive_inside_one_section` 钉住这个不变量。

**实测（run 20261127-190810，同配置 160 s）**：

| 指标 | 改前（run 184953） | 改后（run 190810） |
|---|---|---|
| holes | 362 / 1,452 MB | **364 / 1,468 MB**（没动） |
| scattered | 11 / 52 MB | **2 / 4 MB**（好转） |
| 就地窗口 | 166 / 820 MB | 179 / **884 MB** |
| host copies | 2,888 MB | 2,843 MB |
| private | 17.23 GB | 17.25 GB |

**⇒ 假设被推翻：holes 不是分配粒度造成的。** bump 分配器只让 section 数变少、
scattered 变小，窗口平均覆盖没有改善。

**真正的原因**：窗口底下那 64 页是标题在**不同时刻**分配的，中间夹着成千上万次别的分配，
所以它们本来就分散在不同的 section 里。**只要「窗口」这个概念存在，「一窗一 section」
就得由分配器事先知道窗口位置——它不知道。**

**保留这个改动**（无害且把一个指标改好了：scattered 52 → 4 MB、section 数大减），
但**不再指望它解决 holes**。

---

### 六·三、❌ 替标题提交保留页：省了拷贝，但把进程打死（实测，默认关）

`private_whole` 的 128 次拒绝（512 MB）**全部是 `not committed`** —— 标题已经
`MEM_RESERVE` 但还没 `MEM_COMMIT`。既然 heap 只吃已提交页，那就替它提交：
`VICTORY_INPLACE_COMMIT_MB=<上限>`（默认 0 = 关），在 `place_part` 失败时
`VirtualAlloc(MEM_COMMIT, PAGE_READWRITE)` 再放一次。

**同一 build、同一配置，只改这一个变量（各一趟）**：

| | commit 关（run 192721） | commit 开 512 MB（run 192413） |
|---|---|---|
| 就地窗口 | 174 / 864 MB | 214 / **1,088 MB** |
| host copies | 3,028 MB | **2,681 MB** |
| private | 17,971 MB | 19,044 MB |
| 死在 | 105 s | **90 s** |
| 死时 disk | 6% | **253%**（页错误风暴） |
| 故障数 | 0 | 0 |

**⇒ 只换来约 350 MB 的 host copies，却多花 512 MB+ 的提交量，进程提前 15 秒被打死。**
提交预算本来就是这条跑局的瓶颈（`available` 一路掉到 1.5 GB），拿它换拷贝是亏的。

**默认关，留作记录。** 真要再往这个方向走，前提是先腾出提交预算
（比如把 `VICTORY_SECTION_CHUNK_MB` 调小、或让标题的页池按需分段提交）。

---

## 七、开关一览（新增）

| 开关 | 默认 | 作用 |
|---|---|---|
| `VICTORY_SECTION_CHUNK_MB` | 0（关） | 页池切成这么多 MiB 一段，每段 `SEC_COMMIT`（就地化的前提） |
| `VICTORY_INPLACE_SECTION` | 0（关） | 允许把页池里的窗口/buffer 就地放置 |
| `VICTORY_INPLACE_WHY` | 0（关） | 打印每类拒绝的次数**和字节**，以及逐页停在哪 |
| `VICTORY_INPLACE_VERIFY` | 0（关） | 放置后从卡上拷回 64 KiB 与标题内存逐字节比对（别名验证） |
| `VICTORY_INPLACE_COMMIT_MB` | 0（关） | 替标题提交最多这么多 MB 的保留页以便就地放置；**实测亏本**，见 §六·三 |
| `VICTORY_INPLACE` / `VICTORY_INPLACE_MB` | 0 / 4096 | 原有：就地化级别、总量上限 |

---

## 八、下一步（按收益）

1. **多段 placed buffer**（`Shadow` 持段列表）→ 吃 holes 那 1.4 GB。
2. **渲染目标挤进显存**：`targets_census` 实测 498 个 / 2,326 MB 渲染目标副本**零死重**，
   全部活在系统内存；显存 budget 7,127 MB / 已用 5,706 MB，只剩 ~1.4 GB 可挪。
3. **画面验证**（`VICTORY_CAPTURE` 抓帧对比）——就地化改的是 GPU 直接读写的内存，
   任何一段放错都会静默出错误画面，**这条必须先做再谈收益**。

**到不了 13–14 GB 的硬理由**：标题自己 10.2–12.4 GB（= Xbox 13.5 GB 预算）+ 渲染目标副本 2.3 GB（不可重建、
不可就地：`CrossAdapterRowMajorTextureSupported` 在 vkd3d **和微软 D3D12 上都是 false**）。
下限约 14.5–15 GB。

### 八·一、显存已经饱和 —— 镜像搬不进 VRAM（实测）

想「把 2.3 GB 渲染目标副本挪进显存」这条，实测没有余量：

```
timeline 110 s:  vram 591        ← 剩 591 MB
budget 7,127 MB / in use 5,706 MB
```

运行时显存只剩 **591 MB**。不是我们没给预算，是 **8 GB 的卡真的装不下**
（host textures 4.42 GB + 渲染目标都要显存，装不下的那部分才溢出到系统内存）。

**⇒ 那 2.84 GB host copies + 溢出的 host textures 里，有相当一部分是"显存不够"的结果，
不是"架构画蛇添足"。换一张 12–16 GB 的卡，这层镜像会自动小很多。**

### 八·二、当前下限（本机）

```
标题自己        10.19 GB   ← 动不了
host textures    4.42 GB   ← 纹理无法就地（能力位 false），显存装不下 → 溢出到内存
host copies      2.84 GB   ← 已就地 0.88 GB，其余 holes/scattered 结构性不可放
staging          0.03 GB
------------------------
实测           17.25–17.48 GB（基线 20.1–20.3）
理论下限        ≈ 14.6 GB（host copies 全消掉也不到 13–14）
```

---

## 九、★ 看门狗被我自己配废过一次（机器黑屏重启，2026-11-27 20:38）

**症状**：跑局到 22.84 GB private 时整机黑屏，需要硬重启。

**我的配置错误（两处，都写死了）**：

1. `-GraceSeconds 300` 而总时长也是 300 秒 ⇒ **整趟都在宽限期内**，
   常规下限（`MinFreePhysGB`）从头到尾没生效；而宽限期里
   **commit 底线也被 `-not $inGrace` 一起关掉了**，只剩 `available<=1.5GB` 一道。
2. `MaxPrivateGB = 26`（默认值）在 31.59 GB 的机器上是 **83%** —— 这个数字拦不住任何东西。

**改了什么**：

| 位置 | 改法 |
|---|---|
| `run_guarded.ps1` `$MaxPrivateGB` 默认 | 26 → **14**（约物理内存一半） |
| `run_guarded.ps1` commit 底线 | 宽限期内**也生效**；只有显式 `-TrustGrace` 才放开 |
| `play_vkd3d.bat` | `-GraceSeconds 180 -GraceFloorGB 2.5 -MinFreePhysGB 3.5 -MaxPrivateGB 17`；按键改 `-KeyAt 75 -KeyCount 1`（抓帧证明菜单在 71 s，多按会把 START 抵消成暂停） |

**演练验证（不跑游戏，把上限设成 0.5 GB）**：
```
guard: phys>=3.5 GB  commit>=8 GB  vram>=128 MB  private<=0.5 GB
[!] stopping the title: private>=0.5GB
peak private 5.2 GB at 1s | min free phys 18.21 GB   ← 1 秒即拦，进程清零
```

**教训**：**宽限期不是"关掉看门狗"**。它只该放宽物理内存的那一道，
不该把 commit 和私有上限一起放掉。另外**默认值要按机器算**，不能照抄 26。
---

## 十、swizzle 路线的离线验证（2026-11-27 夜，全部不进游戏）

用户要求「先在外面验算，不进游戏」，本节全部是离线测试。

### 十·一、三阶段验证全部通过

| 阶段 | 测试 | 结果 |
|---|---|---|
| ① 偏移可纯位运算复算 | `the_swizzle_is_bit_folds_not_a_table_a_shader_cannot_read` | 20,000+ texel、6 种布局一致 |
| ② tile↔detile 往返 | `addresses_are_a_bijection_and_copies_round_trip`（原有） | 通过 |
| ③ shader 式取址 == detile 产出 | `a_shader_gathers_the_same_texels_detile_produces` | 5 种布局 × 各 mip 逐 texel 一致 |

**新增正式 API（不是测试代码）**：
- `Layout::axes_bits()` —— 三轴「地址位列表」；
- `Layout::offset_from_bits(mip,x,y,z)` —— 不查表、纯位折叠的字节偏移，GPU 侧的对照基准。

### 十·二、★ HLSL 与 Rust 算出同一批地址（真 GPU 上验的）

`a_shader_folds_the_same_addresses_as_the_reference`：在 **WARP 软件适配器**上编译并派发
compute shader，把位位置**作为字面量写进 HLSL**（`(((x >> i) & 1u) << k)`），
每个 texel 输出一个地址，与 `offset_from_bits()` 全量比对。

```
SW_4KB_S / SW_64KB_D / SW_256B_S 三种布局，32×32，1024 个 texel 全部一致  → 通过
```

⇒ **这套位折叠是可移植到 HLSL 的**，这是「GPU 自己算 Xbox swizzle」的最后一环离线证据。

**踩坑记录**：`[RootSignature]` 里带 `RootConstants(...)` 在这台 WARP 上
`CreateRootSignature` 返回 `0x80004005`，两种写法都失败；改成**把常量直接内联成 HLSL 字面量**、
只留一个 `UAV(u0)` 就通过了（与原有 `Rig::shade` 的绑定方式一致）。

### 十·三、⚠️ 测试套件本身有偶发失败（不是本轮引入）

整套 `cargo test -p victory-gpu --lib` 并行跑，约 1/5 概率挂一个测试，**且会漂移**：
`watch::written_pages_are_reported_to_every_asker`（`before.is_empty()`）、
`inplace::warp_a_title_buffer_in_place_shows_its_bytes_at_its_offset`（`VirtualFree(MEM_DECOMMIT)` 返回 0）、
`indirect::warp_budget_saturates...`。

- **加跨模块锁 `crate::test_lock::memory()` 后，频率从 5 挂 4 降到 5 挂 1**（保留）；
- **串行 `--test-threads=1` 仍会失败**，所以不是测试间争用；
- 我曾把 `before.is_empty()` 改成"读两次后为空"，**这是我的错**——`GetWriteWatch` 是进程级的，
  其它线程随时写内存，该前提同样不成立；已撤回。
- 单独跑任一测试 6 次均通过。

**⇒ 结论：这是既有基础设施噪声，与本轮改动无关。但必须记住——**
**「绿灯」不能当作强证据，判断要看具体测试名与断言，必要时单跑。**
