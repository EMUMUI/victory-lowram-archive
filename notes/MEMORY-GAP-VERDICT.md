# 与 XSX 原生的内存差距：定案（2026-11-28）

> 目标：运行内存 6–8 GB、显存约 6 GB、合计 ≤16 GB，且能进菜单、能进世界、画面正确。
> **结论：这台机器（RTX 5060 8 GB / 31.6 GB RAM）达不到前两条；后两条已达到。**
> 下面每一条都有实测数字或源码行号，标注了是实测还是推断。

---

## 一、先给结论：差 12 GB，差在哪

```
目标合计            16 GB 上限（内存 6–8 + 显存 6）
实测（series-x 最优） 19.4 GB 内存 + ~5–7 GB 显存 = 24–26 GB
差                  ≈ 8–12 GB
```

**构成的物理来源（实测，一次进世界的运行）：**

| 块 | 实测 | 是谁的 |
|---|---|---|
| 标题自己（heaps + page views + write-combined 等） | 13,132 MB 提交 / **约 6–7 GB 实际驻留** | 游戏按 XSX 13.5 GB 预算分配 |
| host textures（纹理副本） | 3,100–5,045 MB | 本层（GPU 读不到标题内存） |
| host copies（buffer 副本） | 178–3,700 MB（随阶段增长） | 本层 |
| staging | 17–97 MB | 本层（**不是问题**） |

**⇒ 差距的三个来源，按大小排：**

1. **标题工作集（最大）**：游戏自己按 13.5 GB 预算分配。series-x 档下它就要 9.5–13 GB 提交。
   **我们无权改小它**——除非降档（series-s → 黑屏，见 §二.1）。
2. **纹理副本 3–5 GB**：主机统一内存里 GPU 直接读；PC 上 D3D12 不能任意引用进程普通内存，
   必须复制成 GPU 资源（见 §三）。**显存装不下（扣掉 render target 后约 4 GB），必然溢出到系统内存。**
3. **buffer 副本 0.2–3.7 GB**：可部分就地消除（已做到约 1/3，见 §三.1）。

---

## 二、已排除的路（都有实测，不要再走）

### 1. `--console series-s` 降档 —— **会把画面弄黑**

| 档位 | 私有内存 | draws 峰值 | 抓帧 |
|---|---|---|---|
| `series-x` | 17.95–19.4 GB | 2,558–3,222 | 黑 20–52 / **世界 79–150** / **菜单 16–32** |
| `series-s` | 15.5 GB | 3,192 | **906 张全黑，字节数完全相同（1,586 B）** |

省 5.9 GB，画面没了。**第三方 DKING 整合包也黑屏，就是因为它也用了 series-s。**
`play_vkd3d.bat` 已改回 `series-x`。

**教训（我的方法错误）**：先只量了内存就把它当「最大收益」固化，没量画面。

### 2. 驻留管理器（`MakeResident`/`Evict`）—— vkd3d 只做优先级提示

源码 `vkd3d/device.c`：
```c
MakeResident → priority.residency_count++ ; vkSetDeviceMemoryPriorityEXT(memory, prio)
Evict        → --residency_count ; 归零时 vkSetDeviceMemoryPriorityEXT(memory, 0.0f)
```
**没有任何“立即驻留/驱逐/搬数据”的调用。** `VK_EXT_pageable_device_local_memory` 本身只提供优先级提示。

实测（新增 `VICTORY_RESIDENT_ALL=1` 探测，每秒把在册纹理全部设同一优先级）：
```
objects: 2 → 68 → 365 → 436 → 480 …（98 次）
拒绝：0        host textures: 3,983 → 4,226 MB（继续涨，没降）
```
**所有纹理同优先级 = 没有区分 = 驱动没有理由移动。**

更根本：实测**没有冷纹理**（5,707 张全部在 100 ms 内被采样，闲置 0 MB），
**没有可逐出的东西**。

### 3. 降 `TEXTURE_ROOM_PERCENT`（95 → 70）—— 不划算

| 配置 | draws 峰值 | 私有峰值 | host textures | 画面 |
|---|---|---|---|---|
| 1536 / 95% | **3,222** | 19.40 GB | — | ✅ 79/16 |
| 1536 / 70% | **912**（−72%） | 18.83 GB（−0.57） | 4,304 MB（没降） | ✅ 69/16 |

**纹理内存没降，绘制量掉七成。** 额度压低的不是“占用”，而是“能进显存的张数”。

### 4. `VKD3D_CONFIG=debug_wave64_simulation`

会把 `WaveLaneCountMin` 抬到 64，使 `lower.rs` 的降级条件（`host_max_wave() == 32`）失效，
**原本能降到 32 的程序不再降级、已降级的又变成 32 < 64 被拒**——两头堵。实测内存停在 7.5 GB 卡住。

### 5. 伪造 `[32, 64]` 波宽元数据 —— 被 DXIL 校验器拒绝

改 `shader.rs` 的元数据节点写两个值，**7 个测试全部在 `v.DXIL validation failed` 挂掉**。
`[64,64]` 通过 DXIL 但 vkd3d 拒；`[32,64]` 被 DXIL 拒。**这条路两头都不通。**

### 6. 其它早前排除的

- `CreateHeap(D3D12_HEAP_FLAG_SHARED)` → `REFUSED 0x80070057`
- 多段 placed buffer 拼「holes」→ 绑定点只有一个 `BufferLocation`，跨 section 不连续
- 分页 bump 分配器 → holes 1,452 → 1,468 MB，没动
- `VICTORY_LEVELS_ON_DEMAND` → 用 `Tiled.full` 上限记账，数字不可比

---

## 三、仍在的两条真路

### 1. Buffer 就地零拷贝 —— **已做到，但覆盖率受限于“页连续性”**

可行接口（不是文档常说的 UPLOAD 堆）：
```
OpenExistingHeapFromAddress / FromAddress1   (ID3D12Device3 / ID3D12Device13)
OpenExistingHeapFromFileMapping              (ID3D12Device3)
→ CUSTOM / MEMORY_POOL_L0 / WRITE_BACK 堆
→ CreatePlacedResource 放 buffer
```
**GPU 读写的就是进程那块内存，没有第二份。** 实测：GPU 读回的字节与 CPU 逐字节比对 **16/16 一致**，
已能覆盖 884–1,088 MB 的窗口。

**覆盖率上不去的原因**：一个 4 MiB 窗口底下的 64 个 64 KiB 页常常来自不同 section
（标题在不同时刻分配），而 placed buffer 必须是同一 section 的连续一段。**目前约 1/3。**

### 2. GPU 直接采样标题内存（shader 解 swizzle）—— 数学已验完，工程量大

**已验证的三阶段（全部通过）：**
- ① `Layout::offset_from_bits` 纯位运算复算，与 `Layout::offset` 在 20,000+ texel × 6 种布局上全一致；
- ② `Layout::sample_bilinear` 与独立定义逐通道一致（289 点）；
- ③ **真跑 HLSL（WARP）**：位折叠算地址，与 Rust 参考在 3 种布局 × 1024 texel 上全一致；
  shader 式取址与 `detile()` 产出逐 texel 一致。

**但工程量在别处**：`bcpack` 解的是 DirectStorage 的 BCPack 流，**不是 BC1–BC7 块格式**；
CPU 侧原本**一行 BC 解码都没有**。已完成 BC1/BC4/BC5/BC7-mode6（`victory-formats/src/bc.rs`，35 tests 全绿），
**但 BC7 的分区表（1,024 项）没有权威来源，不能凭记忆写。**

**收益上限 2.7 GB，补不上 8–12 GB 的差。**

---

## 四、要达到目标，只有三条（都不是本机可解）

| 方案 | 能省 | 代价 / 现实性 |
|---|---|---|
| **换 ≥12 GB 显存**（最好 16 GB） | 纹理副本 → 0，内存回 ~13 GB | 硬件成本；这是唯一能接近 13–14 GB 的路 |
| 降纹理质量（低 mip / 小分辨率） | 最多 4 GB | 实测降额度方式 draws −72%，不是办法；要真降 mip 需改采样路径 + 帧哈希校验 |
| 完整 shader 侧解 swizzle + 全部 BC 模式 | 2.7 GB | 以周计的子系统，且只对 0.27% linear 友好 |

**在有 12 GB 显存的卡上，本层的账可以压到接近 0（副本全在显存），总内存 ≈ 13 GB——这才是「接近原生」的路径。**

---

## 五、本轮真正落袋的配置（都在 play_vkd3d.bat，均有实测支撑）

| 配置 | 效果 | 依据 |
|---|---|---|
| `-Console series-x` | 有画面（series-s 全黑） | 抓帧 A/B |
| `VKD3D_WAVE_RELAX=1`（我们给 vkd3d 的第三处补丁） | 拒绝 3→0；关掉 draws 3,192→8 | A/B |
| `PIPELINE_WORKERS=8` | `being made` 丢弃 2,688→6.7/帧 | A/B |
| `CARD_ROOM_FOR_TARGETS_MB=1536` | draws 2,558→3,222、fps 打满 30 | x 档 + 抓帧 |

**vkd3d 三处补丁**：①host 指针保活；②导入失败不静默降级；③`VKD3D_WAVE_RELAX`（放宽 WaveSize 校验）。

**victory 两处修复**：`builder_runs` 等待而非一票否决；`builder_off` 改为按帧跳过（`skip_frame`）。

---

## 六、跑局铁律（血换的）

- 一律走 `scripts/run_guarded.ps1`；护栏 `MinFreePhysGB 4.5`、`MinFreeCommitGB 14`、`MaxPrivateGB 19`、宽限 150 s。
- **机器基线就占 10.5 GB**（实测），所以 victory 最多只能到 ~18 GB 就会触到 4.5 GB 物理底线。
  **两次整机黑屏卡死都是我的护栏配得太松造成的。**
- **任何配置改动都要同时验两件事：内存数字 + 抓帧画面。** 只看内存会把“画面没了”当成功。
- 抓帧：`VICTORY_CAPTURE=<dir>`，按文件大小分类（<10 KB 黑 / 1–2.6 MB 世界 / >2.6 MB 菜单）。
- `.bat` 必须 CRLF；PowerShell/Python 的路径转义会吃字符。

---

## 七、★ 画面「黑色未着色部分」的归属（2026-11-28 用户确认）

**用户当场看到世界画面后确认：世界能进去、能看到，但有很多黑色未着色部分。
这是上游着色器的缺陷，不是本层的呈现 bug。社区成员都是自行修着色器才让它工作的。**

**⇒ 优先级：先解决内存，着色器修复留到内存解决之后（去找社区的修复项目或自行修）。**

### 我的两个错误推断（记录以免重犯）

1. ❌ 我说「世界渲染为黑，是呈现源选错（缺 last-writer 挑选）」——
   实际是**上游 shader 坏**。呈现源工作正常：字幕能正常显示就是证明
   （`frame-6312.png`：黑底 + 中文字幕【两年前，罪恶城】）。
2. ❌ 我说「`levels=[255×5, 0×7]` 说明世界曾亮过然后变黑」——
   实际那是**菜单亮 → 加载画面黑**。A/B 证实：关掉 `VICTORY_LATE_WAIT` 同样有该序列，
   且黑帧从 frame=1 就开始（启动早期），与 late wait 无关。

**教训：「画面黑」要区分三件事——(a) 本层没呈现、(b) 本层呈现了错的目标、(c) 上游没画出来。
字幕能显示就说明 (a)(b) 都正常，问题在 (c)。**

### 顺带确认：`VICTORY_LATE_WAIT=1` 是正收益，不是元凶

关掉它：draws 11（没进世界）。开着：draws 3,862、fps 35.9。已验证无关黑帧，保留。
