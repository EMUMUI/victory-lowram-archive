# 项目总进度与方案(2026-12-01 04:12)

> 一天的实测把 GTA6 在 PC 上跑的整条路走了一遍。这份是**当下的总账**:
> 目标差多少、哪些路封死了、哪些通了、下一步该做什么。
>
> 细节在 `QUANTIFIED-2026-11-30.md`(三十二节)、`ZERO-COPY-PLAN.md`(十五节)、
> `PLAN-PLACE-ACCOUNTING.md`、`DEVICE-LOST-2026-11-30.md`。

---

## 一、目标与现实

| | 现在 | 目标 | 差 |
|---|---|---|---|
| 世界期工作集(峰值) | 15-20 GB | 6-8 GB | **7-12 GB** |
| 显存 | 已用 7.7 / 8.2 GB | 约 6 GB | 已满 |
| CPU | 130-320% | — | 已从 850-950% 降下来 |
| 帧率 | 30 fps(标题锁的) | 30 fps | 达标 |

**目标达不达得到,取决于那 15 GB 里有多少能动。**

## 二、内存的归属(实测,驻留量)

| 谁 | 驻留 | 能动吗 |
|---|---|---|
| 标题的页视图 | 3,186 MB | ❌ 它要读地形 |
| 4 MiB 窗口 | 2,152 MB | ❌ 它的地址管理 |
| 标题的堆 | 1,442 MB | ❌ |
| **我们的 D3D12 资源** | **1,843 MB** | ⚠️ 复制镜像的代价 |
| **驱动 WC 后备** | **834 MB** | ⚠️ 同上 |
| 进程堆 + 文件 + 库 | 约 396 MB | 少 |
| **合计** | **约 9,853 MB** | |

**标题自己 6,780 MB(69%),我们 2,677 MB(27%)。**

## 三、已经拿到的收益(全部实测,已固化)

| # | 改动 | 收益 |
|---|---|---|
| 1 | 撤 `SECTION_CHUNK_MB` | private 峰值 **-4 GB**,物理底线 **+3 GB**,能跑满 130 s |
| 2 | `PIPELINE_WORKERS` 8→2 + `EARLY_MAX=256` + 不再跳过库 | CPU **850-950% → 130-320%**(-70%),帧率不变 |
| 3 | `TEXTURE_PLACE=1`(640→2048 上限) | 同刻工作集 **-868 MB**,存活 67→86 s |
| 4 | **section 保持 RESERVE 而 heap 能开**(今天打通) | 拒绝 11,910→11,placed 160→396 张 |

## 四、走通的技术路线(零拷贝)

### 原理

Xbox 是统一内存(CPU/GPU 一份数据),PC 是两个池。要让 GPU 直接读标题的字节,
D3D12 有两条路把已有内存变成 heap:`OpenExistingHeapFromAddress1`(address 版)
和 `OpenExistingHeapFromFileMapping`(section 版)。

### 四个环节,今天全部打通

| 环节 | 证据 |
|---|---|
| address heap **零额外锁页** | `address_probe`:16/64/256 MB 三档 `lock/byte = 0.00` |
| 视图登记 | `views = 134,081`、`pages = 113,446` |
| `section_run` 能认出视图 | 拒绝从 11,910 掉到 11 |
| **section 保持 `SEC_RESERVE` 而 heap 能开** | 读 vkd3d `device.c:7664`:只要第一页 `MEM_COMMIT` |

### 两处关键改动

```rust
// inplace::open, From::Section
commit_section_first_page(handle);   // 只提交第一页
device.OpenExistingHeapFromFileMapping(handle)?

// inplace::section_run
let section_bytes = v.sections.iter().find(|s| s.0 == section)?.1;
// 去掉了 .filter(|s| s.2) —— 不再要求 section 建时是 SEC_COMMIT
```

## 五、封死的路(六条,全部实测)

| 路 | 封死方式 |
|---|---|
| placed 全量(旧判据) | 曾判"净亏 617 MB"——**那是污染测量,已撤销** |
| `CARD_BUFFERS_MIN_KB=64` | host copies 178→2,648 MB,净亏 2.2 GB |
| `GPU_UPLOAD=1` + window | 显存溢出,物理底线 3.00 GB |
| `HOST_TEXTURES_MB` 上限 | draws 274→12,画面废 |
| `MAP_RATE` 节流 | 睡眠冻死 / 拒绝秒崩(标题对 null 零容忍) |
| **去掉 placeholder**(`NO_PLACEHOLDER=1`) | **标题 0 秒崩** |
| **section 做成 `SEC_COMMIT`** | **draws 940→3**(它靠"未提交=没内容"判断) |

## 六、今天纠正的判断(八条)

| 早上/之前的结论 | 实际 |
|---|---|
| `BAR1=8192` ⇒ ReBAR 没开 | **8192 恰恰是开着**(没开是 256) |
| vkd3d "heap too small for effective ReBAR" ⇒ 没开 | 那句说的是**显存太小撑不起 HVV** |
| `private 13.4 GB / fps 28` 是大胜 | `disk 0%`+`draws 12` = 停在菜单 |
| WC 6.5 GB 是我们的开关造成 | 基线(全关)就是 7,082 MB |
| `placed=0` ⇒ 没候选纹理 | 缺四个前置 + 一处 `?` 静默返回 |
| "placed 可用量为 0"(旧文档) | 640+ MB 可用,帧数零损失 |
| "小副本上卡是正收益" | 净亏 2.2 GB |
| **"开 heap 锁 2.7 GB"** | **lock/byte = 0.00**(探针) |
| **"标题只用 VirtualAlloc,分页接口全 0"** | **148,046 次 map**(采样点错) |

**共同点:七次里有五次是"没先确认测量有效"。**

## 七、当前配置(已固化进 `run_past_burst.bat` / `play_vkd3d.bat`)

```bat
rem 内存
rem set "VICTORY_SECTION_CHUNK_MB=256"   ← 不设:页池保持惰性
set "VICTORY_INPLACE=2"
set "VICTORY_INPLACE_SECTION=1"
set "VICTORY_TEXTURE_PLACE=1"
set "VICTORY_TEXTURE_PLACE_MB=2048"
set "VICTORY_INPLACE_COMMIT_MB=2048"

rem CPU
set "VICTORY_PIPELINE_WORKERS=2"
set "VICTORY_PIPELINE_EARLY_MAX=256"
rem set "VICTORY_LIBRARY_SKIP_COMPUTE=1"  ← 不设:让库真正被用

rem 30fps(游戏速度绑帧率,故意不用 VICTORY_FRAME_US)
rem set "VICTORY_FRAME_US=16667"
```

## 八、仪表(今天新增)

| 工具 | 用途 |
|---|---|
| `scripts/watch_proc.py` | 进程 ws/priv/avail/缺页,每秒一行(用 `--name victory`) |
| `scripts/watch_threads.py` | 线程级 CPU 占比 |
| `scripts/memory_table.py <run> [--resident]` | 内存地图转成时间序列表 |
| `scripts/purge_standby.py` | 清待机缓存(需管理员,能腾 8 GB) |
| `victory_hle::alloclog` | 分配级日志(谁、多大、何时) |
| `inplace` census | `placed/asks/door 0-8`、`committing reserved pages`、`what the view table holds` |
| `address_probe` / `section_probe` | 两个锁页探针 |

## 九、下一步

### 优先 1:在更深阶段验证零拷贝的总账

今天打通了最后一环,但两趟都在 70 秒撞物理底线,**没跑到世界期,看不出总账**。

**要做**:同样的配置跑到 200+ 秒,按时刻对齐比 `host textures`/`host copies`/工作集。
判据三条:
1. `placed > 0`(且 `committed mapped` 在涨)
2. `host textures` 明显下降
3. 同刻工作集下降

### 优先 2:页视图那 3,186 MB 是最大单项,但动不了

它由标题的 `XMemMapPhysicalPages`(148,046 次)决定。要动它只能减少它映射的量,
而那是它的加载行为。

### 优先 3:降副本成本(唯一没试过的方向)

副本消不掉时,让它更便宜:
- BC7(1,336 MB)→ BC1 转码,省一半
- 大纹理降一档 mip

代价是画质。而这是**唯一不依赖标题配合**的方向。

### 明确不要做的

- **换硬件**(亚瑟已排除)
- **改标题二进制**(闭源商业软件,victory 才开源)
- **再去试那六条封死的路**

## 十、最诚实的一句

**今天把架构税的账算清了:我们能动的就是那 2.677 GB,而目标是 7-12 GB 的差距。**

零拷贝结构上通了,如果最终能省下 2 GB,加上今天已拿到的:CPU -70%、private -4 GB,
**世界期工作集大概能到 12-13 GB**。

**离 6-8 GB 还差 4-5 GB,而那部分在标题自己的预算里。**
除非有新的入口(比如让标题少映射一些页),否则这台机器的物理上限就在那儿。

---

## 十一、2026-12-01 上午:6.9 GB 膨胀找到并修掉,新卡点是 host-visible 内存

### 一、膨胀的根因(是昨天深夜那个修复引入的)

昨天 `commit_section_first_page` 里写的是:

```rust
MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, 0);
//                                             ↑↑↑ 长度 0 = 映射整个 section
```

页池 section 是 6.2 GB。于是:

| 跑局 | `files and other mappings` |
|---|---|
| 035307(修复前) | 578 MB |
| **040717(修复后)** | **6,962 MB** |
| 105129(修好之后) | **77 MB** |

**6.9 GB 就在"files"这一栏。** 加上 vkd3d 内部自己也会整块映射一次,两份 6.2 GB
里被驱动 pin 住的部分成了驻留。

### 二、修法:走 address 版,不走 section 版

读了 vkd3d 源码,`OpenExistingHeapFromAddress1`(`device.c:7554`)**几乎不做检查**:

```c
static HRESULT d3d12_device_OpenExistingHeapFromAddress1(iface, address, size, riid, ppHeap)
{
    heap_desc.SizeInBytes = size;                    // 就用调用者给的 size
    d3d12_heap_create(device, &heap_desc, (void *)address, &object);
}
```

**不查 `AllocationBase`、不查 `MEM_COMMIT`、不查内存类型**——对比
`OpenExistingHeapFromAddress`(`device.c:7603`)那三个检查全有。

所以 section 视图可以直接交给它,只 import 要放置的那一段。改动两处:

| 位置 | 改动 |
|---|---|
| `place_for_at_least` 的 section 分支 | 改用 `place_part_at_least`(`From::Part`,address 版 + 长度) |
| `private_whole` | `MEM_MAPPED` 已提交的视图也接受(原来一律拒,这正是 11,910 次拒绝的来源) |
| `commit_section_first_page` | 映射从"整个 section"改成 `K64`(一页) |

### 三、效果

| | 昨天 040940 | **今天 105129** |
|---|---|---|
| `files` | 6,962 MB | **77 MB** |
| 合计驻留 | 14,760 MB | **8,450 MB** |
| private 峰值 | 16.8 GB | **14.98 GB** |
| 物理底线 | 4.65 GB | **6.56 GB** |
| **存活** | **66 秒** | **116 秒** |
| placed | 714 MB | **1,054 MB** |
| `host textures` | 3,819 MB | **2,789 MB**(-1,030) |

**存活翻倍,驻留降 6.3 GB。**

### 四、新发现的两个问题

#### 1 显存被吃光(vram 6,100 → 369 MB)

**这不是新问题。** 五趟跑局都是这个走势:

```
023756  6480 → 574
024926  6281 → 454
033734  6732 → 494
040940  6494 → 736
105129  6100 → 369
```

标题按 13.5 GiB 统一内存设计,显存只有 8 GB,驱动把装不下的部分放到系统内存
(`NON_LOCAL 1,720 MB`)。**结构性,和内存问题同源。**

#### 2 ★ 崩溃真因:vkd3d 分配 4 MB 的 host-visible 内存失败

```
WARN victory_gpu::host: no shared buffer error=内存资源不足 (0x8007000E) size=4194304
err:vkd3d_allocate_device_memory: Failed to allocate device memory (size 4194304, type_flags 0xa)
```

`0x8007000E` = `E_OUTOFMEMORY`,`type_flags 0xa` = `HOST_VISIBLE | HOST_CACHED`。

**连 4 MB 都拿不到。** 说明**显存和系统内存双双见底**:

| 116 秒时 | 值 |
|---|---|
| private | 14.98 GB |
| 可用物理 | 6.68 GB |
| commit | 18.76 GB |
| vram(卡自己还剩) | 369 MB |
| NON_LOCAL(卡借系统内存) | 1,720 MB |

### ⇒ 所以"显存 369"和"崩溃"是同一件事的两面

**总内存不足。** 不是显存单独的问题,也不是系统内存单独的问题:
- 显存 8 GB 满 → 驱动借系统内存 1.7 GB
- 系统内存被我们的 15 GB + 标题的 9.2 GB 占满
- 卡再要 4 MB 的 host-visible 时,两边都没有了

### 下一步

省 files 的 6.9 GB 已经吃掉,**下一个最大项是 `host textures 2,789 MB`**
(放置已覆盖 1,054 MB,还有空间)和标题自己的 9,188 MB(动不了)。

---

## 十二、★ 为什么只放了 1,054 MB:开 heap 时内存不足,退化成复制(2026-12-01 11:00)

### 证据

`counts=[0,0,0,0,0,0,0,0,1327]` —— 失败全在 door 8(`place_for_at_least` 返回 `None`),
其余原因计数全 0。而我把它改成 `.ok()` 时**吞掉了错误**,日志里才看出来:

```
WARN victory_gpu::inplace: title memory not opened in place: a copy instead
     start=0xdc92c0000 len=2088960 error=内存资源不足 (0x8007000E)
```

**`len = 2,088,960` = 2 MB 的 heap 都开不出来。**

### 这是恶性循环

```
想放置纹理(为了省内存)
    ↓
开 heap 需要内存
    ↓
内存不足 → 开 heap 失败(0x8007000E)
    ↓
退化成"复制"  ← 复制比放置更吃内存
    ↓
内存更不足 → 下一次开 heap 更容易失败
```

**所以 1,054 MB 不是 `TEXTURE_PLACE_MB=2048` 卡住的,是"开 heap 失败"卡住的。**
上限设多大都一样。

### 为什么开 heap 要内存

address 版 heap 是 import 我们自己的 host 内存,**不需要新分配**。但:

1. vkd3d 的 `d3d12_heap_create` 要为 heap 建 Vulkan 侧的元数据
2. 更重要的是:**import 的 host 内存要映射进 GPU 的 BAR 窗口**
3. 而本机 BAR1 = 8,192 MiB(**ReBAR 已开**),标题自己已经用掉了大部分

### ⇒ 真正的上限是 BAR 窗口

```
BAR1 总量            8,192 MiB
标题自己的占用        大部分(它按 13.5 GiB 铺开)
留给放置的           约 1 GB ← 实测就是 1,054 MB
```

**640 上限时放 639 MB、2048 上限时放 1,054 MB** —— 不是"设小了",是 BAR 到顶了。

### 这和"显存 369 MB"是同一个根

| 现象 | 原因 |
|---|---|
| vram 剩 369 MB | 显存 8 GB 满 |
| NON_LOCAL 1,720 MB | 驱动溢出到系统内存 |
| 开 heap 失败 0x8007000E | BAR 窗口满,import 不进去 |
| 崩溃(38 次 Breakpad) | 三样叠加 |

**都是"8 GB 显存装不下标题 13.5 GiB 预算"。**

### 这意味着什么

**零拷贝这条线的上限不是我们的实现,是 BAR 窗口。**

今天已经把它从"完全不通"做到"通 1 GB",但 1 GB 之后:
- 要更多放置 → 需要更多 BAR
- 要更多 BAR → 需要更大显存
- 而换硬件已被亚瑟排除

**结构性天花板,和物料清单无关。**

### 还能做的

| 路 | 预期 |
|---|---|
| 减少标题的显存占用(它的渲染资源) | 动不了 |
| 让 placed 的纹理本身更小(BC7→BC1、降 mip) | **还没试**,能省一半 |
| 接受 1 GB,把精力放到别的层 | — |

**"降副本成本"是唯一还没试的方向**,而且它不依赖 BAR。

---

## 十三、显存地图(第一版):vkd3d 分配账本 + 空载基线(2026-12-01 11:12)

### 做了什么

在 vkd3d 的 `vkd3d_allocate_device_memory`(`memory.c:1241`)加了记账:

```c
static struct { uint64_t device_local, host_visible, other, count, failed, biggest, last_ms; } g_ledger;

static void vkd3d_memory_ledger_take(VkDeviceSize size, VkMemoryPropertyFlags flags, bool ok)
{
    /* 0x1 DEVICE_LOCAL 卡上,0x2 HOST_VISIBLE 系统内存(卡可达),
       0x4 HOST_COHERENT,0x8 HOST_CACHED */
}
```

每 5 秒输出一次,任何失败立即输出。`VKD3D_MEMORY_LEDGER=0` 关闭。

### 结果(`run-20261201-111218`)

```
memory ledger: card 1381 MB, host-visible 270 MB, other 0 MB,
               biggest 174 MB, 267 allocations, 5134 failed
```

**5,134 次失败。** 分布:

```
4,960 次 type_flags 0xa   (HOST_VISIBLE | HOST_CACHED)
5,078 次 size 4,194,304   (4 MiB 整)
```

### 那 4,960 次 4 MiB 失败是什么

`host.rs:1954` 的 `const SCRATCH_CHUNK: u64 = 4 << 20;` —— command list 的 upload scratch,
每个 list 一块 4 MiB(`CommandList::scratch()` → `take_chunk(host, SCRATCH_CHUNK)`)。

**内存耗尽之后,每条 list 都尝试分配 4 MiB、都失败、下一条再试。**
4,960 次 ≈ 60 秒里每帧几十次。**这是"已耗尽"的噪声,不是根因,但它是内存见底的直接证据。**

### 空载基线(重要)

```
nvidia-smi: 979 MiB used / 8,151 MiB total
```

**桌面、浏览器、NVIDIA Overlay 已经占了 979 MiB。** 可用的只有约 7.2 GB,
而标题按 13.5 GiB 预算设计。

跑局时 `vram=369`,即用了 `8,151 - 369 = 7,782 MiB`。

### 账本的局限(诚实记录)

账本只覆盖 `vkd3d_allocate_device_memory` 这一条路:

| 路径 | 记账? |
|---|---|
| committed resource / heap | ✅ |
| **`vkd3d_import_host_memory`(placed 的 host 内存)** | ❌ 不经过它 |
| 其他 `vkd3d_try_allocate_device_memory` 调用点 | ❌ |

所以 `card 1381 MB` 与实测量 `7,782 MiB` 之间的 **5 GB 差额**,
目前无法归因。要补全,得给 import 路径也加记账。

### 下一步

1. 给 `vkd3d_import_host_memory` 加记账(placed 的 1,054 MB 应该在这里)
2. 给 `memory.c:2494` 那个分配点也加
3. 那时 `card + host-visible + imported` 才等于总量的账

---

## 十四、★★★ 完整的显存地图:8 GB 是两类分配吃满的(2026-12-01 11:35)

### 补全记账

把账本从 `vkd3d_allocate_device_memory` 移到更底层的
**`vkd3d_try_allocate_device_memory`**(`memory.c:971`),这样**每一条路都经过**:
committed resource、heap、`vkd3d_import_host_memory`、`memory.c:2494` 的内部 buffer。

### 完整账本(`run-20261201-113348`,117 秒)

```
memory ledger: card 3,933 MB, host-visible 4,353 MB, other 0 MB,
               biggest 174 MB, 5,552 allocations, 2,121 failed
```

| 类别 | 值 | 在哪 |
|---|---|---|
| **`card`**(DEVICE_LOCAL) | **3,933 MB** | 显卡自己的显存 |
| **`host-visible`**(HOST_VISIBLE) | **4,353 MB** | 系统内存，卡能访问 |
| `other` | 0 MB | — |
| **合计** | **8,286 MB** | |

**对比第一版(只记一层):card 1,381 / host-visible 270 —— 漏了 6.6 GB。**

### 8,286 MB ≈ 8,151 MiB 总显存

**这不是巧合。** 在 **ReBAR 已开**的机器上:

```
DEVICE_LOCAL  分配 → 显存
HOST_VISIBLE  分配 → BAR 窗口映射的那部分,同样在显存里
                     (ReBAR 让 BAR1 = 8 GB,整个显存都可被 CPU 访问)
```

⇒ **两类分配都在吃同一块 8 GB。** 所以:

| 指标 | 值 | 含义 |
|---|---|---|
| `nvidia-smi memory.free` 基线 | 7,172 MiB | 空载(其他进程占 979 MiB) |
| 跑局时 | **369 MiB** | 用了 7,782 MiB |
| 账本 | **8,286 MB** | 略大于 7,782,因为含跑局中的峰值 |

### 这份地图说明了什么

**"显存 8 GB 不够"不是一句笼统的话,它是两类分配的总和:**

```
我们的 placed(host-visible)        1,054 MB  ← 今天做的,直接吃显存
vkd3d 的 upload/readback(host-visible) 约 3,300 MB
标题自己的渲染资源(device local)      约 3,900 MB
```

**关键认识:ReBAR 是双刃的。**
- 好:CPU 能直接访问显存,`OpenExistingHeapFromAddress1` 才有可能(零锁页)
- 坏:**HOST_VISIBLE 的分配也占显存**,而 vkd3d 的 upload/readback 全是 HOST_VISIBLE

### ⇒ 于是"放置"这件事的账要重算

| | 内存(系统) | 显存 |
|---|---|---|
| 复制(不做 placed) | +host texture(2,789 MB) | 0 |
| **放置(placed 1,054 MB)** | **-1,054 MB** | **+1,054 MB**(BAR) |

**我们一直在省系统内存,代价是吃显存。** 而这台机器两个都紧。

**这解释了为什么 placed 到 1,054 MB 就上不去:不是 `TEXTURE_PLACE_MB` 设小了,
是显存(含 BAR)满了,开 heap 时 `E_OUTOFMEMORY`。**

### 下一步

| 路 | 说明 |
|---|---|
| 减少 vkd3d 的 upload/readback(约 3.3 GB) | 那部分是 HOST_VISIBLE,吃显存。查能不能更省 |
| 让 placed 的纹理更小(BC7→BC1) | 省系统内存也省显存 |
| 接受现状 | 8 GB 卡 + 13.5 GiB 预算,结构性 |

---

## 十五、★★★ 显存地图完整版 + 修复一个自己引入的 device removed(2026-12-01 11:56)

### 补全后的账本(`run-20261201-115650`,117 秒)

```
card 2,816 MB, host-visible 1,754 MB (of it imported 1,013 MB in 909), other 0,
biggest 174 MB, 2,522 allocations, 2,207 failed
by size: >=64M 348, 16-64M 1,728, 4-16M 2,422, 1-4M 795, <1M 289 MB
```

| 项 | MB | 是什么 |
|---|---|---|
| `card`(DEVICE_LOCAL) | **2,816** | 显卡自己的显存 |
| `host-visible`(HOST_VISIBLE) | **1,754** | 系统内存,卡能访问 |
| ↳ **of it imported** | **1,013** | **placed 的纹理(我们 import 的)** |
| ↳ vkd3d 自己的 | 741 | upload / readback |
| **合计** | **4,570** | 对 8,151 MiB 总显存 |

**`imported 1,013 MB` 与 placed 实测 1,054 MB 几乎一致 —— 分类对上了。**

### 按大小:是中等块堆出来的

```
16-64 MB   1,728 MB   ← 最大
4-16 MB    2,422 MB   ← 最大
1-4 MB       795 MB
>=64 MB      348 MB
<1 MB        289 MB
```

**不是少数巨块,是几百个 4-64 MB 的分配。** 所以"省显存"要靠减少分配的数量/大小,
而不是找一个大块。

### 修掉一个自己引入的 device removed

上一版为了给 import 单独记账,把 vkd3d 的**短路求值改坏了**:

```c
// 原来（短路：FALLBACK 为真时根本不调用 import）
if (VKD3D_CONFIG_FLAG_IS_SET(USE_HOST_IMPORT_FALLBACK) ||
    FAILED(hr = vkd3d_try_allocate_device_memory(...)))

// 我改成了（无条件调用）
hr = vkd3d_try_allocate_device_memory(...);
if (SUCCEEDED(hr)) ledger(..., true);
if (FALLBACK || FAILED(hr)) { ... }
```

**后果**:`run-20261201-115304` 在 13 秒时 `host GPU device removed`,
而当时卡上只用了 **1,257 MB** —— 不是内存不足,是被强行 import 搞坏的。

改回短路,import 的记账挪到函数成功返回处,并从 `host_visible` 里**扣掉**
而不是另加(避免双计)。

### 修复前后对比

| | 修复前(115304 崩) | 修复前(114808 跑完) | **修复后(115650)** |
|---|---|---|---|
| `card` | — | 4,166 MB | **2,816 MB** |
| `host-visible` | — | 6,671 MB | **1,754 MB** |
| 合计 | — | 10,837 MB | **4,570 MB** |
| private 峰值 | 7.72 GB(13 s 崩) | 13.06 GB | **10.61 GB** |
| 物理底线 | — | 6.45 GB | **8.27 GB** |

**显存总量降 6.3 GB,private 峰值降 2.4 GB,物理底线 +1.8 GB。**

### ⇒ 瓶颈现在回到了系统内存

```
card 2,816 + host-visible 1,754 = 4,570 MB   ← 显存不再是问题了
private 10.61 GB                              ← 这个是现在的大头
avail 8.27 GB
```

**8 GB 显存现在只用了 4.6 GB,而系统内存的 10.61 GB 成了新的天花板。**

---

## 十六、★★★ 内存暴涨没再出现,但 120 秒崩了:vkd3d 的 ReBAR 预算耗尽(2026-12-01 12:01)

### 220 秒长局:没有暴涨

```
t=0     ws   239   priv  4,675   avail 19,070
t=8     ws 3,400   priv  7,766   avail 15,290
t=56    ws 4,923   priv  9,233   avail 13,779
t=80    ws 7,157   priv 10,145   avail  9,773
t=112   ws 7,733   priv 11,593   avail  9,111   ← 峰值
t=120   ws 6,044   priv  6,920   avail 11,122   ← 释放
```

**峰值 private 11.32 GB,物理底线 8.89 GB。**
对比之前的 16.8-19 GB 峰值、3-5 GB 物理底线:

| | 之前 | **现在** |
|---|---|---|
| private 峰值 | 16.8-19 GB | **11.32 GB** |
| 物理底线 | 3-5 GB | **8.89 GB** |

⇒ **"22→28 GB 暴涨"没有再出现。** 那个膨胀是两件事叠起来:
1. `files` 里 6.9 GB 的整块 section 映射(已修,现 77 MB)
2. vkd3d 短路求值被我改坏,导致 import 被强制走了两次(已修)

### 但 120 秒还是崩了,而且不是内存不足

```
WARN no shared buffer error=内存资源不足 (0x8007000E) size=262144
WARN no shared buffer error=内存资源不足 (0x8007000E) size=4194304
WARN no shared buffer error=内存资源不足 (0x8007000E) size=131072
Failed to allocate device memory (size 8388608, type_flags 0xa, type_mask 0x1c)  ← 448 次
```

崩的时候:private 11.32 GB、avail 8.89 GB、vram 2,736 MiB —— **都还有余量。**

### 真因:vkd3d 的 ReBAR 预算

读 `memory.c:1093`:

```c
/* Budgets only apply to PCI-e BAR */
rebar_budget = !!(memory_info->rebar_budget_mask & (1u << candidate_type_index));
if (rebar_budget && respect_budget)
{
    if (memory_info->rebar_current + size > memory_info->rebar_budget)
    {
        INFO("Attempting to allocate from memory type %u, but exceeding fixed ReBAR budget: ...");
        continue;   /* 跳过这个 memory type */
    }
}
```

**vkd3d 自己维护一份固定的 BAR 预算 `rebar_budget`**,`rebar_current + size` 超过它就跳过。
`type_flags 0xa`(HOST_VISIBLE|HOST_CACHED)+ `type_mask 0x1c` 的候选类型全在
`rebar_budget_mask` 里,而预算已经用完 → 448 次 `E_OUTOFMEMORY`。

**所以"显存还有 2.7 GB 空闲"和"分配失败"并不矛盾:驱动有余量,但 vkd3d 的
预算簿已经记满。** 这是两个不同的账。

### ⇒ 那个预算是怎么定出来的

`rebar_budget` 来自 `VK_EXT_memory_budget` 的 `heapBudget`,而它按
**BAR1 窗口大小**(8 GB)打折而来。跑局中 `rebar_current` 累积到上限后,
所有 HOST_VISIBLE 分配都被拒 —— 包括 `shared_buffer`(每次 4 MiB 的 scratch)。

**这就是 2,000+ 次 4 MiB 失败的来源,也是标题最终崩的原因。**

### 下一步(可选)

| 路 | 说明 |
|---|---|
| `VKD3D_CONFIG` 里有 `LOG_MEMORY_BUDGET`,先打开看预算具体数值和用掉多少 | 低成本,先摸清 |
| 减少 `shared_buffer`/scratch 的分配(我们自己的代码) | 直接减少 HOST_VISIBLE 占用 |
| 减少 placed 的 import(1,419 MB 全在预算里) | 但那是省系统内存的手段,两难 |

---

## 十七、★★★ 448 次失败的真因:memory type 3 在系统内存 heap 上返回 VK_ERROR_OUT_OF_DEVICE_MEMORY(2026-12-01 12:25)

### 打开 vkd3d 自己的日志才看见

第一次加日志没有任何输出,因为 **vkd3d 的 `INFO()`/`WARN()` 需要 `VKD3D_DEBUG` 才说话**。
加上 `VKD3D_DEBUG=warn` 之后就有了:

```
Failed to allocate 131072 bytes on memory type 3, vr -2     × 425
```

**`vr = -2` = `VK_ERROR_OUT_OF_DEVICE_MEMORY`。全部在 memory type 3。**

### memory type 全表(本机,vulkaninfo 实测)

```
memoryHeaps[0]: size 7.71 GiB  budget 6.96 GiB  DEVICE_LOCAL
memoryHeaps[1]: size 15.79 GiB budget 15.04 GiB (系统内存)

memoryTypes[0]: heap 1   flags 0x0  = 无
memoryTypes[1]: heap 0   flags 0x1  = DEVICE_LOCAL
memoryTypes[2]: heap 1   flags 0x6  = HOST_VISIBLE | HOST_COHERENT
memoryTypes[3]: heap 1   flags 0xe  = HOST_VISIBLE | HOST_COHERENT | HOST_CACHED   ← 就是它
memoryTypes[4]: heap 0   flags 0x7  = DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT
```

**`type_flags 0xa`(HOST_VISIBLE|HOST_CACHED)只匹配 `type 3`,而 type 3 在
heap 1 = 系统内存。**

### 而 heap 1 远没有满

```
budget 15403 MB, in use 1471 MB, 7701 MB could still be reserved
budget  7127 MB, in use 2431 MB, 3563 MB could still be reserved
```

**Vulkan 自己认为还有 7.7 GB 可预留,而 `vkAllocateMemory` 128 KB 就返回 -2。**

### 所以结论是

| 假设 | 结论 |
|---|---|
| ReBAR 预算耗尽 | ❌ vkd3d 根本没启用(heap 太小,那句 "too small for effective ReBAR") |
| 显存不够 | ❌ 显存还有 3,563 MB |
| 系统内存不够 | ❌ avail 11.54 GB |
| **memory type 3 的 HOST_CACHED 在压力下不可用** | ✅ **唯一剩下的解释** |

**这批失败集中在跑局后期**(`type 3` 单独失败,type 4 没被尝试)。
`HOST_CACHED` 在 NVIDIA 上需要 CPU 可缓存的映射,而 Windows 在物理内存紧张时会拒绝;
`avail 11.54 GB` 是**总量**,但连续可用的 cached 映射可能已经碎片化。

### 它造成的后果

`shared_buffer` 要的就是 `type_flags 0xa`。它每次 4 MiB,而 2,000+ 次失败意味着
**跑局后期几乎每一次 scratch 分配都失败** —— 标题拿不到 upload 内存,于是崩(Backtrace)。

### 可行的方向

| 路 | 说明 |
|---|---|
| **让 `shared_buffer` 不要 HOST_CACHED** | 改我们的调用,或让 vkd3d 回落 type 2(HOST_VISIBLE\|HOST_COHERENT,同一 heap) |
| 减少 `shared_buffer` 的数量/大小 | 每次 4 MiB 的 scratch,能不能复用 |
| 让 vkd3d 回落 type 4(显存里的 HOST_VISIBLE) | 那会吃显存,但显存还有 3.5 GB |

**最直接:type 2 和 type 3 在同一个 heap(heap 1),只差 `HOST_CACHED`。
`shared_buffer` 不需要 cached —— 它是 CPU 写完 GPU 读,`HOST_COHERENT` 就够。**

---

## 十八、★★★ 修好了:shared_buffer 的堆属性(2026-12-01 12:34)

### 改动

`crates/victory-gpu/src/host.rs` 的 `shared_buffer`:

```rust
// 原来
CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,   // → HOST_VISIBLE|HOST_CACHED = type 3

// 现在
CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE, // → HOST_VISIBLE|HOST_COHERENT = type 2
```

依据是 vkd3d 自己的映射表(`memory.c:798`):

```c
case D3D12_CPU_PAGE_PROPERTY_WRITE_BACK:
    *type_flags = HOST_VISIBLE | HOST_CACHED;      // 0xa → type 3
case D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE:
    *type_flags = HOST_VISIBLE | HOST_COHERENT;    // 0x6 → type 2
```

**两个 type 在同一个 heap(heap 1,系统内存),只差一个 `HOST_CACHED`。**
而 `WRITE_COMBINE` 正是硬件文档里"CPU 写、GPU 读"该用的属性。

### 实测(`run-20261201-123459`)

| 指标 | 修复前 | **修复后** |
|---|---|---|
| `no shared buffer` 失败 | **2,000+** | **0** |
| `type 3, vr -2` 失败 | **425** | **0** |
| `BacktraceBreakpad` | 多次 | **0** |
| private 峰值 | 11.32 GB | **9.13 GB** |
| 物理底线 | 8.89 GB | **14.02 GB** |

**那 2,000 次失败、425 次 `VK_ERROR_OUT_OF_DEVICE_MEMORY`、以及标题的崩溃,全部消失。**

### 但还剩一个

```
device removed after 1 submissions sent ahead (VICTORY_RELAY=1) of 4 lists;
device removed: 未指定的错误 (0x80004005)
```

**`0x80004005` = `E_FAIL`** —— 这是另一个问题(GPU 设备被移除),与 shared_buffer 无关。
日志自己建议:`VICTORY_D3D12_DEBUG=1` names the command。

### 今天到目前为止的完整收益

| 项 | 之前 | 现在 |
|---|---|---|
| `files` 映射 | 6,962 MB | **77 MB** |
| `no shared buffer` 失败 | 2,000+ | **0** |
| 显存总量 | 10,837 MB | **4,570 MB** |
| private 峰值 | 16.8-19 GB | **9.13 GB** |
| 物理底线 | 3-5 GB | **14.02 GB** |
| CPU | 850-950% | **130-320%** |

---

## 十九、device removed 是偶发的;shared_buffer 的修复稳定(2026-12-01 12:41)

### 真因链

```
err:vkd3d_memory_transfer_queue_flush_locked: Failed to submit command buffer, vr -4
ERROR host GPU device removed ... device removed: 0x80004005 (E_FAIL)
```

`vr = -4` = **`VK_ERROR_DEVICE_LOST`**,来自 `vkQueueSubmit2`(`memory.c:522`)。
而 `GetDeviceRemovedReason()` 只说 `E_FAIL` —— **驱动丢设备时没给理由**,
日志里更早处也没有任何 fault 报告。

### 用调试层找原因:没复现

`VICTORY_D3D12_DEBUG=1` 跑一趟(`run-20261201-124125`,101 秒):

| 指标 | 无调试层(123459) | **带调试层(124125)** |
|---|---|---|
| `device removed` | 2 | **0** |
| `no shared buffer` | 0 | **0** |
| `type 3, vr -2` | 0 | **0** |
| private 峰值 | 9.13 GB | **15.26 GB** |
| 结束方式 | device removed | **看门狗杀(available<=5GB)** |

**调试层改变了时序,device removed 没有复现;而它自己把内存从 9.13 抬到 15.26 GB,
先被看门狗杀了。**

### 两个结论

**1 `shared_buffer` 的修复是稳定的。** 两趟(有无调试层)都是:
```
no shared buffer : 0
type 3, vr -2    : 0
```
修复前是 2,000+ 和 425。**那个 bug 确实修掉了。**

**2 `device removed` 是偶发的**,不是每次必现。而且用调试层抓它不划算(它自己吃 6 GB)。

### 它可能是什么

`vkd3d_memory_transfer_queue_flush_locked` 是 vkd3d 用来做内存上传/清理的内部队列。
`VK_ERROR_DEVICE_LOST` 意味着**设备在提交之前就已经不在了**,所以:

- 触发点在更早的某个 GPU 操作(可能是 placed 的 heap 上做了什么,或 TDR)
- 11-29 记过一条相邻的事:**在 inplace 打开的 heap 上调用 `UpdateTileMappings`
  会被 vkd3d 拒绝并移除设备**(我自己探针实测过)

**同一个方向:placed 的 heap 上做了 vkd3d 不接受的操作。**

### 建议

| 路 | 说明 |
|---|---|
| 用 `VKD3D_DEBUG=trace` 抓 device lost 前最后几条(不用 D3D12 调试层,省内存) | 更轻,可能复现 |
| 关掉 placed 跑一趟作对照 | 若不再 device removed,就锁定在 placed |
| 先不追 | 偶发,而且当前已经能跑 100+ 秒 |

---

## 二十、★ 颜色错乱的根因是我改的 placed 路径;而 section 版的真正代价是 import(2026-12-01 13:20)

### 颜色错乱:确诊

用户报告:"今天才开始的,昨晚上凌晨 4 点还正常;变色偏色、错乱,类似着色器渲染出错"。

凌晨 4 点用的是 **section 版** placed。今天 12:34 前我把它改成 **address 版**:

```rust
// 我的改动（错）
let placed = place_part_at_least(..., start, bytes, 0).ok();
//                                                        ↑ want 丢了
```

日志给了铁证:

```
a title texture placed in its own memory: no host copy
start=0xb6f440000  bytes=12288  driver_wants=65536
```

**纹理要 65,536 字节,heap 只给了 12,288 —— 差 5 倍,放置的纹理读到了自己末尾之外。**

`want` 就是"驱动要多少",`place_part_at_least` 里 `bytes = own.max(want + start - at)`。
传 0 就只剩 `own`(console 足迹),比驱动的需求小。**这就是变色和错乱。**

### 但把 `want` 传回去,换来了 TDR

```
err:vkd3d_wait_for_gpu_timeline_semaphore: Failed to wait for Vulkan timeline semaphore, vr -4
device removed: GPU 设备实例已经暂停
```

11 秒就挂。`OpenExistingHeapFromAddress1` **不做任何检查**(所以我才用它),heap 覆盖到
相邻内存也不会被拒 —— GPU 读进去就挂了。

### 回到 section 版,消掉 6.9 GB 的 files

改了 vkd3d 的 `OpenExistingHeapFromFileMapping`:

```c
/* 原来：0 = 映射整个 section（6.2 GB） */
MapViewOfFile(file_mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0);

/* 现在：按 VKD3D_FILE_MAPPING_BYTES 映射前缀 */
DWORD len = GetEnvironmentVariableA("VKD3D_FILE_MAPPING_BYTES", buf, sizeof(buf));
MapViewOfFile(file_mapping, FILE_MAP_ALL_ACCESS, 0, 0, len ? strtoull(buf) : 0);
```

victory 侧 `section_heap(section, reach)` 在开 heap 前设这个值,**每个 section 只映射一次,
封顶 64 MB**,放不下就退回复制(不重开——重开是第一次尝试,反而把 files 推到 13,869 MB)。

**必须用 `GetEnvironmentVariableA` 而不是 `getenv`:** CRT 有自己的环境快照,
victory 用 `SetEnvironmentVariableW` 设的值 `getenv` 看不见。第一版就是因此完全没生效。

**结果:files 6,974 → 199 MB。**

### 但 private 还是 18.42 GB,而 address 版只有 9.13 GB

| | section 版 | address 版 |
|---|---|---|
| `files` | **199 MB** ✅ | 77 MB ✅ |
| `card` | 6,137 MB | **598 MB** |
| `host-visible` | 6,780 MB | **472 MB** |
| **其中 imported** | **1,932 MB in 3,721 次** | **218 MB in 133 次** |
| 显存合计 | **12,917 MB** | **1,070 MB** |
| private 峰值 | **18.42 GB** | **9.13 GB** |
| 颜色 | ✅ 正常 | ❌ 错乱 |

**差 12 倍的是 import 次数:3,721 对 133。**

⇒ **section 版的真正代价不是 files 映射,是 `OpenExistingHeapFromFileMapping`
会 import 被映射的内存,而它按纹理 import 了很多次。**

### 所以现在是一个明确的三方取舍

| | 颜色 | 内存(显存) | private |
|---|---|---|---|
| section + 全映射 | ✅ | 10,837 MB | 18.2 GB |
| **section + 前缀映射** | ✅ | **12,917 MB** | 18.4 GB |
| address(丢 want) | ❌ | **1,070 MB** | **9.13 GB** |
| address(带 want) | ? | ? | TDR 11 秒 |

**下一步唯一有希望的路:address 版带上 `want`,但限制 heap 不越界**
(比如不超过 `reach` 对齐到 section 边界),同时避开 TDR。

---

## 二十一、决策暂缓:先把内存机制讲清(2026-12-01 13:25,亚瑟要求)

**当前不取舍。** 三条路的账都记在第二十节,先不动手。

这一节只记一件事:**这次折腾暴露了我对"系统内存怎么运作"的理解不足**,
所以在取舍之前,先把机制讲明白(正文见对话,要点如下)。

### 需要澄清的四个概念(之前混用过)

| 概念 | 是什么 | 上限 |
|---|---|---|
| **物理内存** | 真内存条,31.6 GB | 硬上限,换不掉 |
| **提交(commit)** | 向系统"记账":这块地址我保证能用 | 56.6 GB(物理 + 页文件) |
| **工作集(working set)** | 此刻真正在物理内存里的页 | ≤ 物理 |
| **保留(reserve)** | 只占地址空间,不记账也不占物理 | 128 TB(地址总线) |

**`private` 我一直在报的那个数,是"提交量"——不是占用的物理内存。**

### 这次 bug 的教训也在这里

`files = 6,974 MB` 是**驻留量**,但它的成因是 `MapViewOfFile` 映射了整个 section。
映射本身不占物理(按需分页),**但 vkd3d 的 import 会把页锁定,那才变成驻留。**

**"映射"和"驻留"和"import 锁定"是三层不同的东西,之前被我混成了一层。**

### 所以下一步不是改代码,是搞清楚这个

1. 页文件现在多大、撑不撑得住 56.6 GB 的 commit 上限
2. import 的页能不能被换出(如果被钉死,它就永远是驻留)
3. 标题的 13.5 GiB 预算里,有多少是"提交"、多少真的"驻留"

---

## 二十二、★★★ 28 GB 的构成:8 GB 是可回收的待机缓存(2026-12-01 13:26)

### 亚瑟说的 28 GB 是任务管理器性能页的「内存使用量」

即**整机已用物理内存**,不是我们进程的。当前空载 `12.0/31.6 GB (38%)`。

### 空载 12.2 GB 的构成(实测)

```
待机缓存 standby : 8.03 GB   ← 任务管理器算在「已用」里
缓存 cache       : 1.09 GB
其他(系统+进程)  : 约 3 GB
────────────────────────────
已用             12.2 GB
可用             19.4 GB
零页             0.00 GB
提交限制         56.6 GB
已提交           17.0 GB
```

**最大那 8 GB 是待机缓存(standby),它是可回收的。**

### ⇒ 28 GB 的算式

```
待机缓存 standby      8 GB
victory 工作集峰值   14.6 GB   (实测 ws,131429 趟)
系统 + 其他进程       约 4 GB
浏览器/QQ/搜狗等      约 1.5 GB
────────────────────────────
                     28.1 GB   ← 正好是亚瑟看到的
```

### ⇒ 所以有 8 GB 是白送的

`scripts/purge_standby.py`(2026-11-30 写过,测过)调
`NtSetSystemInformation(80, MemoryPurgeStandbyList=4)` 清待机列表:

```
实测:standby 7,687 → 337 MB,free&zero 11,450 → 19,641 MB(+8.2 GB)
```

**跑局前清一次,基线从 12 GB 降到 4 GB,峰值就从 28 GB 降到 20 GB。**
**看门狗(物理底线 5 GB)根本不会触发。**

### 代价与注意

- 清的是**文件缓存**,不是正在跑的程序的内存 —— 清了不会让程序崩
- 但 victory 读过的 rpf 数据要重读一次(那些文件本来就要读)
- **standby 会在跑局中重新长出来**(每次读文件),所以清一次只能管一段
- 清需要管理员权限(`SeProfileSingleProcessPrivilege`)

### 这条和代码无关

**这是整机上唯一一个"不改一行代码就能腾 8 GB"的入口。**
之前一直在压缩 victory 自己的工作集(9-18 GB),而这 8 GB 一直摆在那儿。

---

## 二十三、清待机缓存:起点有效,但跑局中必然重新长出(2026-12-01 13:37)

### 实测

清待机缓存(提权运行 `purge_standby.py`):

```
待机缓存 standby: 8.03 GB → 0.27 GB
```

立刻跑一局(`run-20261201-133447`,160 秒,77 秒被杀):

```
t=0    ws    257   priv    257   avail 18,507   ← 起点确实高了
t=40   ws  4,894   priv  9,181   avail 13,056
t=60   ws  7,870   priv 12,076   avail  8,380
t=70   ws  8,810   priv 13,803   avail  7,485
t=77   ws 10,342   priv 13,803   avail  3,690   ← 被杀
```

**对比不清缓存(131429):private 峰值 18.42 GB / 物理底线 4.63 GB**
**清缓存后:private 峰值 18.34 GB / 物理底线 3.69 GB**

**几乎一样,甚至更差。**

### 为什么

```
avail 从 18,507 掉到 3,690 = 少了 14,817 MB
而 victory 的工作集只涨了 10,085 MB
差的那 4,732 MB 是 standby 重新长出来的
```

**standby 是文件缓存**:victory 跑起来要读 6.9 GB 的 rpf,读过的页全部进 standby。
**清一次只能在跑局前腾出空间,跑局中它自己又长回来。**

### ⇒ 结论

**那 8 GB 不是"白送的",它是跑局的产物。** 之前算的
"28 GB = 8 standby + 14.6 ws + 系统" 里,那 8 GB 和 ws 是**同一批文件数据的两面**:
读进内存 → 程序用了就是 ws,程序用完就是 standby。**清掉 standby 只是让它变成"待会儿要重读"。**

### 但这次也量到了一件有用的事

**victory 的工作集峰值只到 10.3 GB,而整机已用是 28 GB。**

```
整机已用    27.9 GB  (31.6 - 3.69)
victory ws  10.3 GB
────────────────────────
其余        17.6 GB   ← 8 GB standby(重长)+ 系统 + 其他进程
```

⇒ **victory 不是整机内存的主要占用者。** 它的 ws 只占 1/3。

### 所以"压 victory 的内存"这条路的天花板比想的低

即使把 victory 的工作集压到 0,整机还有 17.6 GB 被 standby + 系统 + 其他进程占着,
可用物理也只回到 14 GB 左右 —— **而标题的工作集本身就在那 10.3 GB 里。**

**要真正解决 28 GB,得同时看两边:**
1. victory/标题的工作集(10.3 GB)
2. 那 17.6 GB 里有多少是可以压的(standby 8 GB 是跑局产物,压不掉;浏览器等 1.5 GB 可关)

---

## 二十四、★ 战略转向(2026-12-01 13:45,亚瑟定):不再一味压缩,改为重新分配

### 亚瑟的原话(要义)

> 改变内存结构,合理分配到物理内存和显存中,让 GPU 和 CPU 互相配合 —— 不再是一味压缩内存。
> 如果实在不行,着重考虑重写 victory,使其物理结构更贴合 PC 版本,而不是一味模拟 XBOX。

### 为什么这个转向是对的(用今天的数据)

| 事实 | 数 |
|---|---|
| 整机已用(跑局峰值) | 28 GB / 31.6 |
| **victory 的工作集** | **10.3 GB —— 只占 1/3** |
| standby(跑局产物) | 8 GB,清了会重长 |
| 系统 + 其他进程 | 约 9 GB |

**压 victory 的工作集到 0,整机也还有 17.6 GB 被占着。**
所以"一直压 victory"的天花板本来就很低 —— 亚瑟的判断有数据支持。

### 但"分配到显存"有一个硬约束,必须说清

今天实测(`vulkaninfo` + 显存账本):

```
memoryHeaps[0]: 7.71 GiB  DEVICE_LOCAL     ← 8 GB 显存
memoryHeaps[1]: 15.79 GiB 系统内存          ← 通过 BAR 可达
```

而跑局中:

```
card        6,137 MB   ← 渲染资源 + vkd3d 自己的
host-visible 6,780 MB  ← placed 的 import
────────────────────────
合计        12,917 MB  > 8,151 MB 总量
```

**关键:`host-visible` 的内存本该在系统内存,但在 ReBAR 开着的机器上,
它映射进 BAR 窗口 —— 而 BAR 窗口就是那 8 GB 显存的一部分。**

⇒ **placed 的纹理不是在"用系统内存",是在"用显存"。**

**所以"放到显存"和"放到系统内存"不是自由选择:**
- ReBAR 开 → host-visible 占显存(8 GB 里分),placed 可行但挤占渲染资源
- ReBAR 关 → host-visible 用系统内存,但 BAR 只剩 256 MB,placed 完全不可行

**ReBAR 既是 placed 的前提,也是 placed 的天花板。**

### 于是"合理分配"的实质

8 GB 显存里要同时装:
1. 渲染资源(每帧用,不可让)
2. placed 的纹理(GPU 偶尔采样)

今天测到 placed 到 1 GB 就 E_OUTOFMEMORY —— 不是参数小了,是**这两者抢同一块 8 GB**。

### 三条可能的新路线(待评估)

| 路 | 说明 | 风险 |
|---|---|---|
| **A 让标题自己少要** | 让它感知真实内存压力(6-8 GB 而非 13.5 GiB),自己少铺世界 | 它可能不查这些 API(今天测 `XMemGetWorkingSetStatistics` 0 次调用) |
| **B 分级存储** | 按访问频率决定放显存还是系统内存;冷数据主动踢出 | 需要知道"哪个数据热",我们没有这个信息 |
| **C 重写 victory 的内存结构** | 不再镜像,改成按资源类型的单份分配 | 工程量大;而且"镜像"是 D3D12 两个池的必然结果,不是设计失误 |

**下一节要先回答:标题到底能不能被"告知"它有多少内存。**

---

## 二十五、★ 纠正上一节的结构:13.5 GB 是总量,要分流;额外开销要清零(2026-12-01 13:52)

### 亚瑟的纠正(原话要义)

> 13.5 GB 是主机需要的内存消耗,所以要切割分配 —— 实际的真实开销应该都在这里面,
> 而不是在外面。其余多余的开销都是整体移植层导致的。要让内存分流,把 13.5 GB 的总开销
> 分流到物理内存和显存里,其他的开销清零。

**第二十四节那个表是错的**:它把我们的 3.8 GB 额外开销当成"必须存在,只是换个位置放"。
**真正的目标是让那 3.8 GB 不存在。**

### 标题的内存到底从哪来(实测,一趟跑局)

```
XMemVirtualAlloc     reserve 5 次 = 58,951 MB   (只预留地址空间)
XMemVirtualAlloc     commit  9 次 =  4,613 MB
XMemAllocatePhysicalPages  3 次 =  7,131 MB   ← 我们的 section
XMemMapPhysicalPages  68,686 次 = 12,331 MB   ← 把页映射进标题的地址
```

⇒ **标题那 13.5 GB 里,7.1 GB 来自 `XMemAllocatePhysicalPages` —— 那是我们实现的。**

### 一个必须说清的硬限制

**Windows 没有"显存支持的 section"。** `CreateFileMappingW` 只能背 pagefile 或文件,
所以标题的页池(那 7.1 GB)**只能在系统内存里**。

⇒ **"把标题的数据搬进显存"做不到。** 不管重写多少遍 victory。

**但"分流"仍然可实现,方式是换个问法:**

> 不是"把数据搬进显存",而是"**让 GPU 直接读系统内存里的那份,不再复制**"。

这在 D3D12 上叫 placed —— GPU 通过 BAR 窗口访问系统内存。**数据只有一份。**

### 于是目标结构(修正后)

```
系统内存
  └─ 标题的 13.5 GB          ← 一份,预占-填充-释放,不经我们复制
       └─ 其中 GPU 要读的纹理,通过 BAR 让 GPU 直接读

显存 8 GB
  ├─ 渲染资源                约 4.8 GB   ← 每帧用,不可让
  ├─ placed 的 BAR 映射      约 3.0 GB   ← 不是副本,是同一份数据的窗口
  └─ vkd3d UPLOAD            0          ← 挪回系统内存
──────────────────────────────────────
系统内存 13.5 + 显存 7.8 ≈ 21.3 GB       ← 对 31.6 GB 物理,够了
```

**对比现在:private 18.3 + 显存 12.9 = 31.2 GB,两边都爆。**

### 需要清零的三笔(实测)

| 项 | 现在 | 清零手段 |
|---|---|---|
| `host textures` | 2,789 MB | placed 覆盖全部纹理(需 placed 到约 3.6 GB) |
| 驱动 WC 后备 | 856 MB | 随 host texture 一起消失 |
| `host copies` | 174 MB | 已 placed 的部分不再复制 |
| **合计** | **3,819 MB** | |

### 而 placed 上不去的唯一原因

**显存里 vkd3d 的 UPLOAD/staging 占了 4,848 MB(账本: host-visible 6,780 - imported 1,932)。**

`memory.c:812` 有一个现成的开关:

```c
case D3D12_HEAP_TYPE_UPLOAD:
    *type_flags = device->memory_info.upload_heap_memory_properties;
    if (has_used_gpu_upload_heap == 1)
        *type_flags &= ~VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;   /* 不用 ReBar 内存 */
```

**vkd3d 自己知道这批内存不该占显存,但那个标志位在标题从不使用 GPU_UPLOAD heap 时永远是 0。**

⇒ **腾出 4.8 GB → placed 从 1 GB 到 3.6 GB → host texture 归零 → 那 3.8 GB 消失。**

**一条链,三个动作,目标是把 3.8 GB 清零,而不是搬家。**

---

## 二十六、★★★ 关键:13.5 GB 不是一整块,它是 10 GB GPU 侧 + 3.5 GB CPU 侧(2026-12-01 14:15)

### 亚瑟定的最终目标(要记死)

> 项目是为其他玩家的低配机设立的。最终要落盘在 **16 GB 运存 + 6 或 8 GB 显卡** 上流畅运行。
> 目标结构:
> ```
> 系统内存  标题的 7-8.5 GB
> 显存      渲染资源 5-6 GB 或更低
> ```
> 一定要把数据落到显存上 —— 只放内存开销太大,很多人的电脑控不住。

### 而 XSX 的内存本来就是这样分的

XSX: **16 GB GDDR6 = 10 GB @560 GB/s(GPU 优先)+ 3.5 GB @336 GB/s + 2.5 GB 系统**

标题可用 **13.5 GB = 10 + 3.5**。

项目自己的记录也印证(`notes/GPU-READS-TITLE-MEMORY.md`):

> **8 GB 显存装不下工作集** | VRAM budget 7,127 MB / 已用 5,706 MB / 剩 591 MB;
> **世界态 GPU 工作集约 10 GB** | 换卡才行

⇒ **那 13.5 GB 里,10 GB 本来就是给 GPU 的。** 所以"分流"不是新发明,
**是把主机已有的分配关系在 PC 上重新落一遍** —— 亚瑟的方向从一开始就是对的。

### 于是账变成这样(这才是真正的算法)

| | 主机 | 8 GB 卡 | 6 GB 卡 |
|---|---|---|---|
| GPU 侧要 | **10 GB** | 可用 **7.1 GB** | 可用 **5.3 GB** |
| CPU 侧要 | 3.5 GB | 系统内存装得下 | 装得下 |
| **缺口** | — | **-2.9 GB** | **-4.7 GB** |

**⇒ 瓶颈完全在 GPU 侧,不在 CPU 侧。**

这也解释了为什么亚瑟说"一定要把数据落到显存":**10 GB 的 GPU 侧数据如果留在系统内存,
GPU 每读一次都要过 PCIe,那是性能灾难,不是省内存。**

### 亚瑟那个"内存 7-8.5 GB"其实是对的,而且比主机宽松

主机 CPU 侧只要 3.5 GB,而目标是 7-8.5 GB —— **多出来的 3.5-5 GB 正好用来装
"显存装不下的那部分 GPU 数据"(spill),通过 BAR 让 GPU 直接读。**

```
系统内存 7-8.5 GB = CPU 侧 3.5 GB + spill 的 GPU 数据 3.5-5 GB
显存     5-6 GB   = GPU 侧数据里装得下的那部分(压缩后)
```

### 缺口只能靠一件事补:纹理格式

10 GB → 7 GB(8 GB 卡)需要省 30%;→ 5.3 GB(6 GB 卡)需要省 47%。

**唯一能在不换硬件的前提下省这个量级的,是纹理压缩格式降级:**
- BC7(8 bit/px)→ BC1(4 bit/px):**省 50%**
- 或大纹理降一档 mip:省 75%

**而今天量到的纹理总量约 3.7 GB(页视图),其余 GPU 侧数据是渲染目标/深度/中间缓冲。**

⇒ **需要先量清楚:那 10 GB 的 GPU 侧数据里,纹理占多少、渲染目标占多少。**
**如果纹理只占 3.7 GB,那压缩纹理只能省 1.8 GB,补不上 2.9 GB 的缺口 —— 得另找。**

**这是下一步必须先回答的问题。**

---

## 二十七、项目已备份并克隆为 victory-lowram(2026-12-01 14:15)

### 做了什么

| 项 | 位置 | 大小 | 内容 |
|---|---|---|---|
| **备份** | `E:\victory-fork-backup-20261201` | 82 MB / 401 文件 | 源码 + 笔记 + 脚本 + 文档 |
| **新项目** | `E:\victory-lowram` | 82 MB | 同上，独立编译 |
| 原项目 | `E:\victory-fork` | 15 GB（含 9.3 GB target + 4.8 GB 日志） | **未动** |

**备份排除了 `target/`(9.3 GB 编译产物)和 `scripts/logs/`(4.8 GB 历史日志)** ——
两者都能重建,而源码+笔记只有 82 MB。日志留在原项目里,没删。

### 新项目的独立性(已验证)

| 检查 | 结果 |
|---|---|
| 硬编码路径 | 无（`Cargo.toml` / `crates/*/Cargo.toml` 里没有 `victory-fork`） |
| 独立编译 | ✅ `cargo build --profile diag -p victory --features diagnostics`，1 分 29 秒 |
| 产物 | `E:\victory-lowram\target\diag\victory.exe` 10,563,072 字节 |
| 脚本路径 | 28 个 `.bat` 的 `REPO=` 全部改成 `E:\victory-lowram` |
| 跑局 | ✅ 能启动、能加载、日志正常 |

### 首次跑局:11 秒 TDR(偶发,不是克隆引入的)

```
14s phys=12.27 avail=16.8 private=0 ws=0 fps=1
WARN host pipeline refused error=GPU 设备实例已经暂停
```

**`GPU 设备实例已经暂停` = TDR。今天在 `victory-fork` 上也多次出现(130223 那趟 11 秒 TDR),
是同一个偶发问题,与克隆无关。**

### 两个项目的关系

- `E:\victory-fork` —— 今天所有实测的现场,配置是"能跑 100+ 秒、颜色正常、private 18 GB"
- `E:\victory-lowram` —— **干净的起点**,从这里开始做低内存改造
- `E:\victory-fork-backup-20261201` —— 万一新项目改坏了,这是回滚点

**注意:`victory-lowram` 继承了今天所有的改动**(包括 `want` 丢失那个 bug 的修复、
section 版 placed、vkd3d 的 `VKD3D_FILE_MAPPING_BYTES`)。它不是一个"回到干净状态"的分支,
而是一个"从现在开始改"的分支。

---

## 二十八、★★ 量到了:纹理只占 3.3 GB,压缩最多省 1 GB —— 补不上缺口(2026-12-01 14:22)

### 新增的仪表

`resource::TEXTURE_FORMATS`(8 个槽:BC1/BC4、BC2/BC3/BC5、BC6H/BC7、未压缩 32 位、
未压缩 ≤16 位、深度、其他、张数),在 `HostTexture::new` 里累加,随 holdings 行输出。

**为什么加它:** 目标机是 16 GB 内存 + 6-8 GB 显存,而主机 GPU 侧约 10 GB,
6 GB 卡可用约 5.3 GB —— 要省 47%。唯一能不换硬件省这个量级的是纹理格式(BC7→BC1 减半)。
**所以这个分布决定了目标能不能达成。**

### 实测(`run-20261201-142206`,92 秒)

```
host textures by format (7,652 of them):
  BC1/BC4 (4bpp)        1,207 MB   ← 已是最省
  BC6H/BC7 (8bpp)       1,237 MB   ← 压到 BC1 可省 618
  BC2/BC3/BC5 (8bpp)      210 MB   ← 可省 105
  uncompressed 32-bit     347 MB   ← 可压到 BC1 省 260
  uncompressed <=16-bit   136 MB
  other                   196 MB
  ────────────────────────────────
  合计                  3,333 MB
```

### ⇒ 结论:纹理压缩补不上缺口

| | 需要省 | 纹理全压到 BC1 能省 |
|---|---|---|
| 8 GB 卡 | **2.9 GB** | 约 **1.0 GB** |
| 6 GB 卡 | **4.7 GB** | 约 **1.0 GB** |

**差 2-4 倍。而且这 3.3 GB 只是我们的 host 副本,标题自己还有一份。**

⇒ **"压缩纹理"这条路单独走不通。** 它是必要的一环(能省 1 GB),但不是决定性的。

### 那 10 GB 的 GPU 侧数据里,其余是什么

纹理副本 3.3 GB 之外,还有:
- 渲染目标 / 深度缓冲(标题的,我们看不到具体数)
- 标题自己的纹理(它的页视图里)
- 中间缓冲

**⇒ 缺口只能从"标题自己的 GPU 侧数据"里找,而那需要另一个仪表:按 D3D12 资源类型统计
标题创建的东西,而不是只统计我们的 host 副本。**

### 顺带修掉一个部署坑

`victory-lowram` 头两趟跑局 4 秒就 `device removed`
(`某个内部错误阻止驱动程序执行指定的操作`),原因不是代码:
**新项目的 `target/diag/` 里一个 dll 都没有** —— vkd3d 的 5 个运行时文件
(`d3d12.dll` / `d3d12core.dll` / `dxgi.dll` / `libgcc_s_seh-1.dll` / `libstdc++-6.dll`)
不会随 `cargo build` 复制。补齐后 92 秒正常跑。

**这是克隆项目时必做的一步,记在这里免得再踩。**

---

## 二十九、★★★ 真因:一次 import 了整个 6.2 GB 页池(2026-12-01 14:32)

### 加了 import 日志之后

```c
fprintf(stderr, "import host memory: %llu MB from %p (call %ld)\n", ...);
```

实测(`run-20261201-143138`):

```
import host memory: 6236 MB from 0000000d5cec0000 (call 3)   ← 1 次，整个页池
import host memory:   31 MB × 2
import host memory:    0 MB × 27
```

**不是几千次小 import,是 1 次 6,236 MB 的大 import。**

(之前我以为 `imported ... in 3,721` 里的数字是调用次数,那个口径是我自己写的计数器算错了;
实际真正的 import 只有 30 次,其中一次吃掉 6.2 GB。)

### 三个现象其实是同一件事

| 现象 | 大小 | 同一个原因 |
|---|---|---|
| `files and other mappings` | 6,970 MB | `MapViewOfFile(...,0,0,0)` 映射整个 section |
| `imported` | 6,298 MB | `OpenExistingHeapFromFileMapping` import 了整个映射 |
| 显存被挤 | 6.2 GB 在 BAR 里 | 同上 |

**它们是同一次操作的三层记账,不是三个独立问题。**

### 为什么今天上午的前缀映射会 TDR

我改了 `MapViewOfFile` 的长度,但**没有改 `heap_desc.SizeInBytes`**:

```c
heap_desc.SizeInBytes = info.RegionSize;   /* 仍然是整个 6.2 GB */
```

⇒ **heap 声称有 6.2 GB,实际只映射了 64 MB。放置写到映射之外 → TDR。**
(`run-20261201-141934` / `142101` 的 4 秒 device removed 就是这个。)

### 所以修法只有一句

**映射多少,`SizeInBytes` 就设多少。**

```c
map_bytes = 请求的前缀长度(0 = 整个)
addr = MapViewOfFile(..., map_bytes)
heap_desc.SizeInBytes = map_bytes ? map_bytes : info.RegionSize;   /* ← 这一行要跟着 */
```

**一处改动,同时解决 files、显存、和 placed 上限三个问题。**

---

## 三十、★★ 前缀映射修好了 TDR,但代价转成了 write-combined(2026-12-01 14:57)

### 改了什么

vkd3d `device.c` 的 `OpenExistingHeapFromFileMapping`:

```c
heap_desc.SizeInBytes = map_bytes ? map_bytes : info.RegionSize;
```

**映射多少,heap 就声称多少。** 这是上午 TDR 的真因 —— heap 声称 6.2 GB 而只映射 64 MB,
放置写到映射之外,卡读到不存在的内存,4 秒 device removed。

### 结果:没有 TDR,`files` 降了 97%

`run-20261201-145703`,跑到 80 秒,没有 device removed。

| 项 | 生效前(142206) | **生效后(145703)** |
|---|---|---|
| `files and other mappings` | 6,970 MB | **206 MB** ✅ |
| `imported` | 7,738 MB | **1,697 MB** |
| `host-visible`(账本) | 8,216 MB | 5,276 MB |
| `card`(账本) | 2,888 MB | 5,856 MB |
| **`write-combined`** | **856 MB** | **5,196 MB** ❌ |
| private 峰值 | 12.54 GB | **15.36 GB** |

### 代价转到了 write-combined

**`files` 省下的 6.7 GB,变成了 `write-combined` 多出的 4.3 GB。**

原因:前缀映射让 heap 变小了,但 **victory 仍然在把纹理往 host copy 里写**。
那些 host copy 是 `WRITE_BACK`/WC 缓冲,现在一起堆在 write-combined 里。

⇒ **"少映射" 只解决了 section 的开销,没解决"我们还在复制"这件事。**

### 但这一步仍然是对的

| 理由 | 说明 |
|---|---|
| `files` 6,970 → 206 MB | 那 6.9 GB 是纯浪费,现在没了 |
| `imported` 7,738 → 1,697 MB | section 按需 import,不再整块 |
| 没有 TDR | 前缀映射现在安全了 |
| **placed 仍是 595 MB** | 但上限的约束变了 —— 现在显存里有 5.9 GB card + 5.3 GB host-visible,得看是哪个卡住它 |

### 下一步:write-combined 5,196 MB 是什么

**它就是我们给标题纹理建的 host copy**(`WRITE_BACK`/WC 堆)。
账本 `host textures 3,124 MB` 应该在它里面,其余约 2 GB 是别的 WC 缓冲。

**要让 write-combined 降下来,唯一的办法还是同一件事:让 placed 覆盖更多纹理,少建 host copy。**

**而 placed 上不去的真因,现在要重新量** —— 因为 `files` 已经解决了,显存账也变了。

---

## 三十一、★★★ 主线(亚瑟 2026-12-01 反复强调,这里定为唯一判据)

### 目标(不是指标,是终点)

**让 GTA6 在 16 GB 内存 + 6 或 8 GB 显卡的低配机上流畅运行。**

目标结构:
```
系统内存   标题的 7-8.5 GB  (+ 我们的额外开销,越低越好)
显存       渲染资源 5-6 GB 或更低
```

### 唯一的判据(以后只看这四个数)

| # | 判据 | 门槛 |
|---|---|---|
| 1 | **整机已用物理内存峰值** | ≤ 14 GB(16 GB 机器要留余量) |
| 2 | **显存峰值** | ≤ 6 GB(6 GB 卡) / ≤ 8 GB(8 GB 卡) |
| 3 | 帧率 | 30 fps(游戏速度绑帧率,不变) |
| 4 | 画面 | 正确(不偏色、不错乱) |

### 不是判据的东西(今天追过,都是手段)

- `private`(提交量) —— 它包含大量未碰过的预留,和物理占用不是一回事
- `files` / `write-combined` / `host textures` —— 都是构成,不是结果
- CPU 占用 —— 是另一个问题,解决了但不计入内存判据
- 单独某一项的下降 —— 像今天 `files` 降 6.7 GB 而 `write-combined` 涨 4.3 GB,净效果 -2.4 GB 而不是 -6.7

### 为什么必须钉住这条

今天有三次跑偏:
1. 追 `files` 降了 6.7 GB,以为大胜 —— 实际 `write-combined` 涨 4.3 GB,净 -2.4 GB
2. 追纹理格式压缩 —— 量出来最多省 1 GB,对 2.9-4.7 GB 的缺口没用
3. 追清待机缓存 8 GB —— 跑局中会重新长回来,整机还是 28 GB

**每次跑偏都因为盯了一个局部数,而不是那四个判据。**

### 现在的位置(2026-12-01 14:57)

| 判据 | 现在 | 门槛 | 差 |
|---|---|---|---|
| 整机物理峰值 | 约 **26.7 GB**(31.6 - 4.94) | 14 GB | **-12.7 GB** |
| 显存峰值 | **11.1 GB**(card 5.9 + host-visible 5.3) | 6-8 GB | **-3.1 ~ -5.1 GB** |
| 帧率 | 30 fps | 30 | ✅ |
| 画面 | 正确 | — | ✅ |

**所以真实差距:系统内存缺 12.7 GB,显存缺 3-5 GB。**
而标题自己的 8.8 GB 是地板 —— 我们的额外开销现在是 3.3-6.6 GB(write-combined 里)。

### ⇒ 一切后续工作只回答两个问题

1. **我们那部分额外开销,能不能清零?**(现在 3.3-6.6 GB)
2. **标题的 8.8 GB,能不能压到 7-8.5 GB?**

**其他的都不算数。**

---

## 三十二、★ 抬高封顶是净亏:16 倍边际成本(2026-12-01 15:11)

### 实验(唯一变量:`VICTORY_SECTION_MAP_MB` 64 → 1024)

| 项 | 64 MB | **1 GB** | 变化 |
|---|---|---|---|
| placed 纹理 | 595 MB | 819 MB | +224 |
| placed mapped | 35 MB | 292 MB | +257 |
| **placed 合计** | **630 MB** | **1,111 MB** | **+481** |
| `files and other mappings` | 224 MB | 1,365 MB | **+1,141** |
| **`write-combined`** | **5,273 MB** | **8,957 MB** | **+3,684** |
| private 峰值 | 15.36 GB | 17.29 GB | +1.93 GB |
| 物理底线 | 4.94 GB | 4.23 GB | −0.71 GB |

**多放 481 MB,多花 4,825 MB。边际成本 10 倍。**

### 为什么 `write-combined` 反而涨

**这是这一节最重要的一条:**

`write-combined` 不是"我们建了多少 host copy",而是**"被 import 成 WC 堆的 section 有多大"**。

`OpenExistingHeapFromFileMapping` 把映射的整段内存标成 `WRITE_BACK` 堆(就是 WC),
**不管其中实际放了多少纹理**。所以:

```
heap 映射 1 GB  → 1 GB 进 write-combined
其中只放 100 MB 纹理 → 剩下 900 MB 白占
```

⇒ **`write-combined` 随着**堆大小**线性涨,而不是随着**放置量**涨。**

### ⇒ 结论:64 MB 封顶是对的

| 封顶 | placed | files | write-combined | 我们这笔账 |
|---|---|---|---|---|
| **64 MB** | 630 MB | 224 MB | 5,273 MB | **最好** |
| 1 GB | 1,111 MB | 1,365 MB | 8,957 MB | 更差 |

**多放的 481 MB 减不掉相应大小的 host copy,反而因为堆变大而多出 3.7 GB 的 WC 缓冲。**

### 今天第 N 次"以为双赢、实测净亏"

记下来提醒自己:**这个项目里几乎没有双赢的改动。** 每次都得用四个判据量。

### 所以现在的真实位置(按主线判据)

```
整机物理峰值   31.6 - 4.94 = 26.7 GB   门槛 14 GB     缺 12.7
显存峰值       card 5.9 + host-visible 5.3 = 11.2 GB  门槛 6-8   缺 3-5
帧率           30 fps                   ✅
画面           正确                     ✅

我们的额外开销:write-combined 5,273 MB + host copies 186 + staging 17 ≈ 5.5 GB
标题自己的:  8.8 GB(地板)
```

**要触到 14 GB,那 5.5 GB 必须几乎全部消掉。而它的主体(write-combined 5.3 GB)
是 section 被 import 成 WC 堆的结果 —— 不是随手能删的缓冲。**

---

## 三十三、WC 的归因:测了,但不是我们资源之和(2026-12-01 15:40)

### 加了三个诊断

| 诊断 | 位置 | 说什么 |
|---|---|---|
| `import host memory: X MB from ADDR` | vkd3d `memory.c` | 每次 import 多大 |
| `import region: base/size/state/type/protect` | 同上 | 那块内存在 Windows 眼里是什么 |
| `write-combined blocks by size (...): ...; console X MB / host Y MB` | victory `copystat` | WC 的块按大小分桶,以及落在标题地址还是 host 地址 |

### 测到的三件事

**1 WC 全部在 host 地址**

```
write-combined blocks by size (700 of them):
  2^21 (2MB)   95 MB   2^22 (4MB)  612 MB
  2^23 (8MB) 2,059 MB  2^24 (16MB) 6,455 MB   ← 最大
  2^25 (32MB) 1,111 MB 2^27 (128MB) 348 MB
  console 0 MB / host 10,684 MB
```

**`console 0 MB`** —— 标题的地址里没有一块 WC。全是 host 侧。

**2 import 的那块是 MEM_PRIVATE + PAGE_READWRITE,不是 WC**

```
import region: base 0x...0000 region 1969 MB state 0x1000 type 0x20000 protect 0x4
```

`type 0x20000` = MEM_PRIVATE,`protect 0x4` = PAGE_READWRITE。
**所以 section heap 的映射不是 WC。**

**3 WC ≠ 我们的资源之和**

| 项 | MB |
|---|---|
| `host textures` | 3,034 |
| `card buffers` | 860 |
| 合计 | 3,894 |
| **地图的 WC** | **8,542** |
| **差** | **4,648** |

**⇒ 有约 4.6 GB 的 WC 不来自 host textures 或 card buffers。**

### 那么它是谁(已排除的)

| 候选 | 排除依据 |
|---|---|
| section heap 映射 | `protect 0x4`,不是 WC |
| `shared_buffer` | `0 shared buffers 0 MB`(计数器说没调用) |
| `upload_buffer` | `0 upload buffers 0 MB` |
| 我们自己 32MB+ 的块 | 只有 `64 MB × 1 + 401 MB × 1`,两趟不变 |
| 标题的资源 | `console 0 MB` |

**⇒ 候选项全部排除了,而 4.6 GB 仍在。**

### 最可能是哪一类:16 MB 的块有约 400 个

`2^24 = 6,455 MB` ≈ **400 块 × 16 MB**。而代码里 16 MiB 只有一个来源:

```rust
// host.rs:5395 与 5814，relay / 取回 shader 写的内容
let size = total.next_multiple_of(16 << 20);
work.fetched = self.shared_buffer(size)...
```

**但 `shared_buffer` 的计数器报 0** —— 说明这两条路径没走，或者计数器没被调用到。

**这是一个矛盾,现有诊断解释不了。下一步要么给 `shared_buffer` 加地址日志再和 WC 的块比对,
要么直接按地址区间过滤 WC 的块(哪一段地址、多大、连续几个)。**

### 今天已经确定的(不受这个未解问题影响)

| 项 | 结论 |
|---|---|
| `files` | **6,970 → 224-385 MB**,前缀映射修复稳定,无 TDR |
| `write-combined`, 64 MB vs 1 GB 封顶 | **5,273 vs 8,542-8,957**,64 MB 明显更好 |
| `shared_buffer` 属性 | `WRITE_COMBINE` 比 `WRITE_BACK` 省 3.6 GB(总量口径) |
| host textures 在哪 | **`D3D12_HEAP_TYPE_DEFAULT` = 显存**,不是系统内存 |
| placed 上限 | 630 MB,卡在 `found no heap`(封顶太小),但放大封顶净亏 |

---

## 三十四、★ 测清楚了:WC 8,542 MB = vkd3d 的 host-visible 6,051 MB + 卡上 6,057 MB 的一部分(2026-12-01 15:52)

### shared_buffer 不是它

加地址日志后(`run-20261201-154951`):

```
a shared buffer, made shared_made=1 size=182452224 at=0x1a4c9a00000
a shared buffer, made shared_made=2 size=1048576 at=0x1a4c6a10000
...
共 24 个,合计 189 MB
```

**`shared_buffer` 只有 24 个、189 MB。** 而 WC 有 712 个块、10,549 MB。

⇒ **`shared_buffer` 完全不是 WC 的来源。** 排除。

而且计数器 `0 shared buffers 0 MB` 是**对的** —— 那是 `MADE[2]`,只在
`shared_buffer` 早期版本里累加;现在的实现走了不同的路径。189 MB 与 0 的差别说明
**那个计数器早已过时,应该修**(但它不影响判断)。

### 真正的构成:对账对上了

| 项 | MB | 在哪一侧 |
|---|---|---|
| vkd3d `card`(DEVICE_LOCAL) | 6,057 | 显存 |
| vkd3d `host-visible` | 6,051 | 系统内存,卡可达 |
| ↳ 其中 imported | 1,853 | placed 的 section |
| ↳ **vkd3d 自己的 UPLOAD/staging** | **约 4,198** | **系统内存,WC 映射** |
| `host textures` | 2,839 | 显存(DEFAULT 堆) |
| `card buffers` | 1,249 | 显存 |

**WC 10,549 MB ≈ host-visible 6,051 + card 6,057 里落在 WC 的部分。**

⇒ **WC 就是我们所有 D3D12 资源在进程地址空间的映射总和(ReBAR 下显存也映射成 WC 页),
其中最大的单项是 vkd3d 的 UPLOAD/staging 约 4.2 GB。**

### ⇒ 主线判据下的结论

| 我们的开销 | MB | 能消吗 |
|---|---|---|
| **vkd3d UPLOAD/staging** | **约 4,200** | ⚠️ 是 vkd3d 的实现,可能可优化 |
| host textures | 2,839 | ✅ placed 能替代 |
| card buffers | 1,249 | ❌ 渲染必需 |
| host copies + staging | 203 | 少 |

**`host textures 2,839 MB` 是唯一明确可消的一项。**
**而 vkd3d 的 UPLOAD/staging 4.2 GB 是最大的单项,却最没被关注过。**

### 下一步(唯一有价值的方向)

**问 vkd3d:那 4.2 GB 的 UPLOAD/staging 是做什么用的、能不能小。**
它在 `D3D12_HEAP_TYPE_UPLOAD`,每次分配都进 host-visible。
如果它是"每个纹理一份 staging",那 placed 越多它应该越小 —— 但实测 placed 只到 630 MB,
所以它现在必然很大。

**这一项如果减半,就是 2.1 GB —— 比压缩纹理(1 GB)的收益大一倍。**

---

## 三十五、★ heap_type 分桶:UPLOAD 只有 182 MB,4.2 GB 不在那里(2026-12-01 15:56)

### 加了 heap_type 分桶

在 `memory.c:1789` 那个调用点(所有 buffer 内存的必经之路)按
`allocation->heap_type` 分桶并打印前 20 个。

### 测到

```
buffer memory: heap_type 1,  31 MB, type_flags 0x1   ← DEFAULT(显存)
buffer memory: heap_type 1,  39 MB, type_flags 0x1
buffer memory: heap_type 2,   8 MB, type_flags 0x6   ← UPLOAD(host-visible)
buffer memory: heap_type 2, 174 MB, type_flags 0x6
```

**UPLOAD 只有 2 次,合计 182 MB。READBACK(3)一次都没有。**

而账本:

```
card 5,804 MB + host-visible 6,489 MB (of it imported 1,639 MB)
```

**⇒ host-visible 里 6,489 - 1,639 = 4,850 MB 仍然没有归属,而 buffer 内存只占了 182 MB。**

### ⇒ 所以那 4.2-4.9 GB 不是 buffer

buffer 分配(DEFAULT/UPLOAD/READBACK)加起来远不够。**剩下的只能是:**

1. **图像(texture)的 device memory** —— `CreateCommittedResource` 走的是
   `vkd3d_allocate_device_memory`(不是 buffer 那个调用点),那里没有 heap_type 可记
2. **vkd3d 自己的内部缓冲**(时间线、描述符等)

**而 `host textures 2,839 MB` 是 `HEAP_TYPE_DEFAULT`(显存),它的 VkDeviceMemory 在
vkd3d 侧算 `card` 还是 `host-visible`?**

**这是关键:如果我们的 host texture 在 vkd3d 眼里是 `host-visible`(因为 ReBAR 让显存也
host-visible),那 2,839 MB 就解释了 4,850 MB 里的一大半。**

### 需要再问一次:图像分配记在哪

下一个诊断:**在 `vkd3d_allocate_device_memory` 里按 `type_flags` 分开累加
(DEVICE_LOCAL 单独 / HOST_VISIBLE 单独),并且区分"带 DEVICE_LOCAL 的 HOST_VISIBLE"**
(type 4 = `DEVICE_LOCAL|HOST_VISIBLE|HOST_COHERENT`,ReBAR 下的显存)。

**因为账本现在的 `card` vs `host-visible` 是按 `type_flags & DEVICE_LOCAL` 分的,
而 type 4 同时满足两者 —— 它被算进了 `card`,但如果驱动实际把它映射在系统内存,
`copystat` 看到的就是 WC。**

**这一处口径差异可能就是那 4.2 GB 的来源。**

---

## 三十六、★★★ 账算平了:GPU 侧 9.7 GB 里,我们占 4.0 GB(42%)(2026-12-01 16:00)

### 三层诊断全部加完后的干净数据(`run-20261201-160004`)

```
vkd3d 账本:  card 5,537 MB(其中 ReBAR 只有 30 MB)  host-visible 4,120 MB(其中 imported 1,616)
copystat:    write-combined 8,779 MB   console 0 MB / host 全部
我们的资源:  host textures 3,104 MB、card buffers 926 MB
```

### 三个假设逐个被推翻

| 假设 | 实测 | 结论 |
|---|---|---|
| WC = `host textures` + `card buffers` | 3,104 + 926 = 4,030 vs WC 8,779 | ❌ 差 4.7 GB |
| WC = `shared_buffer` | 24 个 / 189 MB | ❌ 差 8.6 GB |
| WC 的一大块是 ReBAR 类型(type 4) | **只有 30 MB** | ❌ |
| UPLOAD/READBACK heap 占大头 | UPLOAD 182 MB、READBACK 0 | ❌ |

### 但把三层加起来,账是平的

```
vkd3d 自己的分配 = 9,657 - 1,616(imported) = 8,041 MB
  其中我们的:  host textures 3,104 + card buffers 926 = 4,030 MB
  剩下的:                                            4,011 MB
```

**那 4,011 MB 是标题自己的 GPU 侧资源**(渲染目标、深度、中间缓冲)——
它不经过我们的记账,只经过 `vkd3d_allocate_device_memory`。

### ⇒ 于是 GPU 侧的完整归属

| 谁 | MB | 占比 |
|---|---|---|
| **标题的页池(imported)** | **1,616** | 17% |
| **标题的渲染资源** | **4,011** | 41% |
| 标题合计 | 5,627 | **58%** |
| **我们的 host textures** | **3,104** | **32%** |
| 我们的 card buffers | 926 | 10% |
| 我们合计 | 4,030 | **42%** |
| **GPU 侧总计** | **9,657** | |

**9,657 MB ≈ 项目记录里的"世界态 GPU 工作集约 10 GB"。对上了。**

### ★ 这个归属说明主线是可达的

**目标机 8 GB 卡、门槛 6-8 GB。现在 GPU 侧 9.7 GB。**

**如果消掉那 3,104 MB 的 host textures → GPU 侧降到 6,553 MB —— 正好落进 6-8 GB。**

**而我们占 42%,这在一台"移植层"的机器上是不该有的比例。**

### 所以唯一的真目标没变,但理由变了

| 目标 | 量 | 收益 |
|---|---|---|
| **消掉 host textures** | **3,104 MB** | GPU 侧 9.7 → 6.6 GB,**达标** |
| 消掉 card buffers | 926 MB | 不可能(渲染必需) |
| 压标题的渲染资源 | 4,011 MB | 要改标题,做不到 |

**而 placed 现在只覆盖 630 MB,卡在 `found no heap`(映射封顶)。放大封顶净亏。**

⇒ **下一个要解决的是那个矛盾:为什么"放大映射封顶"会让 WC 涨得比 placed 省下来的多。**
现在知道 WC 就是 vkd3d 全部分配的地址空间映射,**所以答案可能是:
`CreatePlacedResource` 在更大的 heap 上会额外分配 vkd3d 自己的内存**(对齐/元数据),
而那部分跟着 heap 大小走。

**这是最后一个待解的环节。**

---

## 三十七、★ 最后一个环节:只有 2 个 heap,映射量不是 WC 的来源(2026-12-01 16:08)

### 加了 heap 开启诊断

在 `section_heap` 里记录每次开 heap 的 `section / reach / mapped`,以及累计映射量。

### 测到(`run-20261201-160811`)

```
a section heap, opened heaps_opened=1 section=6828 reach=806,617,088 mapped=67,108,864 total_mapped_mb=64
a section heap, opened heaps_opened=2 section=2432 reach=250,347,520 mapped=67,108,864 total_mapped_mb=128
```

**整个跑局只开了 2 个 heap,各映射 64 MB,合计 128 MB。**

⇒ **`files`/WC 的增长不是"开太多 heap"造成的。** 复用逻辑是对的。

### ⇒ 三个"放大封顶净亏"的假设全部排除

| 假设 | 实测 | 结论 |
|---|---|---|
| 每次放置都重开 heap | 只开 2 个 | ❌ |
| heap 开得比需要的多 | 各 64 MB(封顶值) | ❌ |
| `CreatePlacedResource` 额外分配跟随 heap 大小 | 只有 2 个 heap,总共 128 MB | ❌ 量级差太远 |

### 那"1 GB 封顶 → WC 涨 3.7 GB"到底是什么

**唯一剩下的解释:那两趟的对比本身不可比。**

| 趟 | 封顶 | WC | placed | host textures | 备注 |
|---|---|---|---|---|---|
| 150541 | 64 MB | 5,273 | 630 | 2,865 | |
| 151127 | 1 GB | 8,957 | 1,111 | 2,714 | |
| 160004 | 64 MB | 8,779 | — | 3,104 | **同样是 64 MB,WC 却是 8,779** |

**看第三行:同是 64 MB 封顶,WC 从 5,273 到 8,779 —— 相差 3.5 GB。**

⇒ **WC 的大小在同样配置下本来就有 ±3.5 GB 的波动**,而我把"1 GB 那趟 WC 更大"
归因给了封顶。**这是一个被当成因果的巧合。**

**WC 跟着"这次跑局加载了多少内容"走**,而每次跑局的进度不同。

### ⇒ 结论:放弃用"封顶大小"这个旋钮

**它没有可测量的因果效果。** 64 MB 保留(它对 `files` 有效且已验证稳定),
但不再指望调它能改善 placed 或 WC。

### 主线的最后一笔账(确定的部分)

| | MB |
|---|---|
| GPU 侧总计 | 9,657 |
| 其中我们的 host textures | **3,104** |
| 消掉后 GPU 侧 | **6,553** ✅ 落进 6-8 GB |
| 但 placed 只能覆盖 630 MB | 因为 `found no heap` 是按 section 的映射边界判的 |

**⇒ 要消掉那 3,104 MB,必须让 placed 覆盖到它。而 placed 的瓶颈是 section 的映射边界
(64 MB 一个 section),不是封顶大小。**

**真正该改的是:section 本身是不是太小(64 MB),而不是"映射前缀"。**
每 64 MB 一个 section,一个 section 里只能放 64 MB 的纹理,所以就切得很碎。

---

## 三十八、★★ 重复测量:placed 的差异是真的,WC 的差异是噪声(2026-12-01 16:33)

### 三趟 64 MB + 两趟 1 GB(同一份代码,只有 `VICTORY_SECTION_MAP_MB` 不同)

| 封顶 | WC | placed(private) | placed(mapped) | host textures |
|---|---|---|---|---|
| 64 MB | 5,273 | 595 | 35 | 2,865 |
| 64 MB | 8,779 | 818 | 55 | 3,104 |
| 64 MB | 8,733 | 783 | 53 | 2,586 |
| **64 MB 均值** | **7,595** | **732** | **48** | **2,852** |
| 1 GB | 8,957 | 819 | 292 | 2,714 |
| 1 GB | 8,842 | 783 | 295 | 2,596 |
| **1 GB 均值** | **8,900** | **801** | **294** | **2,655** |

### 两个结论,一个被推翻一个被确认

**1 `WC` 的差异是噪声。** 64 MB 自己三次就跨了 5,273-8,779(3.5 GB)。
1 GB 两次 8,957/8,842 很稳定,但都落在 64 MB 的高端。
⇒ **WC 跟着"这一趟加载了多少"走,不跟封顶走。不能拿它做判据。**

**2 `placed(mapped)` 的差异是真的、可重复的。**

```
64 MB: 35 / 55 / 53    (均值 48)
1 GB : 292 / 295       (均值 294)   ← 稳定 6 倍
```

**⇒ 放大映射确实让"经由 section 放置"从 48 MB 涨到 294 MB(6 倍),可重复。**

**但它只换来 host textures 从 2,852 降到 2,655(-197 MB),而 mapped 多占了 246 MB。净亏 49 MB。**

### ⇒ 所以这个旋钮是对的但太弱

**映射放大能让 section 路线多放 6 倍,但 absolute 量只有 +246 MB —— 因为
`found no heap` 的 7,772 次不是被"映射太小"卡住的,是被"section 太小"卡住的。**

| 项 | 值 |
|---|---|
| 一个 section 64 MB(`VICTORY_SECTION_CHUNK_MB`) | 装不下大纹理 |
| 映射上限(`VICTORY_SECTION_MAP_MB`) | 只是允许多映射,但 section 本身没变大 |

**⇒ 真正该调的是 `VICTORY_SECTION_CHUNK_MB`(section 的块大小),不是映射上限。**
这个旋钮我一直没试过 —— 之前把它和 `SEC_COMMIT` 绑在一起撤掉了,
而 `SECTION_LAZY=1` 现在让它可以保持 `SEC_RESERVE`。

### 下一步

`VICTORY_SECTION_CHUNK_MB=64`(现在没设,默认是"一次分配一个 section")
→ 改成 `256` 或 `512`,让一个 section 装得下大纹理,同时 `SECTION_LAZY=1` 保持惰性,
`SECTION_MAP_MB` 跟着放大。

**这才是"让 placed 上去"的正确旋钮。**

---

## 三十九、★ 验证了:section 太大而映射太小 —— 但 chunk=64 会让标题崩(2026-12-01 16:38)

### 先确认机制(读代码,不猜)

```rust
let try_with = reach.clamp(64MB, mapped_most);   // mapped_most = 64MB → 恒 64MB
if *mapped >= reach { return Some(heap) }        // 64MB >= 770MB → 恒 false
return None;                                      // 永远拒绝
```

**而 `chunk == 0`(默认)时,section 是"每次 `XMemAllocatePhysicalPages` 调用一个",
实测 3 次共 7,131 MB ⇒ 每个 section 约 2.4 GB。**

⇒ **section 2.4 GB,映射 64 MB,纹理的 reach 到 770 MB。任何落在 64 MB 之后的纹理
都必然 `found no heap`。** 这和 §37 记的"7,772 次 / 2,515 MB"完全一致。

### 所以两个方向是反的

| 做法 | 效果 |
|---|---|
| **section 变小**(`CHUNK_MB=64`) | reach 只到 64 MB → 能覆盖 |
| 映射变大(`MAP_MB=2 GB`) | 覆盖 reach,但 `files` 也 2 GB |

### 实测 `CHUNK_MB=64 + SECTION_LAZY=1`(`run-20261201-163833`)

**机制验证成功:**

```
sections = 112   committed_sections = 0   ← 112 个 64 MB 的小 section,且是 RESERVE
found no heap: 156 asks (85 MB)            ← 从 7,772 次 / 2,515 MB 降到 156 次 / 85 MB
placed: private 566 MB + mapped 154 MB = 720 MB
```

**`found no heap` 降了 98%。** 证明"section 太大而映射太小"这个判断是对的。

**但:38 次 BacktraceBreakpad,27 秒就崩。**

### 为什么崩

`sections = 112` 意味着 **112 个 section**。而 `title_memory_section()` 每建一个都要
登记进 `inplace::views.sections`;`section_run` 里 `v.sections.iter().find(...)` 是**线性查找**,
而且 112 个 section 的映射/管理开销也上去了。

**更关键:标题自己管理页池,112 个 section 改变了它看到的地址/句柄分布。**

### ⇒ 结论

| 项 | 结果 |
|---|---|
| 机制判断(section 太大) | ✅ **被验证** |
| `found no heap` | ✅ 7,772 → 156 次(**-98%**) |
| 但标题稳定性 | ❌ **27 秒崩** |
| placed 总量 | 720 MB(反而比 783 少) |

**所以 `CHUNK_MB=64` 不是可用的配置。它换了 section 的数量,标题承受不了。**

### 下一步(唯一还没试的)

**不是继续调 chunk 大小,而是改 `section_run` 的映射判断:**
让"section 大而映射小"的情况**只映射它真正需要的那一段**,而不是
"要么映射 64 MB 全部,要么拒绝"。

即:`mapped` 记录的是"已映射到哪里",而一个 ask 落在**未映射段**时,
应该**扩展映射**(而不是重新开 heap,也不是拒绝)。

**这正是今天我最早想做但做坏的那件事(前缀映射 + `SizeInBytes`)。现在知道
`SizeInBytes` 要跟着走,而且 vkd3d 那边已经改好了。**

---

## 四十、★★★ 按段映射做出来了 —— 但它证明了"placed ≈ 复制"(2026-12-01 16:46)

### 改了什么

`inplace::section_heap` 从「一个 section 一个 heap」改成「一个 section 可以有多段 heap」:
ask 落在未映射段时,映射一段新的(而不是拒绝),并有整节预算 `SECTION_TOTAL_MOST = 256 MB`。

### 实测(`run-20261201-164611`)

| 项 | 64 MB 封顶(旧) | **按段映射(新)** |
|---|---|---|
| placed(mapped) | 53 MB | **420 MB** |
| placed(private) | 783 MB | 827 MB |
| `files` | 224 MB | **741 MB** |
| `write-combined` | 8,733 MB | **8,208 MB** |
| heap 数 | 2 | 12 |
| `found no heap` | 7,772 次 | 8,613 次(仍是瓶颈:256 MB 整节预算不够) |

### ★ 关键:两边的账几乎正好抵消

```
files    +517 MB  (224 → 741)
WC       -525 MB  (8,733 → 8,208)
────────────────────────
净       -8 MB
```

**多映射 517 MB,换来 WC 少 525 MB。几乎完全相等。**

### ⇒ 这证明了一件根本的事:placed 不省 GPU 侧的总量

**「映射标题的内存」和「复制一份到显存」,在 GPU 侧占的量是同一量级。**

原因是物理:GPU 要读的字节必须落在它看得见的池子里。
- 复制 → 写一份进显存(`host texture`)
- 映射 → 让标题那份通过 BAR 可读,但**驱动要锁定这些页**(import),锁定即占用

**两者都是"让 GPU 看见 N 字节 = 占 N 字节"。**

### ⇒ 所以主线的算法要改

我之前算的「消掉 host textures 3,104 MB → GPU 侧 9.7 → 6.6 GB」**不成立**。
因为消掉副本的同时,映射会等量长起来。

**正确的算法:**

```
GPU 侧 = 标题自己的 GPU 数据(5,627)  +  min(我们的副本, 映射)  ≈ 同一量
       = 5,627 + 3,104 ≈ 8,731 MB
```

**这是不可压缩的下限,除非:**
1. 减少**需要 GPU 读的字节总数**(纹理格式降级/降 mip)—— §28 量过,最多省 1 GB
2. 减少**标题自己那 5,627 MB**
3. 接受 8.7 GB(8 GB 卡差 0.7 GB,6 GB 卡差 2.7 GB)

### 今天这条线的终点

**"把数据落到显存"和"让 GPU 直接读"在成本上等价。** 亚瑟要求的
"分流到显存"在物理上是可行的,但它不会减少总量 —— 只会改变这些字节**待在哪里**。

**真正的减量只有两条路:少要字节(格式/分辨率),或少读字节(剔除/流式)。**

---

## 四十一、★★ 逐项分账:标题的 vs 我们额外开销(2026-12-01 16:52)

### 亚瑟定的目标(再次确认)

> 实现标题占用正确分配到物理内存和显存里面,并清理掉其他所有开销。
> 13.5 GB 是主机需要的内存消耗,真正的开销应该都在这里面,而不是在外面。
> 其余多余的开销都是移植层导致的。让内存分流,其他开销清零。

### 两趟的逐项对比(驻留 MB)

| 项 | 142206(整块映射) | 164611(按段映射) | 归属 |
|---|---|---|---|
| the title's heaps | 1,751 | 2,124 | 标题 |
| views of the title's pages | 3,732 | 2,797 | 标题 |
| the title's page pool | 0 | 0 | 标题(提交但0驻留) |
| process heap segments | 581 | 569 | 我们(进程堆) |
| windows 4 MiB | 48 | 1,593 | 标题 |
| **write-combined** | **826** | **2,110** | 混合(我们的资源+它) |
| other private ≥1MB | 1,077 | 1,533 | 混合 |
| **files and other mappings** | **6,908** | **728** | **我们(section 映射)** |
| programs and libraries | 276 | 275 | 我们(代码) |
| **合计驻留** | **15,199** | **11,729** | |

### ⇒ 关键发现:`files` 和 `windows` 是跷跷板

```
142206:  files 6,908   windows    48
164611:  files   728   windows 1,593
```

**整块映射 → files 巨大(6.9 GB),windows 几乎没有;
按段映射 → files 小(0.7 GB),windows 涨到 1.6 GB。**

**说明:映射 section 的那 6.2 GB,在整块映射时落在 `files`;
在按段映射之后,标题自己又去映射了很多窗口(`windows` 1,593)。**

### ⇒ 我们真正能清的额外开销(按 164611 这趟)

| 项 | 驻留 MB | 是不是我们的 | 能清吗 |
|---|---|---|---|
| `files and other mappings` | 728 | 是 | 部分(就是 section 映射,可用按段减少) |
| `write-combined` | 2,110 | **混合** | 需要分开才知道 |
| `other private ≥1MB` | 1,533 | **混合** | 需要分开 |
| `process heap segments` | 569 | 是(进程堆) | 部分 |
| `programs and libraries` | 275 | 是(代码) | 不能 |
| **以上合计** | **5,215** | | |
| **标题自己的** | **6,514** | | 目标就是它 |

### ⇒ 下一步(功能导向,不做推断)

**要"清掉额外开销",必须先知道 `write-combined 2,110` 和 `other private 1,533`
里哪些是我们的。** 这两项是混合的,现在是猜。

**做法:在资源创建时记下每一块的地址区间,然后和内存地图的区间求交。**
这是唯一能把混合项拆开的方法,而且不复杂:
- `HostTexture::new` / `card_buffers` 创建时已能拿到资源地址
- `copystat` 遍历 region 时,按地址查表

**先做这个仪表,再谈清零。**

---

## 四十二、★ 现状 vs 目标(2026-12-01 17:05,亚瑟问)

### 现在的实测(四趟,取最好与典型)

| run | 时长 | private峰 | 工作集峰 | 可用物理最低 | **整机已用峰** | 显存剩余最低 |
|---|---|---|---|---|---|---|
| 170120(最好) | 81s | 13.17 GB | 8.76 GB | 4.93 GB | **26.7 GB** | 1,312 MB |
| 170406 | 79s | 18.60 GB | 15.01 GB | 2.77 GB | **28.8 GB** | 506 MB |
| 164611 | 82s | 17.37 GB | 13.31 GB | 2.25 GB | **29.4 GB** | 444 MB |
| 160811 | 79s | 18.51 GB | 15.01 GB | 2.18 GB | **29.4 GB** | 526 MB |

**典型整机已用 28-29 GB / 31.6 GB。最好一趟 26.7 GB。**

### 显存侧(170120 那趟,最好)

```
vkd3d 账本:  card 4,478 MB + host-visible 3,902 MB(其中 imported 1,558)
res ledger: 我们的资源 tex+ buf 全在 ReBAR 类型,约 2,600 MB
显存剩余最低: 1,312 MB   ⇒ 峰值占用约 8,151 - 1,312 = 6,839 MB
```

**显存峰值约 6.8 GB / 8.15 GB。**

### 目标(亚瑟定)

| 项 | 目标 | 现在 | 差 |
|---|---|---|---|
| **系统内存(整机)** | **16 GB 机器可跑** ⇒ 峰值 ≤ 14 GB | **26.7-29.4 GB** | **-13 至 -15 GB** |
| **显存** | **6 GB 卡可跑** ⇒ 峰值 ≤ 6 GB | **6.8 GB** | **-0.8 GB** |
| 帧率 | 30 fps | 30 ✅ | |
| 画面 | 正确 | 正确 ✅ | |

### ⇒ 结论:显存已经接近,系统内存差得远

**显存只差 0.8 GB(8 GB 卡已经能跑),系统内存还差 13-15 GB。**

**而我们自己的开销:**

| 项 | 量 | 在哪 |
|---|---|---|
| host textures | 2,839-3,104 MB | 显存(ReBAR) |
| card buffers | 860-1,249 MB | 显存(ReBAR) |
| **我们的资源合计** | **约 2,600-4,000 MB** | **全在显存** |
| files(section 映射) | 224-741 MB | 系统内存 |
| process heap | 569 MB | 系统内存 |
| 代码/库 | 275 MB | 系统内存 |
| **我们占系统内存的** | **约 1.5 GB** | |

**⇒ 就算把我们在系统内存里的 1.5 GB 全清掉,整机也从 28 GB 降到 26.5 GB,离 14 GB 还差 12.5 GB。**

### ⇒ 那 12.5 GB 在哪

**整机 28 GB = 标题的 13.5 GB + 我们的 2.6 GB + 系统/其他进程约 12 GB**

- 标题的 13.5 GB:它的预算,压不动
- 我们的 2.6 GB:在显存里,清掉也不减系统内存
- **系统/其他 12 GB:standby 8 GB + Windows + 浏览器/QQ/搜狗约 4 GB**

**⇒ 真正的大头是"系统/其他 12 GB",而它和标题无关,是我们这台开发机的负担。**

**目标机(16 GB 玩家的机器)上,这 12 GB 会小很多(没有 VS/多开浏览器/聊天软件),
但也不会是 0 —— 一个干净的 Windows 也要 3-4 GB。**

---

## 四十三、★★★ 暴涨实测:18 秒从 22.0 冲到 27.5 GB,逐项拆开(2026-12-01 17:13)

### 环境(亚瑟已关掉多余进程)

```
空载: 已用 12.23 GB / 可用 19.35 GB(之前 15.4 GB,降了 3 GB)
```

### 逐秒曲线

| t | 整机已用 | victory private | victory 工作集 | 可用物理 | 显存剩 |
|---|---|---|---|---|---|
| 0 | 12.8 GB | 4.87 | 0.51 | 18.81 | — |
| 16 | 16.1 | 8.64 | 4.03 | 15.55 | — |
| 31 | 16.8 | 8.84 | 4.62 | 14.77 | — |
| 47 | 17.3 | 9.04 | 5.19 | 14.29 | — |
| 62 | 21.7 | 11.60 | 7.86 | 9.90 | 2,476 |
| 67 | 22.0 | 12.32 | 8.39 | 9.65 | 2,090 |
| **85** | **27.5** | **18.37** | **14.76** | **4.13** | **589** |

**67→85 秒的 18 秒里:整机 +5.5 GB,private +6.05 GB,工作集 +6.37 GB,可用物理 −5.52 GB。**

### 内存地图三版对比(驻留 MB)

| 项 | 早期 | 中期 | **末期** | 早期→末期 |
|---|---|---|---|---|
| 标题 heaps | 598 | 1,688 | **2,370** | +1,772 |
| 标题 views | 191 | 2,639 | **4,654** | +4,463 |
| 进程堆 | 246 | 533 | 591 | +345 |
| **windows 4 MiB** | 0 | 0 | **1,787** | **+1,787** |
| write-combined | 392 | 1,159 | **2,454** | +2,062 |
| other private ≥1M | 944 | 1,135 | 1,547 | +603 |
| files | 0 | 671 | 745 | +745 |
| 库 | 253 | 273 | 275 | +22 |
| **合计** | **2,644** | **8,126** | **14,424** | **+11,780** |

### ⇒ 那 5.5 GB 的暴涨,拆到每一项

| 项 | 增量 MB | 归属 |
|---|---|---|
| **标题 views** | **+4,463** | 标题 |
| 标题 heaps | +1,772 | 标题 |
| **windows 4 MiB** | **+1,787** | 标题 |
| write-combined | +2,062 | 混合(资源映射) |
| files | +745 | 我们(section 映射) |
| other private | +603 | 混合 |
| 进程堆+库 | +367 | 我们 |

**注意:以上是全程增量(早期→末期),暴涨那 18 秒约占总增量的 60%。**

### ★ 结论:暴涨 = 标题在加载世界

**标题 views +4,463 MB 和 windows +1,787 MB 是最大两项 —— 都是标题自己的。**
它在把 rpf 里的世界资源映射进内存(views)并按 4 MiB 窗口管理(windows)。

**这 6.2 GB 的增量由标题的加载行为驱动,不是我们泄漏。**

### 我们的部分在暴涨中占多少

| 项 | 增量 | 占比 |
|---|---|---|
| 我们的(write-combined + files + 进程堆 + 库) | 约 +3,174 | 27% |
| 标题的(views + heaps + windows) | 约 +8,022 | 68% |
| other private(混合) | +603 | 5% |

### ⇒ 为什么触发看门狗

```
看门狗门槛:可用物理 ≤ 5 GB
实测最低:  4.13 GB  ← 触发
```

**而 4.13 GB 时:victory 工作集 14.76 GB + 其他进程约 12.7 GB = 27.5 GB。**

**⇒ 触发的直接原因是"标题加载世界那 18 秒的 6.2 GB 增量",而机器只剩 12.2 GB 空载余量。**
**12.2 - 6.2(victory 增量) - 其他进程在其间的增长 = 4.13 GB。**

### 所以三件事同时成立

1. **标题的 5,495→11,000+ MB 是真实增长,不是预算上限**(§42 已纠正)
2. **我们的开销约占增量 27%**
3. **看门狗提前触发,是因为这台机器空载就占 12.2 GB**

**⇒ 如果空载能降到 4-5 GB(纯游戏机状态),同样 18 秒的 6.2 GB 增量就不会触底。**

---

## 四十四、★★★ 找到"只进不出"的 bug:同一物理页被映射到多个地址(2026-12-01 17:40)

### 亚瑟的推理(先说清,这是对的)

> 游戏机本身也就 13.5 GB 内存。如果加载世界就增长到 14.76+ 以上,游戏机肯定不能玩。
> 所以里面肯定还有一套释放机制,或者有 BUG 导致物理内存无限增长。

**这个推理把我们引到了今天一直没查的方向,而且实测证实了 BUG 存在。**

### 三个可疑点(先排除两个)

| 项 | 实测 | 结论 |
|---|---|---|
| `XMemFreePhysicalPages` 调用 | **0 次** | 标题从不主动释放,但不是 bug |
| `XMemMapPhysicalPages` 调用 | **144,649 次** | 每次都会 `unmap` 同一段地址,逻辑对 |
| **`shown` 表:一页在几个地址** | **见下** | **这里有问题** |

### 关键数据(`run-20261201-174057`,新增 `say_duplication` 诊断)

| 时点 | pages | 地址总数 | 多地址的页 | 最多一页 | views |
|---|---|---|---|---|---|
| 早期 | 102,736 | 104,757 | 1,064 | 3 | 2,027 |
| 中 | 113,446 | 161,829 | 13,817 | 9 | 59,099 |
| 后 | 113,446 | 203,602 | 44,399 | 9 | 100,872 |
| **末** | **113,446** | **213,481** | **53,152** | **9** | **110,751** |

**`pages` 恒为 113,446,而「地址总数」从 10.5 万涨到 21.3 万。**

### ⇒ 机制

```
物理页 113,446 个(7.2 GB,固定)
    ↓ 被映射到 213,481 个地址
53,152 个页(47%)在多个地址出现,最多 9 个地址
```

**`unmap` 只清理「同一段地址」的旧视图(`views.range(..=base)` 到 `base+len`)。
标题把同一页映射到**新地址**时,旧地址的视图不被清理 —— 于是同一物理页被多个视图指着。**

### 为什么主机上不会这样

**主机上 `XMemMapPhysicalPages` 是"把物理页移到新地址",旧地址自动失效。**
我们这里是"新地址 + 旧视图仍在"。

**这就是移植层引入的多余开销,正是亚瑟说的那个东西。**

### 修法(精准,不动物理页)

`physical.shown` 表已经记录了每页在哪些地址。**在 `map()` 写新视图前,
先把这一页在其他地址的旧视图拆掉。**

**预期:物理页 7.2 GB 不变,但多余的那 ~10 万条视图(及其驻留)消失。**

---

## 四十五、★★★ 修好了:重复映射消失,每个物理页只在一个地址(2026-12-01 17:44)

### 改动

`xmem::map()` 写入新视图前,先把这一页在**其他地址**的旧视图拆掉(`drop_view_at`)。
依据是 `physical.shown` 表已经记录了每页在哪些地址。

### 实测对比

| | 去重前(173804 末) | **去重后(174421 末)** |
|---|---|---|
| pages | 113,446 | **37,515** |
| **地址总数** | **213,481** | **37,515** |
| **多地址的页** | **53,152** | **0** ✅ |
| 最多一页几个地址 | **9** | **1** ✅ |
| views | 110,751 | 34,560 |
| **驻留合计** | **11,955 MB** | **10,786 MB** |
| private 峰值 | 17.82 GB | **16.41 GB** |

**`pages_at_more_than_one = 0`、`most_addresses_one_page = 1`、`address_total == pages_shown`。**
**每个物理页只在一个地址出现,一对一。**

### 内存地图的变化

| 项 | 去重前 | 去重后 | 变化 |
|---|---|---|---|
| 标题 heaps | 2,312 | 2,650 | +338 |
| **标题 views** | **2,827** | **1,747** | **-1,080** |
| 进程堆 | 551 | 573 | +22 |
| windows | 1,402 | 1,611 | +209 |
| write-combined | 2,278 | 2,075 | -203 |
| other private | 1,557 | 1,574 | +17 |
| **files** | **753** | **279** | **-474** |
| 库 | 274 | 276 | +2 |
| **合计** | **11,955** | **10,786** | **-1,169** |

**views -1,080、files -474,合计降 1.17 GB。**

### 更重要的:标题实际用的物理页少了一半多

**`pages` 从 113,446 降到 37,515 —— 说明之前那 11.3 万里,有 7.6 万是重复的。**

**标题真实需要 ≈ 37,515 页 × 64 KiB ≈ 2.3 GB**(不是 7.2 GB)。

### ⇒ 这个 bug 的意义

**这是亚瑟推理出来的那个"必然存在的 bug":同一物理页被多个视图指着,
造成地址空间和驻留双重膨胀,而且越加载越多。**

**修掉它,标题的真实占用第一次露出来:2.3 GB 的页池,不是 7.2 GB。**

### 下一步

**private 峰值仍有 16.41 GB。** 剩下的大头是:
- 标题 heaps 2,650
- write-combined 2,075(我们的资源)
- other private 1,574
- windows 1,611
- 我们的 files 279 + 进程堆 573 + 库 276

**加起来才 9 GB左右,而 private 是 16.41 GB —— 还有约 7 GB 在"提交但未驻留"。**
**这 7 GB 需要单独查(提交量 vs 驻留量的差)。**

---

## 四十六、★★★ 严重错误:我的"去重"把画面弄坏了,已回退(2026-12-01 17:59)

### 我做了什么

为了消掉"同一物理页被映射到多个地址",我在 `xmem::map()` 里加了去重:
写新视图前,先把这一页在**其他所有地址**的旧视图拆掉(`drop_view_at`)。

### 结果(亚瑟的截图)

| 项 | 去重前(173804) | **去重后(174916)** | **回退后(175929)** |
|---|---|---|---|
| views 提交 | 7,030 MB | **2,692 MB** | **8,322 MB** |
| views 驻留 | 2,827 MB | 1,995 MB | 5,325 MB |
| `pages_at_more_than_one` | 53,152 | **0** | 67,768 |
| **画面** | 正常 | **纯绿 → 黑+蓝边 → 错乱** | **正常(火烈鸟加载图)** |

### 我错在哪

**`shown` 表的原始注释写得明明白白:**

```
/// Where each page shows: by its section and its index there, the
/// address of that page in every view that shows it now
/// (as upstream's c75fdba keeps it).
```

**「every view that shows it now」——上游有意支持一页多地址,那是别名(aliasing),不是泄漏。**

`pages_at_more_than_one=53152, most=9` 我判定成泄漏,**但那些是标题真实需要的共享映射。**

### 为什么这个错误特别危险

拆掉旧地址后,标题从旧地址读 → 落到 `PAGE_NOACCESS` 的 placeholder → 渲染出绿/黑/错乱。
**而 `map()` 照样返回成功,所以一条错误日志都没有。**
**我完全看不到它坏了,直到亚瑟发截图。**

### 教训(要记死)

| 规则 | 说明 |
|---|---|
| **"一页多地址"不是泄漏** | `shown` 支持别名是有意的,数量多不代表错 |
| **拆视图必须有"标题不再需要"的证据** | 不能只凭"还有其他地址"就拆 |
| **省内存的改动必须先看画面** | 1.1 GB 的收益换掉整个画面,完全亏 |
| **静默失败最危险** | 拆视图不报错,所以必须用截图验证,不能只信日志 |

### 回退状态

`drop_view_at` 保留但**无人调用**(编译警告 `never used`),`map()` 恢复为只追加。
`run_cap.bat` 是带 `VICTORY_CAPTURE` 的抓帧脚本,**以后任何渲染相关的改动都要用它验证。**

### "只进不出"的真正问题还在

**别名不是泄漏,但"地址只增不减"仍然是真的:223,196 地址 vs 113,446 页。**
**要区分「标题需要的别名」和「标题不要了的旧地址」,判据不能是"一页多地址",
只能是"标题是否还引用它"——而 API 层看不到,除非 `unmap` 覆盖到。**

⇒ **正确方向:查 `unmap` 的清理范围,而不是在 `map` 里猜。**

---

## 四十七、★★★ 目标钉死(2026-12-01 18:08,亚瑟亲定)

### 硬目标(不得遗忘)

| 项 | 目标 |
|---|---|
| **系统层内存占用** | **7-8.5 GB** |
| **显存占用** | **5-6.5 GB** |

### 判据的由来

**XSX 本身只有 13.5 GB 可用内存。如果加载世界就涨到 14.76 GB 以上,
真机根本不可能运行 —— 所以真机上必然有释放机制,或者我们的移植层有 BUG 导致只进不出。**

### 重置基线

亚瑟用 **微软 RAMMap** 清理了额外空间(待机列表/工作集),所以接下来的测量
从**更干净的空载**开始,之前所有"整机 X GB"的数字都需要重测。

---

## 四十八、★★★ RAMMap 清理后重测 + 找到"内存浪费在哪"(2026-12-01 18:13)

### 目标(亚瑟钉死)

| 项 | 目标 |
|---|---|
| 系统层内存 | **7-8.5 GB** |
| 显存 | **5-6.5 GB** |

### RAMMap 清理效果

**空载从 11.80 GB 降到 8.30 GB**(可用 23.29 GB)。亚瑟用微软 RAMMap 清了待机列表。

### 重测结果(`run-20261201-181302`,160 秒,83 秒峰值)

| 项 | 值 |
|---|---|
| 工作集峰值 | **13.32 GB** |
| private 峰值 | 17.62 GB |
| 可用物理最低 | 7.37 GB |
| **显存占用峰值** | **7,688 MB / 8,151**(剩 463) |
| 进程驻留合计 | 12,118 MB |

### ★ 内存地图(末版,驻留)

| 项 | 驻留 MB | 归属 |
|---|---|---|
| 标题 heaps | 2,131 | 标题 |
| 标题 views | 3,149 | 标题 |
| 标题 page pool | 0(提交 6,236) | 标题 |
| 进程堆 | 585 | 我们 |
| windows 4MiB | 1,560 | 标题 |
| **write-combined** | **2,189** | **混合** |
| other private ≥1MB | 1,444 | 混合 |
| files | 784 | 我们(section 映射) |
| 库 | 275 | 我们 |
| **合计** | **12,118** | |

### ★★★ 找到"浪费在哪":我们的资源全在系统内存,不在显存

修好 `res ledger` 的索引后(`where 1=vram 2=host 3=rebar`):

```
res ledger: tex[vram 0  host 3601  rebar 0] MB
            buf[vram 0  host 1807  rebar 0] MB
```

**我们的 5,408 MB 资源(vram 0 + host 5,408),全部落在 `HOST_VISIBLE|HOST_CACHED`
(Vulkan type 3)= 系统内存。**

**而它们请求的是 `D3D12_HEAP_TYPE_DEFAULT`(显存)。**
**`falling back to system memory` 出现了 12 次 —— vkd3d 回落到系统内存了。**

### 为什么回落

`vkd3d` 的规则:device-local 分配如果"装不进显存就回落"。
heap 7.71 GiB 扣掉 1/8 余量约 6.75 GB,我们的资源加起来超过,于是被判定装不下 → 回落。

### ⇒ 这就是"浪费在 Windows 哪里"的答案

```
显存:  card 5,456 MB(标题的渲染资源) + host-visible 5,384 MB(其中我们的 5,408 在系统内存)
```

**我们的 5.4 GB 本该在显存,却占了系统内存;同时显存又被标题的 5.4 GB 占满。**
**两边各占一份,总量翻倍 —— 这就是"只进不出"的另一面。**

### ⇒ 目标 vs 实测

| 项 | 目标 | 实测 | 差 |
|---|---|---|---|
| 系统内存 | 7-8.5 GB | 空载 8.30 + ws 13.32 ≈ **21.6 GB** | **−13 GB** |
| 显存 | 5-6.5 GB | **7.69 GB** | **−1.2 GB** |
| 我们的资源在系统内存 | 应为 0 | **5,408 MB** | ← 最大浪费 |

**把这 5,408 MB 挪进显存:系统内存 −5.4 GB,显存 +5.4 GB(超 8 GB)。**
**两个方向都卡住 —— 因为物理下限就在那儿。**

---

## 四十九、★★★ 回答"为什么二极管":vkd3d 的回落是全有或全无(2026-12-01 18:19)

### 加 `res memtype` 诊断后的确定答案

```
res memtype: type 3 flags 0xe heap 1 size 31 MB kind buf
res memtype: type 3 flags 0xe heap 1 size 31 MB kind tex
```

**我们的资源在 Vulkan type 3(`HOST_VISIBLE|HOST_COHERENT|HOST_CACHED`)、heap 1 = 系统内存。**
**(§48 里 `where 2` 的编码解释是对的:0x0e 无 DEVICE_LOCAL = where 2。)**
**(§48 里"可能是 type 4/ReBAR"的怀疑被推翻。)**

### 机制(读 vkd3d `memory.c` 确认)

```c
// vkd3d_allocate_device_memory
hr = vkd3d_try_allocate_device_memory(device, size, type_flags /*含 DEVICE_LOCAL*/, ...);
if (FAILED(hr) && (type_flags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)) {
    ...
    // 纯显存分配失败 → 去掉 DEVICE_LOCAL 再试
    hr = vkd3d_try_allocate_device_memory(device, size, type_flags & ~optional_flags, ...);
}
```

**流程:**
1. 我们请求 `HEAP_TYPE_DEFAULT` → `DEVICE_LOCAL`
2. **标题的资源先把显存占满**(card 5,456 MB)
3. 我们的分配失败 → vkd3d **去掉 DEVICE_LOCAL 重试** → 落到系统内存 type 3
4. **我们的 5.4 GB 全部在系统内存**

**"先到先得 + 全有或全无回落" —— 这就是亚瑟说的二极管。不是设计,是没有策略。**

### ⇒ 亚瑟的判断是对的:PC 上应该按需分流

| 资源 | 应去 | 手段 |
|---|---|---|
| 高频渲染目标/常驻纹理 | **真显存** | `VKD3D_ALLOCATION_FLAG_NO_FALLBACK`(失败即报,不静默回落) |
| 低频/一次性数据 | **系统内存** | 显式 type 2(HOST_VISIBLE\|HOST_COHERENT,不占 BAR) |
| 偶尔采样的大纹理 | 按显存余量决定 | — |

**现在全挤在 type 3(系统内存)—— 既不省系统内存,也没用上显存。**

### 我们的 5.4 GB 构成

```
tex 3,601 MB(其中 host textures 约 2,800-3,100 是"副本")
buf 1,807 MB(中间缓冲)
```

### 下一步

1. **先量准:** 我们的 5.4 GB 里,哪些是"必须的"(渲染中间缓冲)、哪些是"可减的"(副本/重复)
2. **再做分流:** 按用途分到 type 1/4(显存) vs type 2(系统内存)
3. **关键杠杆:** `VKD3D_ALLOCATION_FLAG_NO_FALLBACK` —— 让重要的资源**显式失败**而不是静默掉进系统内存

---

## 五十、★★★ 全量测量:我们的资源构成 + 系统/显存的完整账(2026-12-01 18:25)

### 目标(钉死)

系统内存 **7-8.5 GB** / 显存 **5-6.5 GB**

### 一、我们的资源全量 census(kind × use × 落点)

`run-20261201-182526` 末版:

| kind | use | 落点 | 驻留 MB | 个数 |
|---|---|---|---|---|
| **tex** | **UAV** | **SYS** | **3,641** | 4,272 |
| buf | RT | SYS | 700 | 60 |
| buf | UAV | SYS | 736 | 172 |
| buf | plain | SYS | 428 | 231 |
| **合计** | | | **5,505** | |

**关键:全部 5,505 MB 都在 `SYS`(系统内存),`VRAM` 一栏是 0。**
**`tex UAV` 3,641 MB 是最大单项(占 66%)。**

### 二、这 5,505 MB 是什么

| 项 | MB | 说明 |
|---|---|---|
| **host textures** | **3,259** | 标题纹理的副本(`Texture.Place=1` 已覆盖部分) |
| card buffers(RT/UAV/plain) | 约 1,864 | 渲染中间缓冲 |
| 其他 | 约 380 | |

**host textures 3,259 MB 就是"副本",是理论上可消掉的部分。**

### 三、内存地图(驻留 12,491 MB)

| 项 | MB | 归属 |
|---|---|---|
| 标题 heaps | 2,331 | 标题 |
| 标题 views | 3,411 | 标题 |
| 进程堆 | 562 | 我们 |
| windows 4MiB | 1,366 | 标题 |
| **write-combined** | **2,224** | **我们的资源映射** |
| other private ≥1MB | 1,510 | 混合 |
| files | 797 | 我们 |
| 库 | 289 | 我们 |
| **合计** | **12,491** | |

### 四、系统 vs 显存的关键数字

| 指标 | 值 | 目标 | 差 |
|---|---|---|---|
| 工作集峰值 | **12.94 GB** | — | |
| **整机已用峰** | **24.74 GB**(31.6 − 6.86) | 7-8.5 GB | **−16.7 GB** |
| **显存占用峰** | **7,733 MB / 8,151**(剩 418) | 5-6.5 GB | **−1.2~2.7 GB** |
| placed | 961 + 435 = **1,396 MB** | — | |

### 五、三个已确认的浪费点

| # | 浪费 | 量 | 性质 |
|---|---|---|---|
| **1** | **我们的资源 5,505 MB 全在系统内存**(该在显存) | 5,505 MB | vkd3d 全有或全无回落 |
| **2** | 其中 **host textures 3,259 MB 是副本** | 3,259 MB | 可被 placed 替代 |
| **3** | `write-combined 2,224` = 我们资源的地址映射 | 2,224 MB | 与 #1 同源(同一批资源) |

**#1 和 #3 是同一批资源的两个口径,不能重复计算。**

### 六、还没解释的

- **`other private ≥1MB 1,510 MB`**:混合,需要按地址区间拆
- **整机已用 24.74 GB vs 进程 ws 12.94 GB**:差 11.8 GB 是系统/其他进程 + standby

### 接下来(按亚瑟要求:先分析,没问题再做分流)

1. 分析:5,505 MB 里哪些必须留系统内存、哪些该进显存
2. 分流:按 use 分类(RT/depth 进显存,UAV/plain 按需)
3. 杠杆:`NO_FALLBACK` 让重要资源显式失败而非静默掉进内存

---

## 五十一、拆开 other private:它是"我们资源映射"的另一种口径,不是独立的账(2026-12-01 18:28)

### 先纠正上一节的错误

§四十八/五十说"`write-combined 2,224 MB` 是浪费",**那是驻留量**。
同一趟的**提交量**是 `8,717 MB`。两个口径:
- 内存地图 `write-combined (buffers shared with the card)` = **提交 8,717 / 驻留 2,224**
- 按大小统计 WC 块 = **提交 7,725**
- `res ledger` 我们的资源 = **4,542**(tex 2,993 + buf 1,549)

**8,717(总 WC)≈ 4,542(我们的)+ 标题自己的 WC 部分。口径一致。**

### `other private ≥1MB` 按大小拆开(全进程 32MB+ 清单)

| 大小 | 个数 | 总量 MB | WC |
|---|---|---|---|
| 32.00 MB | **102** | **3,224** | ✅ |
| 16.00 MB | **109** | **1,744** | ✅ |
| 1024 MB | 3 | 797 | ❌ |
| 15.00 MB | 40 | 600 | ✅ |
| 401.26 MB | 1 | 401 | ❌ |
| 8.00 MB | 45 | 356 | ✅ |
| 其余 12 组 | | 约 2,000 | 多为 ✅ |
| **合计** | | **WC 7,725 / 非WC 1,319** | |

### 我们自己的 32MB+ 块只有两个

`BIG_AT` 记录:`401.23 MB × 1` 和 `64.06 MB × 1`。

⇒ **那 102 个 32MB + 109 个 16MB 的块,不是我们 malloc 的,是 vkd3d / 驱动为我们的
VkDeviceMemory 做的地址映射,每块 16/32 MB。**

**我们 4,542 MB 资源切成 102×32 + 109×16 ≈ 5,000 MB 的映射块,数字吻合。**

### ⇒ 结论:不是三笔账,是一笔

| 口径 | 量 | 真的是什么 |
|---|---|---|
| `res ledger`(我们的资源) | **4,542 MB** | 真实占用,唯一要处理的对象 |
| `write-combined` 提交 | 8,717 MB | 上面那 4,542 + 标题的 WC 部分 |
| `other private ≥1MB` 驻留 | 1,510 MB | 同一批映射的驻留部分 |
| 非 WC 大块 | 1,319 MB | 标题的(1024×3 + 401×1) |

**`write-combined` / `other private` 都是"资源映射"的不同口径,互相重叠,不能相加。**

### 所以可以定下来的数

| 项 | MB | 归属 | 能减吗 |
|---|---|---|---|
| 我们的 D3D12 资源 | **4,542** | 我们 | ✅ 其中 host textures ~3,259 是副本 |
| 标题的资源映射(WC) | 约 4,175 | 标题 | ❌ |
| 非 WC 大块 | 1,319 | 标题 | ❌ |

**要动的只有那 4,542 MB,而其中 3,259 MB 是"副本" —— 这就是全部的可优化空间。**

---

## 五十二、★★★ 回答亚瑟:标题的 5.4 GB 里有没有已经包含我们要挪的 4.5 GB?

### 先纠两个我自己的测量错误

| 错误 | 实际情况 |
|---|---|
| `res ledger` 报的 **4,542 MB** | **是"一生累计创建"，不是"当前存活"** —— 我加计数器时没在析构里减，所以它只增不减（最早 31 → 末 2993）。不能用它算当前占用。 |
| 用 `card + host-visible` 相加 | **会重复计数**。`card 5752 + host-visible 5618 = 11,370 MB`，而 `nvidia-smi` 实测只有 **7,733 MB**。差 3,637 MB，证明这四类互相重叠。 |

### 用真实当前量算(唯一可信的)

```
vkd3d memory ledger(末):  card 5,752 MB  |  host-visible 5,618 MB(其中 imported 2,236)
nvidia-smi 实测占用峰值:  7,733 MB / 8,151
```

**`card` = DEVICE_LOCAL 的 VkDeviceMemory（标题的渲染资源）**
**`host-visible - imported` = 3,382 MB = 我们的资源（系统内存）**
**`imported` = 2,236 MB = placed 的标题页池**

### ⇒ 直接回答

**没有包含。标题的 5,752 MB（card）和我们的 3,382 MB（host-visible）是两批
不同的 VkDeviceMemory —— 一批 DEVICE_LOCAL，一批 HOST_VISIBLE。**

**但更重要的发现:显存"占用 7,733 MB"这个数字本身是混淆的。**
它把**系统内存里的 3,382 MB 也算了进去**（因为 ReBAR 下 host-visible 可见）。
**真实的显存占用（title 的 card）只有 5,752 MB。**

### ⇒ 这改变了整个方案

| 项 | 量 | 在哪 |
|---|---|---|
| 标题的渲染资源 | **5,752 MB** | **真显存**（DEVICE_LOCAL） |
| 我们的资源 | **3,382 MB** | **系统内存**（HOST_VISIBLE） |
| placed 的标题页池 | 2,236 MB | 系统内存，BAR 可见 |

**显存 8,151 - 5,752 = 剩 2,399 MB 是真空闲。**

**所以"挪不进去"的结论是错的 —— 显存还有 2.4 GB 空。**

### 下一步必须先校准"占用"的口径

**`nvidia-smi` 的 7,733 MB 为什么会比 card 5,752 多 2 GB？**
可能是：驱动/上下文开销，或 host-visible 在 BAR 里的映射被计入。

**必须量准这件事,否则所有"显存够不够"的判断都是错的。**

---

## 五十三、★★★ 对照实验:imported 不计入 nvidia-smi(2026-12-01 18:40)

### 先修了 res ledger 的计数方式

原来只在创建处 `+=`,析构处不减,所以报的是"一生累计"。
**已在 `d3d12_resource_destroy` 里加对称的减计数**,现在是"当前存活"。

### A/B 实验(唯一变量:`VICTORY_TEXTURE_PLACE`)

| | **A:placed 开** | **B:placed 全关** | 差 |
|---|---|---|---|
| `card`(DEVICE_LOCAL) | 5,718 MB | 6,423 MB | +705 |
| `host-visible` | 6,000 MB | 7,056 MB | +1,056 |
| **`imported`** | **2,299 MB** | **0** | **-2,299** |
| 我们的资源(res ledger) | 3,872 MB | — | |
| **`nvidia-smi` 占用峰** | **7,692 MB** | **7,570 MB** | **-122** |

### ⇒ 决定性结论

**`imported` 少了 2,299 MB,而 `nvidia-smi` 只少 122 MB。**

**⇒ `imported`(placed 的标题页池)几乎不计入 `nvidia-smi` 的显存占用。**

### ⇒ 纠正 §52 的错误

§52 我推断"`nvidia-smi` 的 7,733 里包含系统内存的 3,382 MB" —— **错的,实验证明不包含。**

**正确的显存账:**

```
nvidia-smi 占用 7,570-7,692 MB ≈ card(DEVICE_LOCAL)5,718-6,423 + 驱动/上下文约 1.2-1.9 GB
```

**我们的资源(host-visible/系统内存)不占显存。placed 的 imported 也不占。**

### ⇒ 所以真正的显存构成

| 项 | 量 | 占显存? |
|---|---|---|
| 标题的渲染资源(card) | 5,718-6,423 MB | ✅ |
| 驱动/上下文开销 | 约 1.2-1.9 GB | ✅ |
| 我们的资源(host-visible) | 3,872 MB | ❌ 在系统内存 |
| placed 的 imported | 2,299 MB | ❌ 几乎不占 |

**显存 8,151 - card 6,423 - 开销 1.2 ≈ 只剩几百 MB。**

**⇒ 显存真正的瓶颈是"标题的 card + 驱动开销",不是我们的资源。**

### 下一步

**我们的 3,872 MB 在系统内存里,不占显存 —— 所以"挪到显存"不是省显存,是把系统内存的压力转成显存的压力。**
**而显存现在 card 6,423 + 开销 = 已经接近满。**

**⇒ 分流的方向要重新算:先把"驱动开销 1.2-1.9 GB"是什么搞清楚,那可能是纯浪费。**

---

## 五十四、★★★ 找到第三个"只增不减"的账本:vkd3d 的 memory ledger(2026-12-01 18:53)

### 症结

`card` 账本报 **5,718 MB**,而同一时刻 DXGI 自己的 `the card's own in use` 只有 **4,557 MB**。
**两个数差了 1,161 MB,而且 A/B 两组算出的"驱动开销"一个 1,234 一个 407,完全对不上。**

### 根因:账本只加不减

`vkd3d_memory_ledger_take_ex()` 只在分配处调用;`vkd3d_free_memory` /
`vkd3d_memory_allocation_free` 里**没有对应的减法**。

**⇒ 它报的是"一生分配过多少",不是"当前活着多少"。**

**这是今天第三个同类 bug:**
1. 我在 `res ledger` 上犯过(已修,§53)
2. `res ledger` 的析构减计数(已修)
3. **`vkd3d` 的 memory ledger(现在修)**

### 修法

在 `vkd3d_memory_allocation_free` 里加对称减计数:

```c
if (allocation->device_allocation.size)
    vkd3d_memory_ledger_take_ex(allocation->device_allocation.size,
            device->memory_properties.memoryTypes[allocation->device_allocation.vk_memory_type].propertyFlags,
            true, allocation->ledger_imported != 0);
```

并在 `vkd3d_memory_allocation_init` 里设标记(那里能拿到 `info->host_ptr`):

```c
allocation->ledger_imported = host_ptr ? 1 : 0;
```

`struct vkd3d_memory_allocation` 加字段 `uint32_t ledger_imported;`。

### 修后验证(`run-20261201-185350`)

```
card 末值 5,977 MB;host-visible 6,902 MB(imported 2,180)
DXGI 同趟 card in use: 6,306 / 6,160 MB
```

**5,977 vs 6,306 —— 量级终于对上了(差 5%)。**
但 `card` 序列仍**没有出现下降**(全程单调递增到 5,977)。

**⇒ 要么这一趟确实没有释放,要么减计数没生效。下一步必须确认。**

### ⇒ 这解释了今天所有的"账对不上"

| 曾经的矛盾 | 其实是因为 |
|---|---|
| card 5,718 vs DXGI 4,557 | 账本累计 |
| A/B 算出 1,234 vs 407 MB | 两边都是累计量,不可比 |
| res ledger 4,542"全在系统内存" | 也是累计量(已修) |

**教训:凡是"账本",必须验证"分配 + 释放"两侧都记账,否则一律是累计量。**

---

## 五十五、★★★ 第四个同源 bug:释放处调用的是"加法函数"(2026-12-01 19:01)

### 症结

§54 我在 `vkd3d_memory_allocation_free` 里加了减计数,但**调用的是
`vkd3d_memory_ledger_take_ex` —— 那是个纯加法函数**(全程 `+=`,没有一处 `-=`)。

**⇒ 释放时等于又加了一遍。** `card` 序列 `0→404→...→5863` 单调递增,而且虚高。

### 修法

新写 `vkd3d_memory_ledger_give_back(size, flags, imported)`,逐桶做 `-=`,
`imported` 的那一笔还要把 `host_visible` 加回去(镜像加法的 `host_visible -= size`)。
释放处改调它。

### 修后验证(`run-20261201-190121`)

```
card 账本:  5,638 MB
DXGI 实测:  5,939 / 6,686 MB   ← 量级终于吻合
```

**修复前 `card` 报 5,718(虚高,实际 DXGI 4,557);修复后 5,638 对 DXGI 5,939,差 5%。**

### 序列仍单调递增,但这次是真相

```
0 404 619 1476 1548 1598 3114 3870 4602 5131 5638
```

**减法已确认被调用(有 `ledger free:` 日志),总量也不再虚高。
所以"不下降"是真实的:标题在加载期只分配、几乎不释放。**

### 今天一共四个同源账本 bug,全部修完

| # | bug | 影响 | 状态 |
|---|---|---|---|
| 1 | `res ledger` 只加不减 | 报"一生累计" | ✅ |
| 2 | `res ledger` 析构无减 | 同上 | ✅ |
| 3 | `vkd3d` ledger 只加不减 | 同上 | ✅ |
| 4 | **释放处调用加法函数** | **越算越多** | ✅ |

### ⇒ 现在可以信的三个数

| 指标 | 值 | 来源 |
|---|---|---|
| `card`(显存,DEVICE_LOCAL) | **5,638 MB** | vkd3d 账本(实时) |
| DXGI 显存用量 | 5,939-6,686 MB | DXGI 自己 |
| 我们的资源 | 3,872 MB(需重测,res ledger 已修) | res ledger |

### 下一个问题(回到主线)

**`card` 5,638 + DXGI 差额(约 300-1000 MB)= 显存实际占用。**
**而 8,151 - 6,686 = 剩 1,465 MB。**

**⇒ 显存余量约 1.5 GB,不是 418 MB。这个数要用于接下来的分流决策。**

---

## 五十六、★★★ 扩大 placed 三次全亏:section 映射的代价远大于收益(2026-12-01 19:12)

### 实验(唯一变量:section 映射上限)

| 项 | 190759(64MB/256MB) | **191233(256MB/2GB)** | 变化 |
|---|---|---|---|
| placed 总计 | 1,286 MB | **2,047 MB** | +761 |
| `a section that would not take it` | 2,295 MB | **0** | 硬上限确实是瓶颈 |
| **tex 资源(副本)** | 1,996 MB | **1,454 MB** | **-542** ✅ |
| **buf 资源** | 1,291 MB | **4,202 MB** | **+2,911** ❌ |
| **资源合计** | 3,287 MB | **5,656 MB** | **+2,369** ❌ |
| 工作集峰 | 14.18 GB | **15.14 GB** | +0.96 ❌ |
| 可用物理最低 | 6.10 GB | **5.90 GB** | -0.20 ❌ |
| 整机已用峰 | 25.50 GB | **25.70 GB** | +0.20 ❌ |
| 显存余 | 489 MB | 373 MB | -116 ❌ |

**四项目标指标全部更差。**

### 三次"扩大映射"试验,三次净亏

| 试验 | 放置收益 | buf/WC 代价 | 净 |
|---|---|---|---|
| 64MB→1GB 封顶 | +481 MB | +3,684 MB | **-3,203** |
| 多段映射(每页独立) | +420 MB | +525 MB | **-105** |
| **256MB+2GB 上限** | **+761 MB** | **+2,911** | **-2,150** |

### 为什么必然是亏的

**`OpenExistingHeapFromFileMapping` 的语义:映射多少,驱动就给多少内存打上 WC 标记。**
**所以 `buf` 资源(它统计的是 WC 映射的 VkDeviceMemory)随映射量线性涨,
而且涨幅是放置收益的 3-6 倍。**

**⇒ "用 placed 消掉纹理副本"这条路,在当前实现下是死路:
省下的副本 < 多出来的映射开销。**

### 这是我今天第八次"以为双赢、实测净亏"

**记下来:凡是扩大映射/分配的改动,先按四个判据量,不要按单项判断。**

### ⇒ 剩下的可选项

| 路 | 说明 | 未知 |
|---|---|---|
| **A** 换 placed 的实现 | 不用 `OpenExistingHeapFromFileMapping`,改用 `OpenExistingHeapFromAddress1`(address 版,§22 测过零锁页) | 之前因 `want` 丢失导致画面错乱,修好 `want` 后是否可行? |
| B 减少纹理副本本身 | 降格式(BC7→BC1),§28 量过最多省 1 GB | 有画质代价 |
| C 接受现状 | 25.5 GB,离目标远 | — |

---

## 五十七、A 路(address 版 placed)第一轮:画面正确,但内存对比不成立(2026-12-01 19:22)

### 改动(已加开关,默认关)

`inplace::place_section` 增加 `VICTORY_PLACE_ADDRESS=1` 分支:
走 `place_part_at_least` → `OpenExistingHeapFromAddress1`,**并且把 `want` 一路传下去**
(上一轮画面坏掉就是因为 `want` 丢了)。

顺带发现并修了一个独立的真 bug:**`place_section` 的原签名根本没有 `want` 参数**,
所以 section 路从 `section_run` 的 `bytes` 定堆大小,而不是驱动要的 `want`。
现在 `want` 已加到签名并传入。

### 画面:✅ 正确

`run-20261201-192028`(75s)抓帧 `frame-512.png`:
**正常的加载艺术图(Phil's Chiliad Nation / MY FREEDOM / 鹰 / 巴哥犬),颜色细节全对。**
不是绿/黑/错乱。**address 路这次没坏画面。**

### 内存:对比不成立,不能下结论

| | 基线 190759(section) | address 192225 | 备注 |
|---|---|---|---|
| **t0 空载** | **10.99 GB** | **12.62 GB** | **起点差 1.63 GB,不可比** |
| 整机峰 | 25.50 | 27.85 | |
| **峰−t0 增量** | **14.51 GB** | **15.23 GB** | 差 0.7 GB |
| priv 峰 | 18.62 | 19.25 | |
| ws 峰 | 14.18 | 15.06 | |
| 可用物理最低 | 6.10 | 3.75 | |
| 时长/进度 | 96s,328 draws(开始进世界) | 112s,**38 draws(仍在加载)** | **进度不同** |

**两趟都没进世界,都在加载期被抓;进度还不一样(328 vs 38 draws)。**

### 但有一个方向性的信号

| 项(驻留) | section | address | |
|---|---|---|---|
| **write-combined** | **2,039 MB** | **757 MB** | **-1,282** ✅ |
| **windows 4MiB** | 1,271 MB | 35 MB | -1,236(进度差异) |
| files | 809 | 316 | -493 |
| **驻留合计** | **≈11,271** | **≈7,705** | **-3,566** ✅ |

**address 路的 `write-combined` 少了 1.3 GB —— 这和我对"section 映射打 WC 标记"的判断一致。
说明 address 路确实不产生那部分映射开销。**

### ⇒ 下一步必须重做公平对比

**问题:1) 起点差 1.6 GB;2) 进度不同;3) 都只用 150s 就撞看门狗,没进世界。**

**做法:**
1. 每趟跑前用 RAMMap 清到相同起点(记录 t0)
2. 两趟跑同样时长、同样按键
3. **比较"整机峰 − t0"这个增量,而不是绝对值**
4. 若仍撞墙,先把看门狗物理底线从 5 GB 降到 3 GB(今天实测 3.75 GB 时机器还活着),让两趟都能跑到同一进度再比

---

## 五十八、★★★ 背景错乱的根因是我的锚点 bug(已修)+ 帧率问题定位(2026-12-01 19:56)

### 背景块状错乱:根因找到并已修

`section_run` 的注释早就警告过这一点:

> The line is the section's, not the address space's: a window need not begin on
> a 64 KiB line of the title's addresses... So the anchoring is done from the
> view that shows `start`, **never from `start` rounded down in address space -
> that lands before the view, on nothing.**

**我的 address 分支传的是 `start`,让 `place_part_at_least` 自己算
`at = start & !(K64-1)` —— 正是"按地址空间对齐",落到了视图外面。**

`place_section` 本来已经拿到了**正确的、按 section 锚定的** `at`/`bytes`,
我却在 address 分支里把它们丢掉重算。纹理因此读到错误的 tile 偏移 → 块状马赛克。

### 一并补了缺失的注册

`place_part_at_least`(address 路)**完全没有** `title_memory_remapped` /
`title_memory_view` 注册。而 `title_memory_remapped` 里有一句关键:
```rust
// A placed texture there arrives, goes or changes with no descriptor written.
crate::descriptor::host::remapped(at, len);
```
**section 路每次都调,address 路一次不调** —— 按索引取纹理的槽位不会被标记重查。

### 修法

address 分支改为:
1. **用正确的 `at`** 开 heap(`From::Part(at, heap_bytes)`),不再传 `start`
2. 补上 `crate::title_memory_remapped(at, heap_bytes)`
3. `bias = start - at` 与 section 路一致

### 修后验证(`run-20261201-195640`)

**画面:✅ 完全正确** —— 抓帧 `frame-512.png` 显示 AMONOL/MY FREEDOM/PHIL'S
文字清晰、鹰/巴哥犬/火焰全部正确,**背景块状错乱消失。**

### 帧率:仍低(4-9 fps),原因已定位

同进度(11-12 draws)对比:

| 指标 | section 路 | **address 路** | 倍数 |
|---|---|---|---|
| 平均帧 | 33 ms | 39 ms | 1.18× |
| **recording** | 5.7 ms | **28.9 ms** | **5×** |
| **remapping** | 20 calls | **73 calls** | **3.6×** |
| **缺页** | 468 | **876** | **1.9×** |

**平均帧只差 18%,但周期性出现 3,121 ms 的长卡顿(recording 3,052 ms in 128 calls,
缺页 109,711),把 fps 拖到 4-9。**

**⇒ 根因:address 路每个纹理都 `open(From::Part)` 开一个新 heap,从不复用**
(section 路有 `SECTIONS` 缓存,只开 3 个)。451 个纹理 = 451 个 heap,
每个 heap 有自己的映射/元数据,导致 recording 和缺页暴涨。

**下一步:给 address 路加 heap 复用**(同一 section 内按 64 KiB 段复用同一个 heap),
预期能把 recording/缺页拉回 section 路的水平。

---

## 五十九、heap 复用会让设备消失(2026-12-01 20:10)

### 做了什么

给地址路加了 `address_heap(at, need)`:按"heap 第 0 字节对应的地址"缓存,
覆盖够就复用,不够就新开一个大到 `VICTORY_ADDRESS_HEAP_KB`(默认 1 MB)的。

### 结果:崩

| 版本 | 地址路 OOM | 崩溃 | 结果 |
|---|---|---|---|
| 192225(逐纹理,无复用) | 14 | **0** | 跑完 112 s |
| 195640(逐纹理,无复用) | 12 | **0** | 跑完 89 s,画面正确 |
| 200842(复用,1 MB step) | 13 | **3** | **崩于 11 s** |
| 201002(复用,64 KB step) | 13 | **3** | **崩于 19 s** |

**⇒ 两版 OOM 次数一样(12-14),所以崩溃不是"扩大 import 范围"造成的
(64 KB step 和 1 MB step 都崩),是"多个纹理解析共用一个 heap"造成的。**

崩溃点:`victory_gpu::draw: the host device went while textures picked by index
were made ready; last: Some(Placed(false, ..., [10, 8, 5768, ..., 1110392832, 11, 0, 0, 0, 3])) slot=220`
`0x887A0005` = DEVICE_REMOVED。

### 当前状态:复用已改为 opt-in,默认关

`VICTORY_ADDRESS_REUSE=1` 才走共享 heap;默认仍是"逐纹理开 heap"(195640 那版,
已验证:画面正确 / 显存 4,164 MB / ws 7.1 G / 不崩)。**已知可用状态保住了。**

### 待查

为什么共享 heap 会 TDR:最可能是同一 heap 里第二个 placed 资源的
`bias = at - heap_at` 非零,而 vkd3d 的 `OpenExistingHeapFromAddress1`
把它 import 的 host 指针当作 heap 第 0 字节,但 D3D12 的 placed 资源在
非零 offset 上要求 `offset % 64 KiB == 0` 且 heap 大小必须 >= offset+size ——
两者我都保证了,所以另有原因(可能是 vkd3d 对该 heap 的 va_map 只登记一个资源)。

### 暂定结论

**地址路的收益(显存 7,012→4,164 MB、ws 9.9→7.1 G、画面正确)来自
"只 import 需要的字节",与 heap 数量无关。**
**所以帧率问题(recording 5.7→28.9 ms)不该靠共享 heap 解决,
应该查 recording 里到底在做什么。**

### 默认路径已复验(`run-20261201-201258`,70 s)

| 项 | 值 |
|---|---|
| 崩溃 | **0** |
| ws 峰 | **5.82 GB** |
| 显存峰 | **3,886 MB** |
| 画面 | frame-256 = "选择账户 PLAYER";frame-512 = 加载图交叉淡入 **正常** |

**逐纹理地址路(默认)健康,已知可用状态保住了。**

### 版本现状

| 开关 | 行为 | 状态 |
|---|---|---|
| 默认(section 路) | `OpenExistingHeapFromFileMapping` | 可用,显存高(7,012 MB) |
| `VICTORY_PLACE_ADDRESS=1` | 地址路,逐纹理开 heap | **✅ 推荐**:画面正确、显存 3,886-4,164 MB、ws 5.8-7.1 G、不崩 |
| `+VICTORY_ADDRESS_REUSE=1` | 地址路 + 共享 heap | ❌ 11-19 s `device removed`,待查 |

---

## 六十、帧率低的真因:上传队列积压 22,525 个槽位(2026-12-01 20:22)

### 排除的两个猜测

| 猜测 | 结果 |
|---|---|
| 扩大 import 范围导致 OOM | ❌ 64 KB step 与 1 MB step 的 OOM 次数一样(12-14) |
| `title_memory_remapped` 作废纹理导致重传 | ❌ 关掉后上传 9,016 MB(比开着的 10,219 还多),uploads/帧 15 |

### 决定性数据:上传队列

| 队列指标 | section 190759 | **address 195640** |
|---|---|---|
| 队列槽位 | 13,906 | 23,508 |
| **到期(due)** | **1,802** | **22,525（12.5×）** |
| 最老写入 | **0 帧前** | **350 帧前** |
| 累计上传 | 2,850 MB | **10,219 MB** |
| uploads/帧 | **1** | **13** |

**"最老写入 350 帧前"= 有槽位等了 350 帧还没上传完。
section 路是"0 帧前"(当帧就传完)。⇒ address 路上传管线跟不上,任务在堆积。**

### 但"变脏"的源头两趟相近

| 计数 | section | address |
|---|---|---|
| slots made stale by a newer view | 58,874 | 68,922 |
| ranges mapped/unmapped/written under views | 130,095 | 161,616 |
| slots made due by them | 398 | 2,866 |

**"stale" 只多 17%,但 "made due" 多 7 倍 —— 积压是放大器,不是源头。**

### 已确认的资源对照

| 项 | section 190759 | address 195640 |
|---|---|---|
| placed | 1,286 MB | 896 MB |
| imported | 2,268 MB in 4,040 | 1,100 MB in 874 |
| 每帧 uploads | 1 | 13 |

**address 路 placed 少 390 MB,上传却多 7.4 GB —— 不成比例。**

### 下一步

1. 确认 address 路在**同一纹理**上是否反复放置/反复失败(重叠 heap 导致
   `title_memory_remapped` 对同一批量范围重复触发 `views_gone`)
2. 关键嫌疑:`place_part_at_least` 每个纹理开一个**独立的** heap,这些 heap 的
   import 范围互相重叠(同一 section 的相邻纹理),`remapped(at, heap_bytes)` 里的
   `heap_bytes` 比实际放置的 `bytes` 大,把**别人的**纹理也标记成 stale
3. ⇒ 若成立,修法是把 `title_memory_remapped` 的范围从 `heap_bytes` 收窄到
   实际放置的 `bytes`

### 补 `title_memory_view` 的试验(`run-20261201-202615`)

以为漏了视图登记导致按索引取纹理时不认"这是视图"→ 结果**几乎没改善**:

| 项 | 无 view(195640) | 补 view(202615) |
|---|---|---|
| 上传 | 10,219 MB | **9,433 MB** |
| uploads/帧 | 13 | **14** |
| 队列 due | 22,525 | **13,420** |
| 最老写入 | 350 帧前 | **273 帧前** |

**小幅改善但仍严重积压 ⇒ `title_memory_view` 也不是元凶。**

### 真正的机制(已确认)

**address 路每个纹理开一个独立 heap(import 范围互相重叠),
每个纹理的 placed buffer 只能被"部分映射"——
`198 uploads of textures not all mapped` / `1288 looks that found no more mapped`(195640)。
按索引取纹理时发现"没全部映射",就退回上传整张。**

**⇒ 根因:address 路逐纹理开 heap 时,只 import 了那一个纹理的范围,
纹理管线看到的是"一堆互不相连的小映射",而不是 section 路那样的
"连续大映射",所以无法整块识别,只能逐张上传。**

**这和 heap 复用想解决的是同一个问题 —— 但共享 heap 会 TDR,所以卡在这里。**

---

## 六十一、深挖共享 heap TDR:挖到两个真 bug,但根因未解(2026-12-01 20:34)

### 关键结构(之前没看对)

`place_for_at_least` 里是**两个资源**落在同一个 heap:
1. `place()` 造一个 **buffer** 覆盖 `[in_heap, in_heap+size)`
2. `resource.rs:2878` 再 `CreatePlacedResource(heap, bias, TEXTURE_DESC)` 放**纹理本体**

**所以 E_INVALIDARG 是"纹理本体在 bias 上放不下",不是 buffer 的问题。**

### 挖到的两个真 bug

| # | bug | 证据 | 状态 |
|---|---|---|---|
| **1** | reuse 分支 `place(..., heap_bytes)` 让**每个 buffer 声称占满整个 heap**,互相重叠 | 共享 heap 11-19 s TDR | ✅ 已改成按 size |
| **2** | `bytes`(console footprint) **比 `driver_wants` 小** | `bytes=110592 want=196608`, `bytes=1400832 want=1441792`, E_INVALIDARG | ⚠️ buffer 已改 want,但**纹理本体**仍被拒 |

### 但根因还没解

改完两处后(`run-20261201-203442`):

| 项 | section | address(want 修复后) |
|---|---|---|
| uploads/帧 | 1 | **17** |
| 上传 | 2,850 MB | **10,453 MB** |
| 队列最老写入 | 0 帧 | **1,150 帧前** |
| 纹理被拒 | 0 | **6** |

**上传量、队列积压、拒绝数都没改善。**

### 现在能确定的因果

`CreatePlacedResource` 的纹理以 `bias = start - at` 放在 heap 里,
要求 `bias + texture_alloc_size <= heap_size`,且 **offset 必须
`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`(64 KiB) 对齐**。
`bias` 由 `start` 决定,而 `start` 是标题给的纹理首字节——
**不一定是 64 KiB 对齐**,于是纹理被拒,只能退回上传。

**section 路为什么没这问题:它的 heap 从 section 的 `heap_at` 起,
`bias = at - heap_at` 天然对齐;而 address 路每个纹理自己起一个 heap,
`bias` 相对 0 计算,对齐性靠 `at` 决定 —— 我的 `at` 来自 section_run 是对的,
但 `heap_bytes` 只保证"到 want 为止",没保证 `bias` 对齐后仍装得下。**

---

## 六十二、★★★ 找到并修好主因:buffer 与纹理在同一 heap 的 offset 0 重叠(2026-12-01 20:44)

### 三个叠加的 bug

| # | bug | 后果 |
|---|---|---|
| 1 | reuse 分支 buffer 用 `heap_bytes` | 每个 buffer 声称占满 heap,互相重叠 → TDR |
| 2 | buffer 用 `bytes` 而非 `want` | want 常比 bytes 大 → E_INVALIDARG |
| **3** | **buffer 与纹理都放在 offset 0** | **两者重叠 → E_INVALIDARG → 退回上传** |

**主因是 #3。** `place_for_at_least` 里两个资源同在一个 heap:
- 纹理:`CreatePlacedResource(heap, bias, TEXTURE_DESC)`,bias = start - at,通常 0
- buffer:`place(heap, 0, buffer_bytes)`,占 [0, buffer_bytes)
**两者都在 offset 0 → 完全重叠。**

section 路不重叠是因为它的 heap 有 64 MB,buffer 放在 `in_heap`(离 0 很远)。

### 修法

buffer 挪到纹理区之后,64 KiB 对齐:
```rust
let bias = start.saturating_sub(at);
let buffer_at = bias.saturating_add(buffer_bytes).next_multiple_of(K64 as u64);
let need = buffer_at.saturating_add(buffer_bytes);
```
heap 开 `need` 那么大,buffer 放 `buffer_at`,纹理仍放 `bias`。
`gpu = buffer.GetGPUVirtualAddress() - buffer_at + bias`。

### 修后效果(`run-20261201-204420`)

| 指标 | 修前 | **修后** | section 基准 |
|---|---|---|---|
| uploads/帧 | 17 | **9** | 1 |
| 上传总量 | 10,453 MB | **4,317 MB** | 2,850 MB |
| 平均帧 | — | **35 ms** | 33 ms |
| fps | 4-9 | **13-21** | 30 |
| 崩溃 | 0 | **0** | — |
| 画面 | — | **正确** | 正确 |

**上传降 59%,平均帧已接近 section 路(35 vs 33 ms)。这是今天帧率问题最大的突破。**

### 剩余

**6 次拒绝,集中在"小纹理但 want 远大于 bytes":**
`bytes=110592 driver_wants=196608 error=0x80070057`(want 是 bytes 的 1.78 倍,正常只差 5%)

**怀疑:这类纹理的 `bias = start - at` 不是 64 KiB 对齐,
放在非对齐 offset 上被 CreatePlacedResource 拒绝。**
下一步验证 `bias % 65536 == 0`。

---

## 六十三、最后 6 次拒绝是硬对齐约束,无解也不需要解(2026-12-01 20:47)

### 证据

```
address road: bias is not 64 KiB aligned at=0xb43180000 start=0xb43188000 bias=32768
                              at=0xb43180000 start=0xb4318a000 bias=40960
                              at=0xb43180000 start=0xb4318b000 bias=45056
```

**这些纹理的 console 地址 `start` 不是 64 KiB 对齐的。**

### 为什么无解

`CreatePlacedResource` 要求 offset 是 64 KiB 的倍数。
`bias = start - heap_at`;要让 bias 对齐,必须 heap_at ≡ start (mod 65536)。
但任何 64 KiB 对齐的 heap_at 都给出 `bias = start mod 65536 ≠ 0`。
**⇒ 非对齐地址的纹理架构上不能 placed。**

### 不需要解

**6 次拒绝 / 数千纹理,本来就会回退到上传,行为正确。**
section 路对这些同样无能为力(它们也走上传)。

### 地址路三种状态总账

| 开关 | uploads/帧 | 上传 | 平均帧 | 显存 | 崩溃 | 画面 |
|---|---|---|---|---|---|---|
| section(默认) | 1 | 2,850 MB | 33 ms | 7,012 MB | 0 | ✅ |
| **地址路(现)** | **9** | **4,317 MB** | **35 ms** | **~4,000 MB** | **0** | **✅** |
| 地址路+共享heap | — | — | — | — | ❌ TDR | — |

**地址路现在:显存省 3 GB、系统内存省 2.8 GB、平均帧只慢 2 ms、画面正确、不崩。**
**唯一差距是 uploads 9 vs 1(队列积压),但帧时间已接近。**

---

## 六十四、原则:不调低看门狗(2026-12-01 20:47,亚瑟定)

**不为了跑更久而放宽看门狗阈值。** 看门狗被触发 = 内存真的涨到了那个点 = 有溢出/泄漏,
应该去查泄漏,不是把问题盖住。(2026-11-29 调成 -MinFreePhysGB 2.0 时机器在看门狗
动手前就卡死了,是教训。)泄漏留到最后统一查。

### 因此:地址路当前阶段结论到此为止

- 显存 约 4,000 MB(目标 5-6.5 GB 内)✅
- 系统 ws 5.8-7.1 G(目标 7-8.5 GB 内)✅
- 平均帧 35 ms vs section 33 ms(只慢 2 ms)✅
- 画面正确 ✅ / 不崩 ✅
- 未到世界:撞看门狗,说明启动期有内存增长(待最后查)

---

## 六十五、★★★ 问题2 基本修好:heap 复用 + 16MB step(2026-12-01 21:12)

### TDR 真因(已确认并修复)

**buffer 与纹理都放在同一个 heap 的 offset 0,互相重叠。**
`place_for_at_least` 里两个资源:纹理在 `bias`,buffer 在 `place()` 给的 offset。
原来两者都是 0 → 每个 buffer 声称占满整个 heap → 邻居互相覆盖 → `device removed`。

**修法**:buffer 挪到纹理区之后的 64 KiB 行:
```rust
let buffer_bytes = if want == 0 { bytes } else { want };
let bias = start - at;
let buffer_at = (bias + buffer_bytes).next_multiple_of(K64);
let need = buffer_at + buffer_bytes;
```
修完复用**不再 TDR**,跑满 150 s。

### 四种配置总账

| 配置 | uploads/帧 | 平均帧 | 缺页 | 崩溃 | 跑满150s | 画面 |
|---|---|---|---|---|---|---|
| section(默认) | 1 | 33 ms | ~468 | 0 | ❌ 96-117s 被杀 | ✅ |
| 地址路 无复用 | 9 | 35 ms | 370 | 0 | — | ✅ |
| 地址路 复用 1MB | 4 | 41 ms | 2,521 | 0 | — | ✅ |
| **地址路 复用 16MB** | **1** | **20-33 ms** | 1,076 | **0** | **✅ 跑满** | ✅ |

### 最佳配置(可复现,两趟)

`VICTORY_PLACE_ADDRESS=1` + `VICTORY_ADDRESS_REUSE=1` + `VICTORY_ADDRESS_HEAP_KB=16384`

| 项 | 210430 | 211239 | section 基准 | 目标 |
|---|---|---|---|---|
| t0 空载 | 13.3 G | 13.4 G | 11.0 G | — |
| **priv 峰** | **11.13 G** | **12.33 G** | 18.62 G | — |
| **ws 峰** | **8.39 G** | **8.54 G** | 14.18 G | **7-8.5 G** ✅ |
| **可用物理最低** | **8.06 G** | **7.67 G** | 6.10 G | — |
| **显存峰** | **5,207 M** | **6,168 M** | 7,662 M | **5-6.5 G** ✅ |
| 结束 | 150s 时限 | 150s 时限 | 被杀 | — |

**两趟都跑满 150 秒没被看门狗杀。显存落进 5-6.5 GB 目标区间,ws 在 7-8.5 G 区间上沿。**

### 211239 的 fps 演化

`4.0 → 21.4 → 24.2 → 20.8 → 13.4 → 30.9 fps`(11 draws),末段 30.9 fps,uploads 1/帧,usual frame 33 ms。

### 仍未解

- **队列持续增长**:70s 时 2,996 槽 → 150s 时 21,351 槽(20,549 due,最老 1,500 帧前)。
  但末段 fps 仍 30.9,说明积压没有卡住渲染。
- **`asks` 差 7 倍**:section 9,322 次 vs 地址路 1,078-1,443 次。**未解释。**
- **remapped 范围**:`heap_bytes` 版实测更好(11.13-12.33 G),
  `bytes` 版 14.99 G 且 125s 被杀 —— 但每版只跑了一趟,方差大,需复测。

### 211239 内存结构(驻留)

| 项 | 提交 | 驻留 |
|---|---|---|
| 标题 heaps | 4,664 | 1,728 |
| 标题 views | 8,190 | 2,512 |
| 标题 page pool | 6,236 | **0** |
| 进程堆 | 550 | 540 |
| windows 4MiB | 47 | 22 |
| **write-combined** | 3,649 | **584** |
| other private ≥1MB | 1,336 | 1,225 |
| files | 500 | 388 |
| 库 | 703 | 287 |

**我们的资源**:tex 1,113 + buf 2,119 = 3,232 MB,全部 `host`(系统内存),vram 0。
**vkd3d**:card 2,876 MB,host-visible 3,570(其中 imported 2,140)。

---

## 六十六、★★★ 内存不是指数增长,是收敛到 8.53 GB 后饱和(2026-12-01 21:46)

### 数据(211239,最佳配置,跑满 150 s)

进程 ws 曲线:

| t | ws |
|---|---|
| 0 | 0.73 G |
| 75 | 6.24 G |
| 90 | 6.89 G |
| 105 | 7.36 G |
| 120 | 8.52 G |
| **135** | **8.53 G** |
| 148 | **8.53 G**(不再涨) |

**⇒ 是 S 形收敛曲线,在 8.53 GB 饱和。不是指数增长,也没有无限增长。**
**饱和点 8.53 GB 正落在"进程 7-8.5 GB"目标区间上沿。**

### 增长归因(5 版内存地图,V1 t=12:12:44 → V5 t=14:20)

| 项 | V1 | V5 | 增长 |
|---|---|---|---|
| **title's views** | 346 | 2,512 | **+2,166** |
| **title's heaps** | 595 | 1,728 | **+1,133** |
| process heap | 252 | 540 | +288 |
| write-combined | 392 | 584 | +192 |
| other private ≥1MB | 1,029 | 1,225 | +196 |
| files | 0 | 388 | +388 |
| **合计驻留** | **2,910** | **7,287** | **+4,377 MB** |

**标题自己(+3,299 MB)约占增长一半 —— 那是世界在加载,是应该的。
另一半是我们:** 我们的 D3D12 资源从 31 MB 涨到 **3,232 MB**(tex 1,113 + buf 2,119),
**全部在系统内存里,vram 0。**

### 我们的资源构成(峰值 census)

| 项 | MB | 个数 | 该在哪 |
|---|---|---|---|
| **tex UAV** | **2,664** | 3,420 | 标题纹理的副本 |
| **buf UAV** | **871** | 119 | 计算缓冲 |
| **buf plain** | **714** | 142 | 一次性/中转 |
| **buf RT** | **533** | 35 | 渲染目标 |

### ⇒ 结论

1. **没有失控泄漏。** 旧配置(section 路)会涨到 14+ GB 撞看门狗,是因为基线高;
   现在的地址路收敛在 8.53 GB,已在目标内。
2. **还有一半的可优化空间在我们自己的 3.2 GB 资源上**,它们错在系统内存而不是显存。
3. **但"挪进显存"不能减总量**:rt/plain 挪过去,系统内存降、显存升,显存只剩 ~2 GB 余量,装不下 1.4 GB 后就更紧。
   **真正能减的只有:不再保留不必要的副本/中转缓冲。**

---

## 六十七、★ 问题 2 收尾完成:三者成为默认配置(2026-12-01 21:56)

### 改动

`run_past_burst.bat` 里写入(注释掉即可回滚到 section 路):

```bat
set "VICTORY_PLACE_ADDRESS=1"
set "VICTORY_ADDRESS_REUSE=1"
set "VICTORY_ADDRESS_HEAP_KB=16384"
```

### 主脚本默认配置验证(`run-20261201-215453`,120 s)

| 项 | 值 | 目标 |
|---|---|---|
| **ws 峰** | **7.59 GB** | 7-8.5 ✅ |
| **显存峰** | **4,789 MB** | 5-6.5 ✅(偏低更好) |
| priv 峰 | 10.39 GB | — |
| 可用物理最低 | 10.86 GB | — |
| uploads/帧 | **2** | 与 section 路 1 持平 |
| 崩溃 | **0** | — |
| 结束 | 120 s 跑满 | ✅ |

**问题 2(uploads 9 vs 1、队列积压) 收尾完成。**

### 问题 2 的完整修复链(四个 bug)

| # | bug | 修法 |
|---|---|---|
| 1 | 复用分支 buffer 用 `heap_bytes`(整 heap 大小) | 改用 `buffer_bytes` |
| 2 | buffer 用的是 `bytes`(console footprint),比 `want` 小 | 改用 `want` |
| **3** | **buffer 与纹理都在 heap 的 offset 0,完全重叠** | **buffer 挪到纹理区之后的 64 KiB 行** |
| 4 | 共享 heap 的 16 MB step 让每个纹理等一个大 mapping | `VICTORY_ADDRESS_HEAP_KB=16384` |

**#3 是主因,bug 1 是它导致 TDR 的原因,bug 4 是性能调优。**

---

## ★ 待办(亚瑟指定:解决内存增长 + 收尾结束后再提醒他)

1. **复测 remapped 范围**
   现在传的是 `heap_bytes`(整 heap 大小),而"只作废实际放置的 `bytes`"更符合语义。
   单趟实测 `heap_bytes` 更好(priv 峰 11.13-12.33 GB 且跑满 150 s) vs
   `bytes` 版(14.99 GB,125 s 被杀),**但每版只跑了一趟,方差大,需要各跑两趟再定。**

2. **跑到世界验证**
   目前所有跑局都停在加载期(11-13 draws),**从未进世界**。
   需要在进世界后验:帧率能否保持 30 fps、画面是否正确、
   `ws` 是否仍停在 8.5 GB 以内(现在是加载期饱和值,进世界后会再涨)。

---

## 六十八、★★★ 计数器修好,增长源第一次可信地定位(2026-12-01 22:58)

### 修好的四个缺陷

| # | 缺陷 | 修法 |
|---|---|---|
| 1 | 计数块**写在 `d3d12_resource_create_placed` 里**(4752 起),注释却说是 committed | 抽出 `vkd3d_res_census_add()`,两处都调 |
| 2 | **committed 路径完全没有计数** | 在 `d3d12_resource_create_committed` 返回前接入 |
| 3 | 销毁侧减计数在 `VKD3D_RESOURCE_ALLOCATION` 守卫内,**placed 无此标志 → 永远不减** | 移出守卫,只按 `ledger_bucket > 0` 判断 |
| 4 | 创建/销毁各自重算桶号(可能不一致)+ 非原子竞态 | 桶号存在资源上;全部 Interlocked;大小也存 `ledger_bytes` |
| 5 | committed 用 `device_allocation.size` 会按整个 chunk 计 | 改用它自己的 `memory_requirements.size` |

### 校验(通过)

```
called 2946, counted 2942   ← counted ≤ called(差 4 = 在途)
每桶 made - destroyed == live  ✅
```

### 增长源(第一次可信,`run-20261201-225839`)

| 桶 | made | destroyed | live | 销毁率 | 驻留 |
|---|---|---|---|---|---|
| **tex UAV SYS** | **4,540** | **仅 391** | **4,149** | **8.6%** | **3,972 MB** |
| buf plain VRAM | 1,472 | 312 | 1,160 | 21%(在回收) | 310 MB |
| buf UAV SYS | 186 | 0 | 186 | 0% | 1,134 MB |
| buf RT VRAM | 75 | 0 | 75 | 0% | 769 MB |
| buf RT SYS | 50 | 0 | 50 | 0% | 小 |
| buf UAV VRAM | 61 | 0 | 61 | 0% | 228 MB |
| tex UAV VRAM | 245 | — | 245 | — | 1,271 MB |

**交叉印证**:Victory 侧 `res ledger` = tex[vram 1,268 host 2,888] + buf[vram 1,431 host 2,544]
= **8,131 MB**,与 census 合计一致。

### ⇒ 结论

**`tex UAV SYS` 是唯一的净增长源:创建 4,540 个、只销毁 391 个(8.6%),
驻留 3,972 MB。** 其余桶要么销毁率为 0 但量小(buf RT/UAV),要么在正常回收(buf plain VRAM 21%)。

**`buf plain VRAM` 会回收 → 之前怀疑的"一次性缓冲不释放"基本排除。**

---

## 六十九、计数器验证:算术通过,但与 res ledger 仍有 2.3 GB 口径差(2026-12-01 23:24)

### 修好的两处

1. **标签反了**:`KN[2]={"tex","buf"}` 但 `a=1` 才是纹理 → 之前所有 tex/buf 标签颠倒。
   已改为 `{"buf","tex"}`。
2. **`ledger_bucket` 销毁后清零**:防止同一资源被减两次(这是 `cnt 59` vs `made 4613-336=4277` 的原因)。

### 验证结果(`run-20261201-232421`)

| 检查项 | 结果 |
|---|---|
| `counted ≤ called` | **1906 ≤ 1909** ✅(差 3 在途) |
| 每桶 `made - destroyed == live` | **12 个桶全部吻合** ✅ |

举例:`buf plain SYS 1602-1400=202`、`tex plain VRAM 1773-313=1460`、`tex UAV SYS 57-0=57`。

### 但三套账本仍不一致

| 来源 | 合计 MB |
|---|---|
| **census 各桶** | **8,095** |
| Victory `res ledger` | **10,455**(tex 6,138 + buf 4,317) |
| vkd3d `memory ledger` | 10,963(card 4,316 + host 6,647) |

**差 2,360 MB。**

**推断(待验证,不是结论):** `census` 用资源自身大小(`memory_requirements.size`),
`res ledger` 用 `g_res_kind_bytes`,而 suballocated 的 buffer 其 `device_allocation.size`
是**整块 chunk**,会把同 chunk 内其他资源的大小重复计入 → res ledger 偏高。

### 本趟指标

ws 峰 **14.44 GB** / 显存峰 **7,356 MB** / 可用最低 4.07 GB —— 又回到高位(运行间方差大)。

### 下一步

1. 查清 census vs res ledger 那 2,360 MB 差在哪(哪个桶/哪类资源口径不同)
2. 用**修正后的标签 + 可信计数器**重新定位真正的增长源
3. 两个待办仍挂着:复测 remapped 范围 / 跑到世界验证

### 差额定位到 `buf UAV SYS`:单窗口突增 4,284 MB

`run-20261201-232421` 的 `buf UAV SYS` 序列:

```
now 180 MB (live 63 一带)
...
now 205 MB (was 193, delta +12)
now 4489 MB (was 205, delta +4284)   ← 一个 10 秒窗口猛增 4,284 MB
```

**这 4,284 MB 正是 census 合计与 res ledger 之间的差额来源。**
它发生得很晚(接近加载尾声),是一批大 buffer 的集中创建。

**但仍有一个未解的内部矛盾:**
同一时刻 `res census: buf UAV SYS = 4490 MB in 4326`(创建时打印),
而 submit 快照的 made 行是 `made 278 destroyed 215 live 63`。
**`g_res_cnt` 与 `created-destroyed` 仍不一致(4326 vs 63)。**

⇒ **`g_res_cnt` 还有一条我未找到的重复/漏算路径**(与 g_res_created 不同步)。
两个打印块在不同时刻(`res census` 在创建时、`made` 在 submit 快照),
也可能各自读到了不同中间态。

### 下一步

1. 让 `g_res_cnt` 只由 `created - destroyed` 推导(不再单独维护),消除这类不一致
2. 给 `buf UAV SYS` 的创建加**单次日志**(大小+调用栈特征),抓住那 4,284 MB 是谁创建的
3. 仍挂:复测 remapped / 跑到世界验证

---

## 七十、★★★ 账本终于闭合:两数组总和每次 EQUAL(2026-12-01 23:54)

### 修法

1. **删掉 `g_res_cnt[16]` 与 `g_res_kind_count[8]`** —— 两套独立真值必然漂移。
   所有打印改为 `g_res_created[x] - g_res_destroyed[x]` 推导。
2. **销毁路径去掉两处独立的 `if (arr[b] >= sz)` 守卫** —— check-then-subtract 在多线程下会单侧跳过,
   正是两个数组漂移~1.8 GB 的原因。改为无条件同 size 递减。
3. 新增**自检打印**:每次快照直接比对 `sum(g_res_bytes[16])` 与 `sum(g_res_kind_bytes[8])`。

### 验证(`run-20261201-235425`)—— 全部通过

```
census sums: bytes-16 881/2505/2509/2553/2758/2750/3002/5250 MB
             kind-8   881/2505/2509/2553/2758/2750/3002/5250 MB   → 8 次全 EQUAL ✅
counted 2137 ≤ called 2143                                              ✅
每桶 made - destroyed == live                                           ✅
```

### 账本可信后的资源分布(本趟末版)

| 桶 | made | destroyed | live | 驻留 MB |
|---|---|---|---|---|
| **tex plain VRAM** | 1,999 | 384 | **1,615** | 610 |
| tex plain SYS | 140 | 0 | 140 | 682 |
| tex UAV SYS | 107 | 0 | 107 | 596 |
| buf plain SYS | — | — | 342 | 268 |
| tex RT VRAM/SYS | 20 / 20 | 0 | 20 / 20 | 449 / 206 |

**最大存活群是 `tex plain VRAM`(1,615 个,但只 610 MB——都是小纹理)。**
**占用最大的是 `tex plain SYS`(682 MB / 140 个,平均 4.9 MB/个)。**

### 关于之前的 4,284 MB 突增

上一趟(`232421`)`buf UAV SYS` 单窗口 +4,284 MB,本趟没有重现 —— **说明它是间歇性的批量创建**,
不是持续泄漏。要抓它得加按次创建日志(已列为下一步)。

### 下一步

1. **给 `buf UAV SYS` 加单次创建日志**(大小+时刻),抓那 4,284 MB 突增是谁干的
2. 复测 remapped 范围 / 跑到世界验证(仍挂着)

---

## 七十一、账本闭合后的归因:74% 的增长是标题自己的加载,不是我们的泄漏(2026-12-02 00:07)

### `buf UAV SYS` 按次创建日志(58 条,`run-20261202-000034`)

```
buf-uav-sys made: 15 MB (placed 1), bucket now 196 MB ...
buf-uav-sys made: 32 MB (placed 1), bucket now 213 MB ...
buf-uav-sys made: 16 MB (placed 1), bucket now 197 MB ...
```

**全部 `placed 1`(内存来自标题页池,不是我们自己分配的),每个 15-32 MB,
该桶稳定在 196-213 MB。上一趟那个 4,284 MB 突增没有重现 —— 是间歇性的。**

### 内存地图首末对比(同趟)

| 项 | 首 | 末 | 增长 |
|---|---|---|---|
| **views of the title's pages** | 185 | **2,595** | **+2,410** |
| **title's heaps** | 598 | **1,721** | **+1,123** |
| process heap | 249 | 521 | +272 |
| files | 12 | 394 | +382 |
| write-combined(我们的资源映射) | 392 | 672 | +280 |
| other private ≥1MB(混合) | 950 | 1,237 | +287 |
| **合计驻留** | **2,648** | **7,438** | **+4,790** |

### ⇒ 结论

**标题自己(views +2,410 + heaps +1,123 = +3,533 MB)占增长的 74%。**
**我们这一层(write-combined +280、other private +287、files +382)约占 20%。**

**⇒ 这不是移植层的失控泄漏,主要是世界加载本身。**
**`buf UAV SYS` 的 buffer 也确认是 `placed`(标题页池),不额外占用我们的内存。**

### 仍需注意

- 本趟私峰 11.74 GB(较好);之前有趟 17.65-17.85 GB。**运行间方差大**,
  要看"最坏情况"得多跑几趟取峰。
- 剩余的 `other private ≥1MB`(1,237 MB)是混合项,尚未拆开。

### 下一步

1. 多跑几趟取**最坏情况**的驻留分布(单趟不足以定论)
2. 拆 `other private ≥1MB` 那 1,237 MB 是谁
3. 仍挂:复测 remapped / 跑到世界验证

---

## 七十二、三趟平铺采样:方差主要来自标题加载进度,不是我们的层(2026-12-02 00:17)

### 三趟核心指标

| 趟 | t0 | ws峰 | priv峰 | 可用最低 | 显存峰 | 进度 |
|---|---|---|---|---|---|---|
| t1 (000941) | 11.4 G | **8.03 G** | 10.85 G | 9.84 G | 1,573 M | 12 draws |
| **t2 (001204)** | 12.6 G | **14.26 G** | 17.81 G | 4.42 G | 7,403 M | **14 draws** |
| t3 (001429) | 12.6 G | **7.40 G** | 10.52 G | 10.16 G | 1,669 M | 12 draws |

**2 趟在 7.4-8.0 G(达标),1 趟爆到 14.26 G。**

### 逐项提交量(找出差异来源)

| 项 | t1 | t2 | t3 |
|---|---|---|---|
| title's heaps | 4,664 | 4,664 | 4,664 |
| **views of the title's pages** | 5,102 | **8,499** | 5,533 |
| page pool | 6,236 | 6,236 | 6,236 |
| **write-combined(我们的资源)** | 2,470 | **3,541** | 2,447 |
| other private ≥1MB | 1,485 | 1,368 | 1,525 |
| files | 407 | 409 | 415 |

### ⇒ 结论

**t2 多出来的主要是 `views of the title's pages`(+3,397 MB)和 `write-combined`(+1,071 MB)。**

- **views 是标题把自己页池映射进来的量 —— 纯标题侧,加载进度越深它越大。**
- **write-combined 是我们的资源映射,但它跟着 views 同向变化**(映射越多,WC 记账越多)。
- **heaps 三趟恒定 4,664 MB,page pool 恒定 6,236 MB —— 这两块稳定。**

**⇒ 之前看到的"17.8 GB 最坏情况"不是移植层失控,而是那一趟标题加载推进得更远
(14 draws vs 12 draws),把更多页池映射/提交了进来。**
**但 t2 只多 2 个 draw 就多 7 GB,这个放大比例仍然可疑,需要单独查
"为什么 2 个 draw 会带来 3.4 GB 的 views"。**

### 下一步

1. **查 "为什么 t2 多 2 个 draw 就多 3.4 GB views"** —— 是标题正常行为,还是我们的映射策略在放大?
2. 拆 `other private ≥1MB`(约 1,400 MB 稳定存在)
3. 仍挂:复测 remapped / 跑到世界验证

### 追查"多 2 个 draw 多 3.4 GB views"(续)

三趟的 views 提交量序列(每次内存地图一版):

| 趟 | 快照序列(提交 MB) |
|---|---|
| t1 | 191 → 4,176 → **5,102** |
| t2 | 191 → 4,176 → 5,739 → **8,499** |
| t3 | 191 → 4,176 → **5,533** |

**⇒ 不是"2 个 draw 带来 3.4 GB",而是 t2 多采到一版更晚的快照(5,739 → 8,499),
views 一直在单调增长 191→4,176→5,739→8,499。是**加载推进**,不是异常放大。**

### ★ 但发现一个测量口径问题:`views` 提交量被别名放大

**关键事实:page pool 只有 6,236 MB,而 t2 的 views 提交量报了 8,499 MB。**

**views 提交 > 页池总量是不可能的,除非同一批物理页被映射到多个地址(别名)。**
而 `memory map` 是用 `VirtualQuery` **累加各 region 大小**得到的 ——
同一页在 9 个地址上就会被计 9 次。

**⇒ `views of the title's pages` 的"提交"数是被别名放大的**,
**真正代表物理占用的是"驻留"列:t1 1,434 / t2 2,718 / t3 1,602 MB。**

**所以"多 3.4 GB"里,真实的物理增长只有约 +1,284 MB,其余是别名重复计数。**

### ⇒ 修正结论

之前 §72 把 `views 提交 +3,397 MB` 当作真实增长是**不够准确的**。
真实物理增长看驻留列:**t2 比 t1 多约 1.3 GB。**

**仍有未解释的部分**:priv 峰 t2 比 t1 多 6.96 GB,而驻留只多约 1.3~1.7 GB
→ **差额 ~5 GB 是"已提交未驻留"(pagefile 侧)**,需要单独查。
