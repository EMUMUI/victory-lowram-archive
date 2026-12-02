# BC 解码器缺口盘点（2026-11-30，按代码核实）

> 为什么需要它：C 方案（GPU 自己读标题内存）里，shader 拿到的是**控制台的块字节**，
> 没有硬件帮它解。所以每个格式都要我们自己解一遍，Rust 侧是参考，shader 侧镜像它，
> 两边互相对照（`crates/victory-formats/src/bc.rs` 头注释就是这么写的）。
>
> 口径：只统计"块字节 → 4×4 纹素"这一层，`bcpack.rs`（解 DirectStorage 压缩流、
> 把记录还原成块字节）不算在内，但它手里的常量表可以复用。

---

## 一、现状：4 个函数，不是 6 个

`crates/victory-formats/src/bc.rs`，336 行，`pub fn` 只有四个：

| 函数 | 行 | 测试 |
|---|---|---|
| `bc1` | 38 | `bc1_holds_its_four_colours_and_their_indices`、`bc1_with_c0_not_above_c1_has_a_transparent_entry` |
| `bc2` | 新增 | `bc2_has_four_colours_whatever_the_endpoints_say_and_nibble_alpha` |
| `bc3` | 新增 | `bc3_takes_four_colours_and_its_alpha_from_the_bc4_half` |
| `bc4` | 74 | `bc4_interpolates_in_sevenths`、`bc4_below_its_endpoints_has_hard_zero_and_one` |
| `bc5` | 108 | `bc5_takes_red_and_green_from_its_two_halves` |
| `bc7_mode6` | 135 | `bc7_mode6_reads_its_endpoints_and_indices` |

色彩半块抽成三件公用件：`colour_palette(bytes, force_four)`、`colour_indices(bytes)`、`paint(palette, indices)`。
BC2/BC3 用 `force_four = true`：它们的 alpha 在另外半块里，色彩半块**永不编码透明**，
即使 `c0 <= c1` 也是四色不透明（这是它们与 BC1 的唯一区别）。

**BC2 的 alpha 是 4 位**（16 个 nibble，texel `i` 在 bit `4i`，`nibble * 17` 展宽），
不是 3 位——本文件早前写错过一处，已改。

`bc.rs` 头注释自己写着：

> Only the formats that are worth their lines are here so far: BC1 (…) and BC4/BC5 (…).
> **BC7 – 8 modes, each with its own bit layout and partition tables – is not, and neither is BC6H.**

**所以"只完成 BC1–6"这个记忆不准**：BC2 和 BC3 **也没有**，BC6H 也没有，
BC7 只到 mode 6（8 个 mode 里的 1 个）。

调用面：全仓库只有 `inplace.rs` 的测试调 `bc::bc1`（三处），
**这条解码层还没有接到生产纹理路径上**——它现在是 C 方案的原型，不是现役代码。

---

## 二、★ 缺口其实只有三张 64×16 的表

`bcpack.rs`（1,608 行 + `bcpack-tables.bin` 77,982 B）里**已经有的常量**：

| 常量 | 内容 | 对应格式 |
|---|---|---|
| `BC7_BITS: [[u8;4];8]` | 8 个 mode 的通道位宽 | BC7 |
| `BC7_INDEX: [[u8;2];8]` | 索引位宽 | BC7 |
| `bc7_precision` / `pbits` | 端点精度、p-bit 是否参与 | BC7 |
| `ANCHOR2: [u8;64]` | 2-subset 每个分区的 anchor | BC7 |
| `ANCHOR3A` / `ANCHOR3B: [u8;64]` | 3-subset 两个 anchor | BC7 |
| `BC6_BITS: [[u8;4];15]` | 15 个 mode 的通道位宽 | BC6H |
| `BC6_CODE: [(u64,u32);15]` | 模式码与长度 | BC6H |
| `BC6_LAYOUT: [&[Run];15]` | 端点字段位布局（`Run{ch,ep,first,len}`） | BC6H |
| `bc6_index_bits(mode)` | 索引位宽 | BC6H |

**⇒ 端点位布局、索引位宽、anchor 位置全都在手。真正缺的只有：**

| 缺的东西 | 张数/规模 | 用在哪 |
|---|---|---|
| BC7 2-subset 分区表 | 64 × 16 = 1 KiB | BC7 mode 0/1/2/3 |
| BC7 3-subset 分区表 | 64 × 16 = 1 KiB | BC7 mode 0/1/2/3 |
| BC6H 2-subset 分区表 | 64 × 16 = 1 KiB | BC6H mode 1–9 |
| BC6H 端点反量化规则 | 公式（规范里是常量表 + 位扩展） | BC6H 全部 |

之前 `MEMORY-GAP-VERDICT.md` §三.2 说"BC7 的分区表（1,024 项）没有权威来源"——
**这句话要打折**：anchor 那部分（1,024 项里的一半以上）我们早就有了，
缺的只是 texel→subset 的归属矩阵，而且它可以**自动反推**（见下）。

---

## 三、补齐清单与代价

| 项 | 依赖 | 工作量 |
|---|---|---|
| ~~`bc2`~~ | 复用 `bc1` 色彩 + 4 位显式 alpha + 强制 4 色 | **已完成** |
| ~~`bc3`~~ | 复用 `bc1` 色彩 + `bc4` 的 alpha 半块 + 强制 4 色 | **已完成** |
| ~~`bc7` mode 0–7~~ | 两张分区表 + anchor 表 | **已完成，8/8 对拍通过** |
| `bc6h` | 缺 1 张分区表 + anchor 表 + HDR unquantize；位布局 `bcpack` 里已有 | **未做；实测只值 22 MB（0.5%）** |

本轮之后 `cargo test -p victory-formats --lib` = **41 passed / 0 failed**。
**踩坑记录**：写测试时把四色模式的两档插值记反了——`c0` 是暗色、`c1` 是亮色时，
索引 2 得 `(2·暗 + 亮)/3 = 85`，索引 3 才是 170。实现是对的，期望值是错的，
**失败的是测试不是代码**；这种错只有真跑一遍才会被抓到。

**顺序建议**：~~BC2/BC3~~ → ~~BC7~~ → **BC6H 最后**（0.5% 的收益，却要重做一遍
14 个 mode 的扫描 + HDR 反量化）。

---

## 四、三张分区表怎么来：用解码器当 oracle，不靠外部来源

BC7/BC6H 的每个分区号都声明"16 个 texel 分属哪几个 subset"。于是：

1. 造一个块：把 subset 0 的端点设成黑、subset 1 设成白、subset 2 设成中灰，
   索引全部取 0（取 0 时该 texel 就等于它所属 subset 的端点 0）；
2. 交给一个**真的能解 BC7/BC6H 的设备**（D3D11 FL11_0 支持 BC7/BC6H 的 SRV；
   BC 纹理不能直接读回，但可以绑成 SRV 让 compute 采样）；
3. 读回 16 个纹素的亮度 ⇒ **直接就是该分区号的归属矩阵**；
4. 对 64 个分区号各做一次，两张表就有了。

**自证（三条独立检查）**：
- 用 `ANCHOR2`/`ANCHOR3A`/`ANCHOR3B` 交叉验：分区表算出的每个 subset 的
  第一个 texel 必须等于 anchor 表里的值；
- 用真数据验：拿标题的 BC7 纹理，oracle 解码 与 我侧解码 逐 texel 比；
- 用 mode 6 验框架：mode 6 没有分区，先把"取位 → 索引 → 插值"的框架对齐。

基础设施是现成的：`inplace.rs` 已有 WARP 上的 compute rig
（`Rig::shade`、`a_shader_folds_the_same_addresses_as_the_reference`），
加一个"采样 BC7 纹理"的探针是同一套东西。

---

## 四·二 ★ 2-subset 分区表已实测到手（2026-11-30）

探针：`crates/victory-gpu/src/inplace.rs` 的
`the_card_reads_back_bc7s_two_subset_partition_table`（`--ignored`，需要设备）。

做法：`bc7_mode1_block(partition, [0, 63])` 造 mode 1 块（2 subsets、6 位 RGB、
无 alpha/p-bit、3 位索引），两个 subset 端点分别设 0 与 63、**所有索引 0**，
用 D3D12 计算着色器 `Texture2D<float4>::Load` 从真解码器取回 16 个 texel。

**结果：64 个分区全部一次跑通，形状与已知 BC7 一致**——0 竖分、13/14 横分、
26 棋盘、32/33 条纹。已固化进 `crates/victory-formats/src/bc.rs` 的
`PARTITION2`（`anchor2(partition)` 由该表推导，两者不可能互相矛盾）。

顺带踩到并修掉的三处坑：

| 坑 | 现象 | 正解 |
|---|---|---|
| mode 前缀写反 | `put(0b01,2)` 造出来的其实是 **mode 0**，读回的归属全错 | BC7 的 mode 是从低位起"若干个 0 + 一个 1"，**mode 1 = `0b10`** |
| 根签名用了根描述符 | `X4614: A Shader is declaring a resource object as a texture using a register mapped to a root descriptor SRV` | 纹理必须走 `DescriptorTable(SRV(t0))`，根描述符只收 raw/structured buffer |
| 输出缓冲没有 UAV 标志 | `E_INVALIDARG` | `Rig::committed` 建的是 `FLAG_NONE`，UAV 缓冲要 `D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS`，初始状态也要 `UNORDERED_ACCESS` |

还有一处**不是坑、是格式本身**：mode 1 只用到 128 位里的 **127 位**，
最后一位保留（"a BC7 block is 128 bits" 那条断言因此要写成 127）。

---

## 四·三 ★★ 发现一个真问题：`bcpack` 的三张 anchor 表与实测都不符

| 表 | 与实测一致 |
|---|---|
| `ANCHOR2`（2-subset 第二子集） | **14 / 64** |
| `ANCHOR3A`（3-subset 第二子集） | **10 / 64** |
| `ANCHOR3B`（3-subset 第三子集） | **8 / 64** |

两子集块的 anchor 定义就是"该 subset 的第一个 texel"（所以它的索引少存一位），
所以**两套表不可能都对，而分区表是实测的**。

差异样例（partition, 表说, 实测）：

| 分区 | `ANCHOR2` | 实测 |
|---|---|---|
| 0（竖分） | 15 | **2** |
| 1 | 15 | **3** |
| 14（横分） | 15 | **4** |
| 17 | 2 | **1** |
| 18 | 8 | 8 ✅ |

已固化为测试 `the_anchor_tables_disagree_with_the_partition_tables_read_back`
（断言三个数字 14/10/8），修好 `bcpack` 那三张表时必须逐项抬到 64。

**影响面**：`bcpack.rs` 用这些表决定 BC7 记录的索引位宽
（`let n = bits - anchors.contains(&p)`）。表错 ⇒ 位宽错 ⇒ 位流错位。
它现有测试全绿只说明"自己编、自己解"自洽，**从没与真解码器对过**。
好在 BCPack 这条路径目前还没接生产，属于潜伏 bug，不是当前故障。

---

## 四·四 ★ 3-subset 分区表也已实测（同一天）

探针 `the_card_reads_back_bc7s_three_subset_partition_table`，用 **mode 2**
（3 subsets、5 位端点、2 位索引、无 alpha/p-bit），三档灰度 0 / 15 / 31
（展宽成 0 / 123 / 255）。64 个分区一次全过，已固化进 `PARTITION3`
与 `anchor3a`/`anchor3b`。形状与已知 BC7 吻合：11/12/13 竖条带、36 横带、38 棋盘。

**这一轮顺带钉死了一条格式事实**：造块时按"只有 subset 1、2 的 anchor 少 1 位"写，
位数溢出到 131 位（`attempt to shift left with overflow`）。
改成"**每个 subset 的 anchor 都少 1 位，subset 0 的 texel 0 也算**"之后正好 128 位：
`3 (mode) + 6 (partition) + 90 (RGB) + 29 (索引) = 128`。
这条对 mode 0 同样成立：`1 + 4 + 72 (RGB) + 6 (p-bits) + 45 (索引) = 128`，
其中 `16×3 − 3 = 45` —— 又是减 3。**所以 BC7 的 anchor 是"每子集一个、都少一位"，
不是"只有第二个子集少一位"。**（mode 1 的 `2 + 6 + 72 + 46 = 126`，剩 2 位未用。）

---

## 五、★ 标题实际用哪些 BC 格式：实测分布（2026-11-30）

测量手段：`resource.rs` 的 `BY_FORMAT` 在每张 host texture 创建/销毁时累加格式号与字节数，
`host.rs` 的秒级内存行每 6 条约打一次报告（`formats_report()`）。
跑局 `scripts/logs/guard-20261130-021717`（200 s，series-x，private 峰值 19.07 GB，已进世界）。

**格式号就是 DXGI 编号**——`f62`=98=`BC7_UNORM`、`f5f`=95=`BC6H_UF16`、`f47`=71=`BC1_UNORM`，
与 dxgiformat.h 完全对得上。（旧注释里 "`f67` = BC2" 是错的：0x67=103 不是 BC2，BC2 是 0x4A。）

**世界期（11,436 张 / 4,078 MB）按格式：**

| 格式号 | DXGI | 张数 | MB | 我们的解码器 |
|---|---|---|---|---|
| f47 | 71 BC1_UNORM | 3,659 | **922** | ✅ 已有 |
| f62 | 98 BC7_UNORM | 2,481 | **792** | ✅ 已有（本轮）|
| f63 | 99 BC7_UNORM_SRGB | 782 | **544** | ✅ 已有（本轮）|
| f48 | 72 BC1_UNORM_SRGB | 1,480 | **354** | ✅ 已有 |
| f53 | 83 BC5_UNORM | 237 | 164 | ✅ 已有 |
| f50 | 80 BC4_UNORM | 101 | 106 | ✅ 已有 |
| f4e | 78 BC3_UNORM_SRGB | 171 | 74 | ✅ 已有 |
| f4d | 77 BC3_UNORM | 155 | 35 | ✅ 已有 |
| **f5f** | **95 BC6H_UF16** | **78** | **22** | ❌ **唯一缺口** |
| f4a | 74 BC2_UNORM | 2 | 0 | ✅ 已有 |

**BC 家族合计：9,145 张 / 3,013 MB = 全部 host texture 的 74%。**
其中已完成的解码器覆盖 **2,991 MB（73%）**，缺口只有 **BC6H 的 22 MB（0.5%）**。

非 BC 的 1,065 MB（26%）不需要解码器——卡能直接采样：

| 格式号 | 张数 | MB | 备注 |
|---|---|---|---|
| f43 / f2a | 59 + 59 | 272 + 272 | 两个号张数与字节完全相同，可疑，待核（可能同一批纹理被算了两次，也可能真是两个同尺寸的 G-buffer 分量）|
| f1c (28 R8G8B8A8_UNORM) | 82 | 211 | 未压缩 RGBA |
| f1d (29 R8G8B8A8_SRGB) | 1,651 | 108 | |
| f13 (19) | 3 | 78 | 深度 |
| f1b (27) | 2 | 42 | |
| fa (250) | 308 | 34 | 控制台专有格式 |

**⇒ 结论：BC7 是最大的单一 BC 家族（1,336 MB，33%），本轮把它做完是正确的优先级；
BC6H 只占 0.5%，补它是"完整性"而不是"收益"。**

### 5.1 能不能直读：卡能不能写它，和它有几层（2026-11-30 第二趟）

`BY_FORMAT` 每条又记了两件事：纹理的 `Flags` 是否含 TARGET/DEPTH/UAV（**卡能写的，
shader 就不能直读**），以及是否只有一层。跑局 `guard-20261130-031630`（190 s，进世界）：

```
7252 in all of 3796 MB, of which 7182 of 3353 MB the card may not write
                            and 3407 of 1048 MB are one level
```

| 格式 | 张数 | MB | 其中单层 | 卡可写 |
|---|---|---|---|---|
| f47 BC1 | 1,993 | **1,529** | 101 / 61 MB | 否 |
| f62 BC7 | 2,090 | **685** | 1,343 / 94 MB | 否 |
| f63 BC7_SRGB | 358 | **301** | 9 / 5 MB | 否 |
| f43 | 59 | 272 | 57 / 261 MB | 否 |
| f2a | 59 | 272 | 57 / 261 MB | **是（全部）** |
| f53 BC5 | 162 | 133 | 28 / 2 MB | 否 |
| f1c RGBA8 | 74 | 128 | 66 / 118 MB | 部分（4 张 110 MB）|
| f48 BC1_SRGB | 508 | 109 | 22 / 1 MB | 否 |
| f50 BC4 | 79 | 101 | 8 / 8 MB | 否 |
| f1d RGBA8_SRGB | 1,133 | 73 | 1,133 / 73 MB | 否 |
| f13 深度 | 2 | 58 | 2 / 58 MB | **是** |

**三条硬结论：**

1. **BC 家族里没有一张是卡能写的**——DXGI 本来就不许 BC 做 RTV/UAV，实测在本项目成立。
   所以 BC 纹理天然都是"shader 可以直读"的候选。
2. **直读的理论上限 = 3,353 MB（88%）**，即"卡不能写"的那部分。
3. **但单层只占 1,048 MB（28%）**——七成以上是多 mip 链。而 BC1 那 1,529 MB 里
   单层只有 61 MB，**最大的一块绕不开 mip**。

好消息是多 mip 的寻址已经有基础：`Layout::offset_from_bits(mip,x,y,z)` 支持按 mip 折叠地址，
并且早前已验证过"5 种布局 × 各 mip 逐 texel 与 `detile()` 一致"。

### 5.2 ★ 钉页风险：标题几乎不交还内存（2026-11-30 第三趟）

钉页的顾虑是：opened heap 会钉住标题内存的页，标题之后 `VirtualFree`/`VirtualProtect` 会失败
（`inplace.rs` 头注释实测过，错误 87）。所以关键不是"能不能钉"，而是**标题到底想不想还**。

在标题能还内存的两个入口都装了计数（`victory-hle/src/modules/xmem.rs` 的 `note_pages_back`）：
`XMemFreePhysicalPages`，以及 `XMemVirtualAlloc` 带 `MEM_RELEASE`/`MEM_DECOMMIT` 的调用。

跑局 `guard-20261130-033710`（170 s，进世界，private 峰值 19.59 GB）——**全程只有 5 次**：

```
calls=1  pages=160   mb=10
calls=2  pages=176   mb=11
calls=3  pages=608   mb=38
calls=4  pages=1360  mb=85
calls=5  pages=2960  mb=185
```

**累计 2,960 页 / 185 MB，5 次调用。** 对照 BC 纹理的 3,353 MB：

- 标题的内存行为是**只进不出**：整天只还了 185 MB，占直读目标的 5.5%。
- 所以钉住 3,353 MB 不会造成大面积释放失败——**钉页风险可接受**。

⇒ **B 可以按 3,353 MB 规划**，不必缩到"只有单层"的 1,048 MB。

**保留意见（诚实标注）**：这只是"标题原本想还的量"。一个启用了钉页的构建里，
那些原本会成功的释放会变成失败，标题的反应还没测过（可能报错、可能忽略、可能泄漏）。
第一批上线时必须开 `VICTORY_INPLACE_WHY=1` 看失败计数，且要与不开钉页的构建做 A/B。

---

## 五·三 第一批（单层直读）的状态：通路本来就在，门槛不在容量（2026-11-30）

**先说一个发现自己之前没注意的事**：零拷贝直读**不需要 shader 自己解 BC**。
把标题的 tiled BC 纹理直接 placed 进 opened heap，卡拿到的是一张普通的
`VK_FORMAT_BC*` 镜像，指向标题自己的字节——硬件原生解 BC，没有 host copy，省的内存一样多。
这比我原先设想的"shader 读字节自己解"小一个数量级。`resource.rs` 里
`place_title_texture()`（`VICTORY_TEXTURE_PLACE=1`）**早就完整实现了这条通路**，
连"heap 必须取 `max(标题 footprint, GetResourceAllocationInfo)`"这个坑都修过了。

**本轮加的**：`VICTORY_TEXTURE_PLACE_ONE_LEVEL=1`（默认关）——
只放**单层**且**卡不可写**（`flags & 0x7 == 0`）的纹理。
BC 格式按 DXGI 规则不可能做 RTV/UAV，所以"卡不可写"这一半在本项目自动成立；
真正起收窄作用的是"单层"，即实测的 1,048 MB。

**但真正的门槛不是容量，是耦合**（这是 11-29 那次失败的根因，写在这里免得重犯）：

> 放进去的纹理跳过了上传路径，而**上传路径正是标题在等的东西**。
> 实测：press-any-key 的响应从 8,649 张纹理（2,523 MB）掉到 475 张（100 MB）；
> 那个等待的超时回调是这条路径注册的，路径闲置时既不返回、超时后也无可调用
> （`0x2215c27` 调 NULL）。

**`VICTORY_TEXTURE_NO_WAIT=1` 帮不上**——它绕开的是
`crate::watch::title_memory_reading`（运行时重映射时的那把锁），是另一处等待。

### 五·四 ★ A/B 结果：这一批在数据里不存在（2026-11-30）

跑了三趟（`guard-20261130-111908`、`-112520`，开关全开 + `VICTORY_HEARTBEAT=1` + `VICTORY_INPLACE_WHY=1`）。

**先说好消息**：`stuck=true` 一次都没出现，心跳里 `frames_in_5s` 一直是 67–139——
**没有重演 11-29 那次"帧停在 90 不动"的卡死**。

**再说真结果**：一句 `placed in its own memory` 都没有，**一张都没放成**。
于是给放置路径的每个出口都装了计数（`inplace::note_door` / `say_doors`）：

```
counts=[0, 0, 0, 5943, 71, 0, 0, 0] placed=0
        │  │  │  │     │     │  │  └─ 7 驱动拒绝
        │  │  │  │     │     │  └──── 6 字节上限
        │  │  │  │     │     └─────── 5 张数上限
        │  │  │  │     └───────────── 4 卡可写（71 张）
        │  │  │  └─────────────────── 3 多于一层（5,943 张）
        │  │  └────────────────────── 2 tiled 过滤
        │  └───────────────────────── 1 格式过滤
        └──────────────────────────── 0 没有 footprint
```

**6,014 次调用，全部落在"多 mip"或"可写"这两道门上，没有一张是"单层且不可写"。**

### 五·五 ★ 我的 1,048 MB 那个数字是靠不住的（必须纠正）

§5.1 里"3,407 张 / 1,048 MB 是一层"来自 `BY_FORMAT`，
而那是按**宿主纹理自己的 `GetDesc().MipLevels`** 统计的。
问题在于：有几类宿主纹理是**直接从** `HostTexture::new` 建的，根本不经过放置路径——
`resource.rs:624` 与 `631` 的 **twin**（深度/目标的副本，`depth plane twin`、`colour`）就是。

所以那 1,048 MB 里混着**卡本来就要写的东西**，而它们天然不可能被放置。
把它当成"第一批能省的量"是我读错了自己的数据。

**结论：'先做单层'这个分批方式不成立——数据里没有这样一批可放的纹理。**
凡是走到放置路径的、标题自己填充的纹理，几乎都是多 mip（5,943 张）。

### 五·六 那真正的变量是什么

11-29 的实测边界是**字节量**（328 MB 稳 / 333 MB 崩），不是级别或张数；
而这次证明按级别也筛不出安全子集。两次合起来指向同一件事：

> 真正的变量是**耦合**，不是纹理属性。
> 放置一张纹理就跳过了它的上传路径，而上传路径正是标题在等的
> （press-any-key 响应 8,649 张 → 475 张；超时回调 `0x2215c27` 调 NULL）。

所以下一步不是换筛选条件，而是**让被放置的纹理仍在上传路径上记账**：
保留"这张纹理已就绪"的信号与其回调，只把真正搬字节的那一步省掉。
这件事做成之后，多 mip 的 5,943 张才有资格谈；做不成，placed 这条路应当正式判死。

下一轮跑局要同时看三样：
帧数与 `VICTORY_HEARTBEAT=1` 的 `moved/stuck`（判"标题是否卡在等待"）、
`VICTORY_INPLACE_WHY=1` 的placed 计数、以及抓帧画面。

---

## 六、★★ BC7 解码器：全部 8 个模式已与真解码器逐通道一致（2026-11-30）

`crates/victory-formats/src/bc.rs` 的 `bc7()` 现在解全部 8 个模式，
**8/8 通过与显卡对拍**（96 个随机块，容差 2/255）：

```
mode 0: every channel agreed    mode 4: every channel agreed
mode 1: every channel agreed    mode 5: every channel agreed
mode 2: every channel agreed    mode 6: every channel agreed
mode 3: every channel agreed    mode 7: every channel agreed
```

两个测试分工：

| 测试 | 需要设备 | 作用 |
|---|---|---|
| `inplace::tests::the_card_and_our_decoder_read_the_same_bc7_blocks` | 是（`--ignored`） | 8 模式 × 12 随机种子，随机端点与索引 |
| `bc::tests::blocks_checked_against_the_card_still_decode_the_same_way` | 否 | 3 个已对拍过的块（mode 1/4/7）作黄金样本，改动解码器时立刻报警 |

**这是唯一能证明布局正确的办法**——自己编、自己解永远自洽，全 0 索引的探针也测不出位宽。

### 6.1 测量方法：单比特扫描

`scanning_one_bit_at_a_time_maps_a_modes_fields` 把所有位置零、只开一位，
看显卡的哪个纹素、哪个通道、以多大灰度变化，再把相邻同类位合并成区间。
**区间长度 = 字段宽度，区间内的灰度序列 = 位序**。不靠记规范，靠量。

### 6.2 测出来的真实结构（四处都与我的假设不同）

| 事实 | 我原先以为 | 实测 |
|---|---|---|
| **mode 1 的 p-bit** | 无 | **每个 subset 一个共享 p-bit**（bit 80、81）。单开一位让该 subset 的 8 个纹素整体 +2 灰度。`16+6+72+2+46 = 128` |
| **anchor 的定义** | "该 subset 的第一个纹素" | **不是**。partition 0 的短索引在 texel **0 和 15**，而 subset 1 的第一个纹素是 **2** |
| **mode 3 的 alpha** | 7 位 | **没有 alpha**。`4+6+4×21+4+30 = 128`，没有多余位放 alpha |
| **mode 4/5 的两套索引** | 主索引给颜色 | index-selection 位为 **1** 时两套互换（翻转该位 alpha 跟着动，就是这么测出来的）|

各模式实测位数合计（全部正好 128）：

```
mode 0: 1 + 4 + 4×12 + 4 + 45 = 128
mode 1: 2 + 6 + 4×18 + 2 + 46 = 128
mode 2: 3 + 6 + 6×15 + 29       = 128
mode 3: 4 + 6 + 4×21 + 4 + 30   = 128
mode 4: 5 + 2 + 1 + 2×21 + 31 + 47 = 128
mode 5: 6 + 2 + 2×29 + 31 + 31  = 128
mode 6: 7 + 2×29 + 63           = 128
mode 7: 8 + 6 + 8×5 + 4 + 30    = 128
```

### 6.3 ★ 撤回上一轮的结论（重要）

本文件 §四·三 曾写"`bcpack` 的三张 anchor 表与实测只有 14/10/8 一致，是 bug"。
**那个结论错了，现予撤回。** 三张表是格式常量、是对的；
错的是我"从分区表推导 anchor"的假设——anchor 不是子集的第一个纹素。
当时那个测试断言 14/10/8，本质是拿错误假设去判正确数据。

已改为 `the_anchor_is_not_the_first_texel_of_its_subset`：
断言 `ANCHOR2[0] == 15` 而 `PARTITION2[0]` 的 subset 1 从 texel 2 开始，
把"两者不是一回事"这件事钉住，防止以后有人再把它们合并。
`anchor2/anchor3a/anchor3b` 也改回直接读 `ANCHOR2/3A/3B`。

**`bcpack` 不需要修。** 教训：一个"表与实测不符"的结论，先怀疑自己的假设。


