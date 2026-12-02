# 八棵分支树对比：谁解决了内存问题

> 2026-11-26。所有数据来自各仓库 README/API 的实测陈述，不是推断。
> 目的：回答「有没有别的树解决了内存/双倍占用」。

---

## 一、总表

| 仓库 | stars | 最后推送 | 定位 | 内存数字 | 对「双倍占用」的解法 |
|---|---|---|---|---|---|
| **Marvisak/VIctory** | 12,834 | 11-25 | 主项目 | — | `VICTORY_INPLACE`（只第一段） |
| **fxceless/victory-fork** | 3,164 | **11-26** | 我们这棵 | — | 同主项目 + PR 合集 |
| **avatarmanz/VIctory-7900XTX** | 1,322 | **11-26** | **速度（RDNA3）** | **35 GB private** | ★ **`PORT_CONSTANTS`：把标题的堆再映射一次、用地址开 heap → 就地使用** |
| **ivall/xcl** | 8,396 | **11-26** | 另一套兼容层 | — | 独立实现，可对照 |
| **DexNom/VIctory** | 1,001 | **11-26** | 光追/稀疏纹理 | — | `--local-gpu-memory` 等启动参数 |
| **myokex/victory-amd** | 220 | 11-24 | AMD 树 | **约 24 GB** | 与我们同源，成果我们已吃到 |
| **FQY55kai/ZJOU-VICTORY** | 12 | **11-26** | fxceless 分叉 + 着色器移植 | — | — |
| **IAmNotSiob/leonida-ce** | 27 | **11-26** | **静态重编译 + Vulkan** | — | 架构上无镜像，但**还没进世界** |

---

## 二、关键结论：**没有一棵树「解决」了内存问题**

### 2.1 最好的一棵也要 35 GB

| 树 | private 内存 |
|---|---|
| **avatarmanz（19 fps，最快）** | **35 GB** |
| myokex/victory-amd | 约 24 GB |
| **我们（2.9 fps）** | **20.4–21.7 GB** |

**最快的那棵树用的内存最多（35 GB）**，比我们多 70%。
⇒ **速度和内存不是同一个轴。** 我之前 40 轮把「降占用」当成「提速度」的前提，
这个假设**被别人的数据否掉了**——他们没降内存，靠改结构把速度提了 4–6 倍。

**但反过来也说明：我们 20–21 GB 已经是这个家族里最低的之一。** 内存不是我们的短板。

### 2.2 唯一从架构上消除镜像的是 Leonida CE —— 但它还没出世界

`IAmNotSiob/leonida-ce`（GPLv3）走**静态重编译 + D3D12→Vulkan**，
理论上不需要镜像（标题代码直接跑原生）。但现状：

> **Not playable yet.** … the GPU device is lost about 2 minutes later

**它连法务条款之后都过不去。** 而我们已经进世界、有正确画面、2.9 fps。

⇒ **架构上「对」的路，工程进度落后我们一大截。** 短期内不可用。

### 2.3 真正摸到「就地使用」的只有 avatarmanz

`PORT_CONSTANTS`（`86dc109`）的手法，是所有树里唯一真正消掉一份镜像的：

> the stretch is **mapped once more at an address of ours** and opened as a host heap there
> (`OpenExistingHeapFromAddress1`); title buffers and windows in it are **buffers placed in that heap**
> … **nothing tracked, sent up, fetched back or compared**

**收益：30 ms/帧的比较 pass 消失**，卡上只多 3 ms。

**但它只作用于那一段 185 MB 的图形堆**（常量环 174 MB），不是全部内存。
⇒ **连它也只是一块一块地啃，不是整体解决。**

---

## 三、我们和最快的树差在哪（已核实）

| 项 | 我们 | avatarmanz | 差距来源 |
|---|---|---|---|
| 帧时间 | 345 ms | **53 ms** | 见下 |
| `VICTORY_THIN`（list 调用只记录、8 线程翻译） | ❌ 无 | ✅ 912 行新代码 | **主要差距** |
| `PORT_CONSTANTS`（堆就地使用） | ❌ | ✅ | 30 ms/帧 |
| `PORT_DESCRIPTORS`（打补丁报告槽） | ❌ | ✅ | 取代扫 60 万槽 |
| `VICTORY_LAND`（落地在自己线程） | ❌ | ✅ | copy-back |
| `VICTORY_CARD_STEPS`（缺的字节在卡上补） | ❌ | ✅ | 少等卡 |
| `ASYNC_SUBMIT` / `JOIN_PARTS` / `RELAY` | ✅ 有 | ✅ | 已对齐 |
| heap sync 指纹（70–220 → 3 ms） | ✅ **已有**（`9376fd6`） | ✅ | 已对齐 |
| `LEVELS_ON_DEMAND` | ✅ 已开 | ✅ + PR #747 修补 | 部分差距 |

---

## 四、所以「有没有树解决了内存问题」的答案

**没有。**

- 最快的树 **35 GB**，比我们多
- 唯一架构上无镜像的 Leonida CE **还没进世界**
- 唯一真正做到就地使用的 `PORT_CONSTANTS` **只覆盖那 185 MB**

**⇒ 「双倍占用」在这个项目家族里仍然是未解问题，但——
它也不是速度的瓶颈。** 那 4–6 倍差距来自**结构**（THIN / LAND / CARD_STEPS / PORT_*），
不是来自内存。

**这修正了我 40 轮的主线判断。** 用户最初那句「内存膨胀才是主要工作」——
**对了一半**（内存确实是双份，也确实可以局部消掉），
**但提速的钥匙不在内存上。**

---

## 五、建议的下一步（按性价比）

1. **移植 `PORT_CONSTANTS`**（我们 `From::Part` 已在，只缺「再映射一次」）——30 ms/帧
2. **移植 `PORT_DESCRIPTORS`**——取代扫 60 万槽
3. **评估 `THIN`**——912 行，但它是最大的一块（45,000–60,000 次 list 调用/帧）
4. **内存方面**：接受 20–21 GB，不再当主线

---

## 六、实测：在他们的树上跑本机（2026-11-26）

### 6.1 能构建、能启动

| 项 | 结果 |
|---|---|
| 工作树 | `git worktree add /e/victory-7900xtx ref-7900xtx`（`0ce46d5`） |
| 构建 | ✅ **1 分 55 秒**（Rust 1.98.1 固定） |
| 二进制 | 13.99 MB（diag） |
| 启动 | ✅ 进菜单，fps 爬到 11 |

### 6.2 但进不去世界

| 跑法 | private 峰值 | 存活 | **最大 draws** |
|---|---|---|---|
| 默认开关 | 18 GB | 74 s | 12 |
| **他们自己 `play.ps1` 那套开关** | **21.36 GB** | **164 s** | **12** |

**164 秒都卡在加载期，`最大 draws: 12`——一次都没进世界。**

而**我们的树 100–150 秒就进世界**（2674 draws），进世界后 private 才 18.8 GB。

⇒ **他们的树在加载期就吃 21.36 GB，比我们进世界后的占用还高。**

### 6.3 他们自己记录的配置（`scripts/play.ps1`）

```powershell
VICTORY_TEXTURE_NO_WAIT='1'  VICTORY_RELAY='2'        VICTORY_WIDE_BACK='1'
VICTORY_CARD_REHASH_RUNS='1' VICTORY_JOIN_COPIES='1'  VICTORY_INDIRECT_WINDOW='1'
VICTORY_RELAY_COPY='1'       VICTORY_CARD_STEPS='2'   VICTORY_INDIRECT_BATCH='2'
VICTORY_MAP_THREADS='1'      VICTORY_TITLE_PRIORITIES='0'  VICTORY_CARD_AWAKE='1'
VICTORY_SHOW_AFTER='1'       VICTORY_AMBIENT='0.8'    VICTORY_D3D12_DRED='light'
# 非 -Safe 再加：
VICTORY_THIN='1'  VICTORY_JOIN_PARTS='8'  VICTORY_UPLOAD_AHEAD='1'
```

**我们没见过的三个**：`VICTORY_CARD_AWAKE=1`、`VICTORY_MAP_THREADS=1`、`VICTORY_TITLE_PRIORITIES=0`。
**值得在我们自己的树上单独试这三个**——它们不依赖那 279 个提交。

### 6.4 结论

**他们的树不是「拿来就能跑」，是「64 GB 机器上才能跑」。** 我们 31.6 GB 连加载期都过不去。

**能带走的只有两样：**
1. **`port.rs` 的手法**（§12，已记录，可照抄）
2. **那三个我们从没见过的开关**（可单独在我们树上试）
