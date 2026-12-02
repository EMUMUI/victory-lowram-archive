# 内存架构魔改：接口梳理与改造点

> 2026-11-26。目标：把「标题内存 → 卡上副本」这套**镜像式**内存模型，
> 改成尽量**不镜像**。这份文档只梳理接口和改造点，不含实现。
> 33 轮的实测结论是地基，每条都标了出处章节（`baseline-8gb.md`）。

---

## 一、为什么必须动架构（实测结论）

| 事实 | 数字 | 出处 |
|---|---|---|
| 纹理 host 副本常驻 | **5.2 GB**（256 份） | §32.2 |
| 其中渲染目标/深度/UAV 的副本 | **3.2 GB**（882 份，**永不回收**） | §33.2 |
| 卡上副本 + copy-back | 941 MB / 每帧 167–252 ms | §22.1 |
| 世界段帧时间 | 345 ms @ 3000 draws | §27 |
| 提交角色在等待 | **81%** | §28.2 |
| 每帧检查标题内存 | 6,700–8,500 MB，**98% 无变化** | §34.2 |

**根因一句话**：Xbox 上标题内存**就是**显卡内存（一份）；
本实现把标题内存**镜像**一份到卡上（两份），再靠每帧的 copy/copy-back 维持同步。

**所有开关都已试尽**（§23.1 总表），有效的都开了，无效的都记了。
**剩下能动的只有架构。**

---

## 二、接口清单（按数据流排序）

### 2.1 标题内存的分配与视图

| 接口 | 位置 | 作用 | 改造点 |
|---|---|---|---|
| `XMemAllocatePhysicalPages` | `xmem.rs:401` | 建页池 section（`SEC_RESERVE`，6.1 GiB） | **① 改 `SEC_COMMIT`**（有开关 `VICTORY_SECTION_COMMIT`，已验证能建成功但不够） |
| `CreateFileMappingW` 段创建 | `xmem.rs:426` | 同上 | 同上 |
| `title_memory_section` | `inplace.rs:288` | 把 section 交给 GPU 侧普查 | 已接好 |
| `title_memory_view` | `inplace.rs:296` | 记录「哪个地址映射了 section 的哪一段」 | 已接好 |
| `cover()` | `inplace.rs:584` | 判断 `[at,len)` 被视图如何覆盖 | **② 允许 `Cover::Run` 通过** ← 关键 |

### 2.2 in-place 放置

| 接口 | 位置 | 作用 | 改造点 |
|---|---|---|---|
| `place_for(start, len, window)` | `inplace.rs:137` | 把标题内存开成 host heap + 放一个 buffer | **② 同上；③ 放开 `big`** |
| `place_part` / `From::Part` | `inplace.rs:593 private_whole` | 要求「私有 + 全提交 + 读写」 | **④ 对 `Cover::Run` 改走 section 路径** |
| `OpenExistingHeapFromFileMapping` | `inplace.rs`（文档已描述） | **唯一不锁页的打开方式**，但拒绝 `SEC_RESERVE` | ①+② 打通后即可用 |
| `gone(window, bytes)` | `inplace.rs:172` | 放掉 | — |

### 2.3 标题 buffer 的副本

| 接口 | 位置 | 作用 | 改造点 |
|---|---|---|---|
| `lookup` → `Shadow` | `shadow.rs:3404` | 找/建一个 buffer 的 host 副本 | **③ 放开 `big` 门槛** |
| `let big = cards() && size >= card_limits().0` | `shadow.rs:3427` | ≥1 MiB 一律上卡 | **③ 改：能 in-place 就不上卡** |
| `card_for(size)` | `shadow.rs:247` | 建卡上副本 | 保持 |
| `copy_back_with` | `shadow.rs:2438` | 从卡取回 | in-place 后自然消失 |
| `copy_stale` / `update` | `shadow.rs` | 刷新 | 同上 |

### 2.4 纹理

| 接口 | 位置 | 作用 | 改造点 |
|---|---|---|---|
| `staging_buffer` | `texture.rs:109` | 上传缓冲（已池化 256 MB） | 保持 |
| `detile` | `texture.rs:1114` | 平铺→线性 | 保持 |
| `host_wrote(resource)` | `texture.rs:648` | **host 改写过的纹理副本不可回收** | **⑤ 若 RT 也能 in-place，这一条自然松开** |
| `let_go_idle` | `resource.rs:1783` | 回收空闲副本（四道门） | ⑤ 之后门槛可放宽 |
| `unstage` | `texture.rs` | 放 staging | 保持 |

### 2.5 提交与同步

| 接口 | 位置 | 作用 | 改造点 |
|---|---|---|---|
| `Host::submit` | `host.rs` | 提交并准备 | — |
| `Host::execute_late` | `host.rs` | relay 落地 | — |
| `relay_wait` / `late_helper` | `host.rs:3737` | relay 线程 | 保持（A/B 证明必需） |
| `queue::lock` / `WAITING` | `queue.rs:184` | 队列待办表 | **⑥ 锁争用 124.89 ms，可拆** |
| `sync_heaps` | `descriptor.rs:229` | 描述符堆同步 | 保持 |

---

## 三、改造优先级（按「收益/风险」排）

### 第一刀：让 `Cover::Run` 能 in-place（收益最大，风险可控）

**现状**：`place_for` 里

```rust
if cover(start as usize, len as usize) != Cover::None { return None; }
```

把 `Run(section, offset)` 也拒了——而 `Run` 正是**页池视图**最常见的情形。

**改法**：对 `Cover::Run(section, offset)` 走

1. `OpenExistingHeapFromFileMapping(section)` —— **不锁页**（256 MiB / 0.2 ms）
2. 在 heap 里放一个 buffer，GPU 地址 = 基址 + `offset`
3. 前提：section 必须是 `SEC_COMMIT`（改造点 ①，开关已有）

**为什么值得**：这是**唯一一条既不锁页、又能覆盖页池（大 buffer / 纹理）的路**。
打通它，`.big` 门槛（③）就能放开，copy-back 和 3.2 GB RT 副本都可能一起消掉。

**风险**：
- 页池视图会随标题 map/unmap 变化（`inplace.rs` 文档明确的第二条理由）
  → 需要 `title_memory_freeing` / `views_gone` 的钩子确实接住每一次变化
- 一旦漏掉，画面出错而不是崩溃（更难查）

### 第二刀：`big` 门槛放开（依赖第一刀）

`shadow.rs:3427` 改成「能 place 就 place，不能才上卡」。

### 第三刀：`queue::lock` 争用（独立，低风险）

剖析显示 124.89 ms/帧的 `lock (ours)`。`WAITING` 是个 `Vec<usize>`，
4 处 `retain` 在锁内线性扫描。可改成 `HashSet` + 分段锁，或把 `retain` 移出锁。

---

## 四、必须建立的验证手段（否则不敢动）

改动会直接威胁画面正确性，而现在**没有一个可自动比对的基准**。

**最低要求**：

1. **同镜头对照**：抓住「两人举手、背后路灯耀斑」那一帧（§19.1/§21.1 已用过两次），
   改前改后各一次，肉眼比对肤色/几何。
2. **跑满 300 秒不崩**：`run_guarded.ps1 -GraceSeconds 280`。
3. **copy-back 数字必须下降**：`copying back` 从 167–252 ms 降下来，否则改动没意义。

---

## 五、我的建议

**先做第三刀（`queue::lock`），再做第一刀（`Cover::Run`）。**

理由：第三刀独立、低风险，能立刻验证「剖析器 → 定位 → 改动 → 复测」这条闭环是不是通的；
第一刀是真正的手术，要在这条闭环可信之后再动。

**第一刀之前，我会先把 `views_gone` / `title_memory_freeing` 的钩子覆盖度查清楚**——
这是它唯一会出错的地方，也是它能成立的地方。

---

## 六、第二刀前置核查（2026-11-26，已完成）

### 6.1 钩子覆盖度：完整（比预期好）

`watch.rs:1784-1795` 的 `title_memory_remapped` **同时**调用两个钩子：

```rust
pub fn title_memory_remapped(at: usize, len: usize) {
    ...
    crate::inplace::views_gone(at, len);            // 忘掉失效的视图
    ...
    crate::inplace::title_memory_freeing(at, len);  // 放掉 in-place 的东西
}
```

而它被**每一条 map / unmap 路径调用，顺序正确**：

| 路径 | 位置 | 顺序 |
|---|---|---|
| **map** | `xmem.rs:845-847` | ① `title_memory_remapped`（清 views + 放 in-place）→ ② `title_memory_view`（登记新视图） |
| **unmap** | `xmem.rs:938` | ① `title_memory_remapped` → ② `UnmapViewOfFile2` |

⇒ **`cover()` 的视图表是准的**，`Cover::Run` 的判定可信。
**第二刀的核心风险（视图变化漏接）有保障。**

### 6.2 第二刀还差什么

| 前提 | 状态 |
|---|---|
| 钩子覆盖 | ✅ **已核查，完整** |
| section 可 `SEC_COMMIT` | ✅ `VICTORY_SECTION_COMMIT=1` 实测能建成功（§10） |
| `place_for` 肯放 `Cover::Run` 过去 | ❌ **要改的就是这一行** |
| `place_part` 能对 section 放 buffer | ❓ **未核查**（`From::Part` 现在要求 `private_whole`） |

**⇒ 真正要动的有两处，不是一处。** 第二处（对 section 放 buffer）还没查。

### 6.3 下一步（只读）

查 `place_part` / `From::Part` / `From::Section` 是否已有「从 section 开 heap 再放 buffer」的现成路径。
若有，第二刀只是「放行 + 改调用」；若没有，要新写一段，风险和工期都更大。

**核查结果：`From::Section` 已现成**（`inplace.rs:233` = `OpenExistingHeapFromFileMapping`），
作者还写了测试用例（`inplace.rs:932/947/1025`）。⇒ 不用新写，改动可控。

---

## 七、❌ 第二刀实测失败：`SEC_COMMIT` 在本机撑不住

### 7.1 改了什么（开关默认关，可回滚）

| 改动 | 位置 |
|---|---|
| `place_for` 放行 `Cover::Run`，改走 section 路径 | `inplace.rs:137` |
| 新增 `section_ok()` / `place_section()` | `inplace.rs` |
| 开关 `VICTORY_INPLACE_SECTION=1`（默认关） | 同上 |

只有在 `VICTORY_INPLACE_SECTION=1` **且** section 是 `SEC_COMMIT` 时才生效。

### 7.2 实测：崩了，而且 in-place 一个字节没多

```
WARN victory_gpu::host: no shared buffer error=内存资源不足，无法完成此操作。(0x8007000E) size=4194304
WARN victory_gpu::host: a host command list did not close (0x8007000E)
...
title memory in place: 1 windows 4 MB, 0 title buffers 0 MB ...
   turned down: 2 view memory or not private memory committed whole
```

跑局在 **84–90 秒就死**（peak private 只有 14.56 GB，但 commit 被吃光）。

### 7.3 根因

**`SEC_COMMIT` 把整个 6.1 GiB section 一次性提交**，直接吃掉 commit 预算
（机器 commit limit ≈ 56.6 GB，标题 private 峰值 20 GB+），
于是后续 4 MiB 的 `shared_buffer` 全部失败（`0x8007000E`），命令列表录不下去。

**这就是作者为什么用 `SEC_RESERVE` 而不是 `SEC_COMMIT`**——
`xmem.rs` 注释写过「the title asks for 6.1 GiB at once, which a busy host often cannot commit (error 1450)」。
我 §10 那次试 `SEC_COMMIT` 只是「能建成功」，但**没跑到 84 秒之后的压力段**，所以没发现这一层。

### 7.4 结论：第二刀的前提在这台机器上不成立

| 前提 | 结论 |
|---|---|
| 钩子覆盖 | ✅ 完整（§6.1） |
| `From::Section` 现成 | ✅ 有（§6.3） |
| **section 可 `SEC_COMMIT`** | ❌ **6.1 GiB 一次性提交撑不住，崩** |

⇒ **`section_ok()` 的 `committed` 条件永远为假 ⇒ `place_section` 永远走不到 ⇒ 放行 `Cover::Run` 无意义。**

**第二刀到此为止。** 改动保留（默认关，`VICTORY_INPLACE_SECTION=0`），作为记录；
不可能在生产中用（除非换 64 GB+ 内存的机器）。

**下次谁能解决，前提是先解决「section 分段提交」**——把 6.1 GiB 拆成若干小段、按需提交，
每段各自 `SEC_COMMIT`。那是另一个工程。

---

## 八、第三刀的设计：**分段 section**（已核查，可行，未实现）

### 8.1 矛盾在哪

| section 类型 | 能开 heap？ | 内存友好？ |
|---|---|---|
| `SEC_RESERVE`（现状） | ❌ `OpenExistingHeapFromFileMapping` 拒绝 | ✅ `commit()` 逐视图提交（`xmem.rs:856`） |
| `SEC_COMMIT`（我试的） | ✅ | ❌ **一次性提交 6.1 GiB，实测 `0x8007000E` 崩**（§7） |

**没有第三条现成的路**，但可以造：**多个小 `SEC_COMMIT` section**。

### 8.2 为什么可行（数据结构已支持）

```rust
struct Slice { section: Arc<Section>, index: usize }   // 页 =（哪个 section，section 内第几页）
Physical { next_page, pages: HashMap<usize, Slice>, .. }  // 逻辑页号 → Slice
```

**「页号 → Slice」本来就是映射**，`Slice` 自带 `section`。⇒ **系统天生是多 section 模型**，
`inplace.rs` 的 `views.sections` 也是 `Vec`。**拆段不需要改任何数据结构。**

### 8.3 改法（`xmem.rs:XMemAllocatePhysicalPages`，约 40 行）

现在是「建 1 个大 section、分配 n 页」。改成：

1. 取 `CHUNK`（如 256 MiB 对应 4096 页；用 `VICTORY_SECTION_CHUNK_MB` 可调）
2. 循环：每轮 `CreateFileMappingW(SEC_COMMIT, min(CHUNK, left))`，
   在本段内分配 `m` 页（`index` 在该 section 内 0..m）
3. **页号仍按全局递增**：`number = first + global_index * FRAMES`
4. 每段都 `title_memory_section(handle, bytes, true)`（committed）

**关键**：标题看到的页号是连续递增的（`FRAMES=16` 步进），拆段对它完全透明。
`XMemFreePhysicalPages` 按页号删 `physical.pages` 也照旧。

### 8.4 收益链（三刀串起来）

```
分段 SEC_COMMIT section
   → 每段能被 OpenExistingHeapFromFileMapping 打开（不锁页，0.2 ms/256 MiB）
   → section_ok() 的 committed 条件为真
   → place_section() 真正跑到（§7 写的代码直接可用）
   → 页池视图（Cover::Run）能 in-place
   → 大 buffer / 纹理不再需要 host 副本
   → 5.2 GB 纹理副本 + 941 MB 卡上副本 + copy-back 167–252 ms 一起松动
```

**这是目前唯一一条从根上解决问题的路径。**

### 8.5 风险与验证

| 风险 | 说明 |
|---|---|
| commit 仍不够 | 256 MiB × 24 段 = 6 GiB，但**只有被 map 的段才提交**——若仍全提交则无效，需要「按需建段」 |
| 段边界跨界 | 一个视图可能跨两段 ⇒ `cover()` 返回 `Scattered` 而不是 `Run` ⇒ 该视图退回拷贝（**安全退化**，不是错） |
| 页号步进 | `FRAMES=16` 与 21-bit 限制（128 GiB 上限）不变，拆段不影响 |

**验证判据（沿用已建立的）**：`title memory in place` 的 `title buffers X MB` 必须从 **29 MB 显著上升**；
同镜头对照验肤色；`copying back` 必须下降；跑满 300 s 不崩。

---

## 九、✅ 第三刀的地基已被作者自己的测试证明

`cargo test -p victory-gpu --features diagnostics inplace` —— **6 个测试全过**，
其中 `warp_probe_opens_title_like_memory_and_the_gpu_sees_its_bytes` 的四条断言正是第三刀的全部前提：

```rust
assert!(probe.section_reads && probe.section_writes, "a committed section in place");
assert!(probe.section_outlives_views, "the section's heap does not depend on views");
assert!(probe.reserved_section_refused, "a reserved section is refused");
assert!(probe.part_reads, "the GPU reads private memory in place");
```

| 断言 | 对第三刀的意义 |
|---|---|
| `section_reads && section_writes` | **`SEC_COMMIT` section 能 in-place 放置，GPU 读写都对** |
| **`section_outlives_views`** | **heap 持有 section 引用，视图消失不影响放置** |
| `reserved_section_refused` | 与 §10 / §37 的实测一致：`SEC_RESERVE` 开不了 |

### 9.1 这条推翻了我原来估的最大风险

我在 §8.5 写的风险是「section 的页被 unmapped 后放置失效」。
**测试证明不成立**：`section_outlives_views` —— heap 自己握着 section，
视图 MapView/Unmap 都不影响已放置的 buffer。

⇒ **第三刀真正的、也是唯一的障碍就剩一条：6.1 GiB 一次性 `SEC_COMMIT` 爆 commit limit。**
机制（能否打开、能否放置、GPU 能否读写、视图消失是否安全）**全部已验证通过**。

### 9.2 因此第三刀的正确形态

**分段（每段小） + 按需（首次 map 到该段才建）**，而不是「一次建大段」。
`Slice { section, index }` 的数据结构天然支持多段（§8.2），主要工作量在
「按需建段」——`pages: HashMap<usize, Slice>` 要能延迟解析到具体 section。

**这是唯一剩下的实质工程，也是整条路的最后一关。**

---

## 十、「按需建段」的完整改动方案（下一轮照此实施）

### 10.1 现成的回归保护网

`cargo test -p victory-hle --features diagnostics xmem` → **14 个测试全过**，其中直接覆盖要改的部分：

| 测试 | 覆盖 |
|---|---|
| `runs_group_consecutive_pages_of_one_allocation` | **`runs()`**（要改的读点之一） |
| `pages_say_where_they_are_mapped` | `pages` 映射 |
| `physical_pages_map_alias_and_unmap` | map/unmap 全链路 |
| `page_windows_cover_one_run_in_place` | **`Cover::Run`** 判定 |
| `writes_cross_runs_and_allocations` | 跨段写入 |
| `alloc_honours_alignment_and_frees` | `XMemAllocatePhysicalPages` / `Free` |

**⇒ 改动不靠开游戏验证，靠这 14 个测试兜底。**（另加 `victory-gpu` 的 6 个 inplace 测试，含 WARP 真设备验 section 读写。）

### 10.2 数据结构

```rust
// 现在
pages: HashMap<usize, Slice>          // Slice { section: Arc<Section>, index }

// 改成
pages: HashMap<usize, PageRef>        // PageRef { segment: u32, index: usize }
segments: Vec<Segment>                // 每段一个，按需建
struct Segment { bytes: usize, section: OnceLock<Arc<Section>> }

impl Physical {
    /// 该段的 section，第一次问的时候建（`SEC_COMMIT`，段内 `bytes`）。
    fn segment_section(&mut self, id: u32) -> Option<Arc<Section>> { ... }
    /// `PageRef` → `Slice`，必要时建段。
    fn slice_of(&mut self, page: usize) -> Option<Slice> {
        let r = *self.pages.get(&page)?;
        Some(Slice { section: self.segment_section(r.segment)?, index: r.index })
    }
}
```

### 10.3 六处读点的改法

| 位置 | 现在 | 改成 |
|---|---|---|
| `xmem.rs:491` `pages.insert` | 存 `Slice` | 存 `PageRef { segment, index }` |
| `xmem.rs:572` `runs()` | `pages.get(page)` 直接拿 Slice | `pages.get(page)` → `slice_of(page)` |
| `xmem.rs:666` `shown.get(&slice.key(0))` | 用 Slice | 先 `slice_of` |
| `xmem.rs:720` | `pages.get(&pages[i]).cloned()` | `slice_of(pages[i])` |
| `xmem.rs:729` | `pages.get(page).is_some_and(...)` | 同上（存在性判断） |
| `xmem.rs:1423`（测试） | 直接取 Slice | 用 `slice_of` |

### 10.4 `XMemAllocatePhysicalPages` 的新逻辑

```rust
let seg_bytes = (segment_mb() << 20).max(PAGE);   // 0 = 关（默认）
let per_seg = (seg_bytes / PAGE).max(1);
let mut first = physical.next_page;
for index in 0..n {
    let number = first + index * FRAMES;
    let segment = if segment_on() { (global / per_seg) as u32 } else { 0 };
    physical.pages.insert(number, PageRef { segment, index: global % per_seg });
}
// segment_on() = false 时，等价于今天的「一段装全部」
```

**关键**：`Segment` 的 section **第一次被 `slice_of` 问到时才建**，所以只有被 map 的段才付 commit。

### 10.5 开关

`VICTORY_SECTION_SEGMENT_MB`（默认 **0 = 关**，行为与今天完全一致）。
开启时建议 **256–512**。

### 10.6 一个必须先确认的点（下一轮第一件事）

**`XMemAllocatePhysicalPages` 到底被调用几次。** 上一轮查不出来（日志是 `debug!` 级）。
若标题**反复调用**，那 `SEC_COMMIT` 是「6.1 GiB × k」——这才是 84 秒爆 commit 的真因，
那么分段+按需之外，还要处理「多次分配」的情形。

**查法**：跑一趟带 `VICTORY_LOG=victory_hle=debug`，数 `XMemAllocatePhysicalPages` 的行数。

### 10.7 另一条可选路径（不是首选，但便宜）

**把 pagefile 调大**（当前 25.6 GB）。commit limit ≈ 56.6 GB 里 pagefile 那份只有 25.6 GB。
调到 48 GB 后，6.1 GiB 的 `SEC_COMMIT` 可能就装得下。

**但这只是把墙挪远，不是解决**：pagefile 支撑的 GPU heap 会慢，且机器整体稳定性下降。
**不擅自改系统设置**，等用户决定。

---

## 十一、★★★ 关键突破：`avatarmanz/VIctory-7900XTX` 已经做到了

### 11.1 这是同一棵树的公开上游

`JordanFromIT/cool_fox` 的 README 指向 **`avatarmanz/VIctory-7900XTX`**（`private: false`），
它是 `fxceless/victory-fork` 的分支。**我们已 fetch 到本地：tag `ref-7900xtx` = `0ce46d5`（2026-11-26 02:06 CST）。**
**比我们多 279 个提交。**

### 11.2 他们的成绩（README 2026-11-26）

| | |
|---|---|
| City street，renderer patches 1+2 开 | **约 53 ms（约 19 fps）** |
| 同场景、补丁关 | 57–75 ms（13–17 fps） |
| 序章室内 | 50–75 ms |
| 街头追车 | 100–165 ms |
| 最长会话 | 41 分钟不崩 |
| 内存 | **约 35 GB private，64 GB RAM 推荐** |

> **同场景三天前还是 280 ms 一帧。我们现在 345 ms。**

**他们的哲学（README 原话）**：
> **porting, not emulating**: patching the title's renderer so it behaves the way a PC renderer does,
> rather than having the layer watch and copy the console's shared memory every frame.

### 11.3 ★ `PORT_CONSTANTS` 的手法 —— 解决我们 40 轮卡死的那堵墙

`86dc109` 原话：

> The title's routine at `image+0x1e86440` reserves 185 MB of graphics memory below 4 GiB,
> splits it into five pieces, takes all their physical pages in one `XMemAllocatePhysicalPages`
> and maps them in order: **one stretch of one section**. Its **174 MB buffer at `0x34e10000`**
> (the ring of constants, and what the skinning passes write through one view of all of it) had a
> host copy in the card's memory, **~17 MB a frame sent up in ~600 pieces**, shader writes fetched
> back and compared, and **~6,000 constant fills a frame**.
>
> **With the switch the stretch is mapped once more at an address of ours and opened as a host
> heap there (`OpenExistingHeapFromAddress1`)**; title buffers and windows in it are buffers placed
> in that heap, the existing in-place form of a host copy: **nothing tracked, sent up, fetched back
> or compared.** The title's own views stay free to change; when it maps other pages there the
> region is forgotten.

**这正是我们内存地图里那条 `1 host copies 174 MB`** —— 我们追了 40 轮的那个 174 MB。

#### 为什么这一步是我们想不到的

我们试过的两条都死：
- section handle → `OpenExistingHeapFromFileMapping` → **要求 `SEC_COMMIT` → 爆 commit**（§7）
- 私有内存 → `OpenExistingHeapFromAddress1` → 只覆盖 <1 MiB

**他们的第三条路：把那段物理页「再映射一次」到我们自己的地址，然后用地址打开。**

`OpenExistingHeapFromAddress1` 要的是「**私有、已提交、读写**」——
而**一个 section 的视图在 Windows 里就是已提交的私有内存**。
⇒ **不需要 `SEC_COMMIT`，也就不会爆 commit。**

**实测收益**：省掉 **30 ms/帧**的比较 pass（他们原话：the 30 ms added there are our compare passes,
which do not run over memory in place）；title 自己的工作在卡上只 +3 ms。

**我们的 `inplace.rs:232` 已经有 `From::Part` → `OpenExistingHeapFromAddress1`。**
**缺的只是「把那段再 map 一次到我们地址」这一步。** 这是可移植的。

### 11.4 `PORT_DESCRIPTORS` 的手法

`9997d25`：标题的 6 条 32 字节 store（`+0x4d9efd0`、`+0x4eec8e0`）被**启动器打补丁**
（**校验原始字节，不同就跳过并记录**），跳到我们的代码：执行 store 并标记槽位 + 4 KiB 块。
`sync_heaps` 用标记代替写监视的变更页。**兜底：每 8 帧问一次监视，每帧整看 16 页。**

⇐ **这是我们 `sync_heaps` 24.5 ms + 每帧扫 ~600,000 槽的正解。**

### 11.5 `THIN` 的手法

`3a99ee6`：标题每帧 **45,000–60,000 次 list 调用**把参数**追加到一个流**；
我们的线程翻译它，**几个 list 并行**。**新增 `list/thin.rs` 912 行。**

⇐ **这是我们「提交线程扛 242 ms、12 个 pipelines 线程 0% CPU」的正解。**

### 11.6 移植评估（用户选的路）

| patch | 改动面 | 可移植性 |
|---|---|---|
| **`PORT_CONSTANTS`** | 小（一段「再映射+开堆」） | **高** —— 我们的 `From::Part` 已在，只缺再映射 |
| `PORT_DESCRIPTORS` | 中（打补丁 + 标记 + sync 接线） | 中 —— 依赖他们的 launcher 补丁机制 |
| `THIN` | 大（912 行） | 低 —— 需要整个 list 层改造 |
| `LAND` / `CARD_STEPS` / `WRITE_SITES` | 未知 | 未读 |

**建议顺序：先移植 `PORT_CONSTANTS`（改动最小、收益 30 ms/帧、且直接命中我们已知的 174 MB）。**

---

## 十二、★ `PORT_CONSTANTS` 的完整手法（已读到源码，可照抄）

改动面：**`port.rs` 新文件 401 行 + `inplace.rs` +76 行**，`host.rs` +3、`lib.rs` +2、`shadow.rs` +8。

### 12.1 四步

```rust
// ① 用 stretch() 找出「一段连续的、同属一个 section 的视图」的完整范围
let Some((first, bytes, section, offset)) = stretch(at, end - at) else { ... };

// ② 用 section handle + offset，为这整段开一个「我们自己的视图」
//    （MapViewOfFile，不是 MapViewOfFile3：普通视图，不占位）
let view = MapViewOfFile(section as _, FILE_MAP_WRITE,
                         (offset >> 32) as u32, offset as u32, bytes as usize);

// ③ 在【我们的视图地址】上开 host heap
let heap = open(device, From::PartialAddress(view, bytes))?;  // OpenExistingHeapFromAddress1

// ④ 之后落在这段内的 title buffer / window 全是这个 heap 里的 placed buffer
let buffer = place(device, &heap, at - region.start, end - at)?;
```

**`REGIONS` 按范围缓存，同一段只开一次 heap；之后该段内所有 buffer 复用它。**

### 12.2 ★★ 为什么必须是「我们自己的视图」

`port.rs` 头部原话，**这就是我第 37 轮想不到的那一步**：

> **Why our own view: a heap opened from an address holds the pages it was opened on: the title
> could not unmap, decommit or protect them while it stands. Opened on our view, the title's own
> views stay free to change.**

我 37 轮一直想「用标题的视图开 heap」——那样标题就没法改映射了。
**他们的解法：同一批物理页，另开一个我们自己的视图。物理页相同（GPU 读到标题写的），但视图归我们（标题随便 unmap）。**

### 12.3 ★★ 三条他们踩过的坑（必须抄进设计）

1. **`OpenExistingHeapFromAddress1` 会锁住那些页** —— 所以 `MOST = 512 MB` 上限
2. **绝不能让我们的 compare/hash pass 跑在这块内存上**：
   > one such pass over memory shared with the PC **removed the device on another tree**
3. **绝不能往这个 heap 里做 tile mapping**：
   > No tile mapping is ever made into this heap (**that removes the device**)

### 12.4 一条它明确声明的假设（要记着）

> the CPU steps of ours that read this memory at submission (fills of constant buffers, the title's
> buffer copies done on the CPU) read **what the title's CPU wrote**, not what a submission still in
> the air writes there: in place nothing tells the flights' writes, so nothing waits for them.

⇒ **in-place 之后，CPU 侧读这块内存时不等在飞的提交。** 他们接受这个（标题的常量本来就是 CPU 的）。

### 12.5 范围限制

`wanted()` 要求 `end <= LOW`（**`LOW = 1 << 32`，即 32 位图形内存**）。
⇒ **只作用于标题那块 4 GiB 以下的图形堆**（常量环 174 MB 在 `0x34e10000`），不是全部内存。

### 12.6 我们的移植改动量估算

| 要做的 | 依据 |
|---|---|
| 加 `stretch()` / `stretch_in()` | `inplace.rs` +76 行，可直接照抄 |
| 加 `counted()` | 8 行 |
| 新建 `port.rs` | 401 行，可直接照抄 |
| `host.rs` / `shadow.rs` / `lib.rs` 接线 | 各 +3/+8/+2 |
| `title_memory_freeing` 里加 `port::forget` | 2 行 |

**合计约 490 行，绝大部分可直接照抄。** 但注意：他们的树比我们多 279 个提交，
`host.rs`/`shadow.rs` 的行号与接口可能已有差异，照抄要逐处核对。