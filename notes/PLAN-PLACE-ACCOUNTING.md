# 方案定稿:让 placed 纹理走上传队列(A 步已定位到唯一落点)

> 依据:今天(2026-11-30)全部实测 + 反汇编 + 源码追查。方案分 A/B/C/D 四步,**A 步零风险、必须先过**。

---

## 一、病因(已定位到代码级)

### 崩溃点

```asm
0x2215ca6  mov  ecx, 0x3e8          ; 1000 ms
0x2215cab  call 0x92eca0            ; Sleep(1 秒)
0x2215c64  mov  ebx, 0x1e           ; 30 次
0x2215c69  cmp  r15, rax            ; 被等的值变了吗
0x2215c6c  jne  0x2215c44           ; 变了 → 重新等
0x2215c6e  dec  ebp                 ; 没变 → 倒计时
0x2215c70  je   0x2215c76           ; 到 0 → 走崩溃
0x2215c1f  dec  dword ptr [rsp+0x28]
0x2215c23  inc  dword ptr [rsp+0x28] ; dec 紧跟 inc,净效果 0(人工崩溃桩)
0x2215c35  mov  dword ptr [0], 0     ; 故意写地址 0
```

**标题等 30 秒,等不到就故意自杀。**

### 这个坑以前踩过一次,而且已经记在代码里

`resource.rs` 里那段注释(placed 纹理的 `filled` 标志):

> The first version of this line excluded placed ones (`in_place.is_none() && fills(..)`),
> which said "this texture is neither filled by the title nor rendered by us": nothing then
> kept its contents in step with the memory, and the title's own bookkeeping had nothing to
> find (`+0xf6349`, `+0xf2c78d`, **`+0x2215c35`** — three faults, one of them a bitmap index
> run off the end of its table).

**`+0x2215c35` 就是上面那个 "mov dword ptr [0], 0"。** 也就是说:**"placed 纹理如果丢了记账,就崩在这里"这件事,已经被验证过一次,修法是 `host.filled = fills(&r.desc)`(placed 也算 filled)。**

### 但那只修了第一层

`filled` 管的是"内容是否来自标题内存"。**第二层——上传队列——placed 纹理仍然不在里面**,因为:

| 事实 | 位置 |
|---|---|
| placed 纹理的 `HostTexture` 是 `new_in_place`,`bytes: 0`,**没有 staging** | `resource.rs:2404` |
| staging 是上传队列的载体:`staging()` 从标题内存建 | `texture.rs:1465` |
| 队列步骤是小队项:`defer_texture(staging)` | `host.rs:7907` |
| 已经上传且不脏的纹理**照样入队**(只是跳过 copy) | `texture.rs:732` |

⇒ **placed 纹理没有 staging ⇒ 不进队列 ⇒ 那条路对它是空的。**

而 `inplace.rs` 记着这条路的观测证据:

> press-any-key responses fell from 8,649 textures (2,523 MB) to 475 (100 MB)

## 二、A 步(零风险,先做)

### 做什么

给 placed 纹理**也建一份 staging 记录**,让它进入 `defer_texture` 队列;但 `refresh` 时**立刻返回**(数据已经在卡能读的地方,不需要 detile)。

### 落点(唯一一处 + 一个小开关)

```
crates/victory-gpu/src/resource.rs  约 2404  HostTexture::new_in_place
crates/victory-gpu/src/texture.rs   约 1465  staging():placed 纹理返回一个空 staging
crates/victory-gpu/src/texture.rs   refresh_timed():placed 时立即返回 0
```

开关:

```
VICTORY_PLACE_KEEP_ACCOUNTING=1    开;默认关 ⇒ 行为一字不变
```

### 验收(与基线逐项一致才算过)

跑一趟 `PLACE_MB=0`(不放置任何纹理)+ 新开关,与今天基线对比:

| 指标 | 基线(173952 / 173952-同配置) | A 步要求 |
|---|---|---|
| `frames_in_5s` 尾部 | 148-151 | **≥ 140** |
| `private` 峰值 | 19.05 GB | **±0.5 GB 内** |
| `host textures` | 3,518-3,612 MB | 不涨 |
| 心跳 `stuck` | false | false |
| 崩溃 | 无 | 无 |

**A 步的意义**:证明"给 placed 纹理加 staging 记账"本身不改变任何现有行为。
**A 不过 ⇒ 方向错,停,不写 B。**

## 三、B/C/D 步(只有 A 过了才做)

| 步 | 配置 | 验收 |
|---|---|---|
| B | `PLACE_MB=64` + 开关 | `frames_in_5s ≥ 100`(**现在的失败值是 2-15**)且 `host textures` 开始降 |
| C | `PLACE_MB=256` / `512` | 同上,看能放多少 |
| D | 全量 | `host textures` → 0,`NON_LOCAL` 跟着降 |

**B 步是真正的判决点**:如果加了记账、`frames_in_5s` 还是掉到 2,说明"上传路径记账"不是标题等的东西,方案作废,回到反汇编挖 `0x4fa06d4`。

## 四、护栏(不动)

```
-MinFreePhysGB 5.0 -GraceFloorGB 5.0 -MinFreeCommitGB 12 -MaxPrivateGB 23 -SampleMs 250
```

今天实测:被 `available<=5GB` 拦下时机器完好(最低 4.83 GB,未击穿)。

## 五、判据(今天被假信号骗过两次,固定下来)

**「进了加载」必须三条同时成立**:
1. `disk` 有活跃读数(不是 0%)
2. `draws/frame` 在爬升(不是恒定 12)
3. `private` 在涨(不是平在 11.67 GB)

**「放置生效」必须两条同时成立**:
1. `host textures` 在降
2. 上面三条加载判据仍成立(否则只是"没加载所以没内存"的假象)

## 六、今天的教训(写进方案,防止重犯)

| 我犯过的错 | 判据修正 |
|---|---|
| 用 `BAR1=8192` 判"ReBAR 没开" | 8 GB 卡没开时 BAR1 是 **256 MB**;8192 是开着的表现 |
| 把 vkd3d 的 "heap too small for effective ReBAR" 读成"ReBAR 没开" | 那句说的是**显存太小撑不起 HVV**,与开关无关 |
| 看到 `private 13.41 GB / fps 28` 就当大胜 | `disk 0%`+`draws 12` ⇒ 停在菜单,一秒没加载 |
| 猜 `write-combined` 6.5 GB 是今天的开关造成的 | 基线(全关)就是 7,082 MB,**不是我们的** |
---

## 七、A 步实测(2026-11-30 19:35 / 19:41):两趟都没崩,但**没能区分开**

### 代码改动(已落地,默认关)

| 位置 | 改动 |
|---|---|
| `resource.rs::placed_over_memory` | 新增:这张纹理是不是**我们**放置的(`HostTexture::place.is_some()`,不是 `host.placed` —— 后者是标题自己放置的) |
| `texture.rs::keep_placed_in_the_queue` | 新增开关 `VICTORY_PLACE_KEEP_ACCOUNTING=1`(默认关) |
| `texture.rs::upload` | `first_use` 之后、`staging()` 之前插入:placed 纹理 → `list.defer_host(\|\| {})` 空步骤入队,**零分配**,然后 return |

**关键设计:不建 staging。** 给 placed 纹理建 staging 会分配 `total` 字节的真缓冲,把省下的内存又吃回去。空闭包只让队列有节奏,不占一个字节。

### 两趟(150 s、`PLACE_MB=32`、`PLACE_ONE_LEVEL=1`、同护栏)

| | 开记账 `193533` | 不开 `194103` |
|---|---|---|
| `frames_in_5s` | 131→147→150→148→147→150→149→150→145→149→148 | 130→149→149→149→100→151→142→120→**32** |
| 峰值 private | 19.47 GB | 18.18 GB |
| 最低可用物理 | 5.55 GB | **3.79 GB**(击穿) |
| 停止原因 | `available<=5GB` | `available<=5GB` |

### 结论:这一轮**不能**说"记账修好了放置"

**两趟都被 `available<=5GB` 拦下,都没活到"placed 让标题卡死"那个时刻。**

- 历史失败形态是 `frames_in_5s` **掉到 2-15 并停在 `stuck=true`**,而这里两趟都在物理内存耗尽前保持 145-151,最后掉下去是**因为内存被抽干**,不是因为放置。
- 所以「记账开关有没有用」这个问题,**这一轮没答上**。只能说:加了这个空步骤之后,32 MB 档在跑到 120 秒时**没有变得更糟**。

### 为什么没活到那一步

`MaxPrivateGB 23` 抬了,但真正的闸是物理内存:爆发要 6 GB,爆发前只剩 9-10 GB。
**和 §十二 那条结论一致:`avail` 才是硬约束。**

⇒ 要真正区分,A 步得改成**不追求进世界**:用一个更小的 `PLACE_MB`(8 MB)+ 更短的跑局,让它在菜单/加载早期就走完"放置 8 MB 纹理 → 继续推进"这段,看 `frames_in_5s` 是否保持。
或者更彻底:接受"内存不够,任何跑局都活不过爆发"这个前提,**改判据**——不比峰值,比**同一时刻(比如 100 s)的 frames 与 draws**,两趟已可对比。

---

## 八、A 步三次都白跑:实验对象根本没进代码(2026-11-30 19:35 / 19:41 / 19:53)

诚实记下来,因为这是同一种错误的连续三遍。

| 趟 | 配置 | 结果 | 为什么无效 |
|---|---|---|---|
| `193533` | `PLACE_MB=32` + `ONE_LEVEL=1` + 记账 | `placed=0`,`counts=[0,0,0,1187,72,0,0,0]` | `ONE_LEVEL` 把候选全滤掉(door=3 多层的 1,187 个、door=4 可写的 72 个) |
| `194103` | 同上,记账**关** | `placed=0`,同上 | 同样的原因;**两趟都是基线,当然一模一样** |
| `195302` | `PLACE_MB=32`,去掉 `ONE_LEVEL` | `placed=0`,`counts=[0,0,0,0,0,0,2,0]` | **32 MB 上限比单张纹理还小**,door=6(字节上限)拒了仅有的 2 个候选 |

⇒ **三次都没有一张纹理被放置,`keep_placed_in_the_queue` 那段代码一次都没执行。**

### 教训

**跑实验前先确认实验对象真的产生了。** 判据现成:日志里那句

```
why title textures were not placed: ... counts=[...] placed=N
```

`placed=N` 必须是 **> 0**,否则这一趟什么也没测。这一条应该和「进了加载」的三条判据并列,
写进每次跑局的第一检查项。

### 顺带:第三次那趟的掉帧不是放置造成的

`195302` 的 `frames_in_5s` 142 → 99 → 119 → 83 → 10 → 3 → `stuck=true`,看着像 placed 的历史失败。
但 `placed=0`,而且掉帧时 `avail` 从 7.73 → 4.03(爆发),`phys 7.80 → 5.99`。
**是爆发把物理内存打穿,不是放置。** 又差点把"内存不够"误读成"放置有害"。

### 下一步

`PLACE_MB` 必须抬到能装下一张真实纹理。已知候选里单张最大多少?door=6 拒了 2 个,
说明 32 MB 不够。改 `PLACE_MB=256` 重跑,并且**先看 `placed>0` 再谈别的**。

---

## 九、★ 找到了:`placed=0` 的真因是 `place_for_at_least` 全部失败(2026-11-30 20:19)

### 三次白跑之后,诊断把答案指出来了

新加的两个计数器(`inplace::note_placed_ask` 和 door 8)一趟就定位:

```
counts=[0, 0, 0, 0, 0, 0, 0, 0, 2398]   placed=0   switch=true   asks=2398
                                 ↑ door 8
```

- `switch=true` —— 开关读到了,**不是环境变量问题**
- `asks=2398` —— 入口进了 2,398 次,**不是路径没走到**
- `counts[0..8]=0` —— 前面的门(footprint / format / tiled / level / count cap / byte cap)**一个都没拒**
- `counts[8]=2398` —— **全部倒在 `place_for_at_least`**

### 那一行原来是静默失败的

```rust
let placed = crate::inplace::place_for_at_least(start, info.size, want, true)?;
//                                                                        ↑ 这个 `?`
```

`?` 直接 `return None`,**不打任何 door**。所以从外面看,"开关开着、一张没放、所有门都是 0",
看起来像"没有候选纹理",实际是"每个候选都在同一处倒下,而那一处不说话"。

形状明细印证:

```
dim2 f29 mips1: placed 0, refused 0, no heap 147 个 147 KB
dim2 f61 mips1: ... no heap ...
```

### ⇒ 结论:在当前配置下,`inplace` 这条路是完全关闭的

`place_for_at_least` 要的是「标题内存里一段**连续、可映射**的区间」,而现在一张纹理都开不出来。

这解释了为什么:
- 七档 `PLACE_MB` 实测全部掉帧 —— 那时可能也是 `placed=0`,**测的根本不是放置**
- `154828` 那趟"放了 7,271 张、画面全对" —— 那个 7,271 是 `host.placed`(**标题自己**放置的),
  不是我们放置的(`TEXTURE_COUNT` 一直是 0)

### ★ 需要回头修的判断

`ROADMAP-MEMORY.md` 里「placed 的可用量为 0(七档实测,32 MB 就掉帧)」这条结论,
**其证据链现在有洞**:如果那些跑局 `placed` 也是 0,它们测的是"开着放置开关但什么都没放"的
状态,而不是"放了一部分"。这条需要在重新能放置之后重测。

### 下一步

要真的放置,得先让 `place_for_at_least` 能成功。它失败的原因写在 `inplace.rs` 里
(`Cover::Holes` / `Cover::Scattered`):标题的纹理内存被切成 64 KiB 视图链、或跨多个 section。
这正是 11-30 早些时候 §八 记录的「1,881 MB 有洞 + 459 MB 散页」——**结构性,不是参数**。

---

## 十、★★ 放置终于真的发生了,而帧数一点没掉(2026-11-30 20:25)

### 缺的四个前置开关(全部补齐后才算真的在测)

| 开关 | 少了它会怎样 |
|---|---|
| `VICTORY_INPLACE=2` | `place_for_at_least` 第一行 `if level() < 1 { return }` 就返回,**一张都放不了** |
| `VICTORY_INPLACE_SECTION=1` | `in_section` 恒为 `None`,每个 ask 落到 `WHY_HOLES` / `WHY_SCATTERED` |
| `VICTORY_SECTION_CHUNK_MB=256` | 页池是 `SEC_RESERVE`,保留的 section 开不成 heap |
| `VKD3D_TEXTURE_IN_PLACE=1` | vkd3d 用 `ALLOW_ONLY_BUFFERS` 填堆标志,**所有纹理被拒**(11-29 验过) |

**之前四趟跑局一个都没设。** 所以它们测的是"开关开着但一张纹理也放不进去",
而 `ROADMAP` 里"placed 七档实测、32 MB 就掉帧"的依据链就断在这里。

### 这一趟(`run-20261130-202521`,120 s,`PLACE_MB=256`,记账开关开)

```
counts=[0,0,0,0,0,0,8038,0,0]   placed=154   switch=true   asks=8549
```

- **`placed=154`** —— 第一次真的放置
- `counts[6]=8038` —— 256 MB 字节上限拦下其余(**预期**,要的就是放一部分)
- `counts[8]=0` —— **没有一个倒在 `place_for_at_least`**

形状明细第一次有内容:

```
dim3 f28 mips1: placed 28 个 98 MB, refused 16 个 1.3 MB, over cap 38 个 194 MB
dim3 f67 mips1: placed 11 个 61 MB, over cap 38 个 178 MB
dim3 f42 mips1: placed  9 个 57 MB, over cap 48 个 195 MB
```

### ★ 帧数:149-151,一波不掉

```
frame= 878 +5s=150   stuck=false
frame=1178 +5s=150   stuck=false
frame=1477 +5s=149   stuck=false
frame=1628 +5s=151   stuck=false
frame=1777 +5s=149   stuck=false      <- 此时 154 张纹理已放置
frame=2052 +5s=132   stuck=false      <- 物理内存开始被抽干
frame=2177 +5s=23    stuck=true       <- `available<=5GB`,不是放置
```

**和 `PLACE_MB=0` 的基线(148-151)完全一致。**

⇒ **「放置会让标题掉帧」这条结论,用真正生效的配置复现不出来。**

### 这意味着什么

`ROADMAP-MEMORY.md` 的 §十 写着「placed 的可用量为 0(七档实测,32 MB 就掉帧)」,
以及 §九 的「placed 这条路在现有架构下可用量为 0」。**这两条现在都需要重估:**

- 那七档实测里 `placed` 很可能是 0(那时缺前置),测的是"什么也没放"
- 而今天真正放了 154 张之后,帧数与基线一致

### 还没答的问题

1. **记账开关到底有没有用?** 这一趟开着它,而它现在可能是多余的了——因为
   `upload()` 对 placed 纹理本来就会 `first_use`。要单独关掉它跑一趟才知道。
2. **`host textures` 有没有降?** 这趟末张是 `6965 个 2522 MB`。基线的世界期是 3,518-3,612 MB,
   但两趟到达的阶段不同,不能直接比。要在同一时刻对齐。
3. **能放多少?** 256 MB 的上限拦下了 8,038 个 ask。放开到 512 / 1,024 MB 会怎样?

---

## 十一、放置的真实边界:255 MB 稳,765 MB 崩(2026-11-30 20:25 / 20:32)

两趟同配置,唯一变量是 `VICTORY_TEXTURE_PLACE_MB`:

| 跑局 | 上限 | 实际放置(日志两栏相加) | 帧数 | 结果 |
|---|---|---|---|---|
| `202521` | 256 MB | 98 私有无 217 MB + 56 mapped 38 MB = **255 MB** | **149-151 全程** | ✅ 跑满 120 s,被 `available<=5GB` 拦下 |
| `203257` | 1024 MB | 155 私有 566 MB + 130 mapped 199 MB = **765 MB** | 只到 18 s | ❌ **标题自己崩**(Breakpad 启动) |

### `203257` 的崩溃

```
12:33:18.249  placed textures ... committed private: 155 placed 566 MB; committed mapped: 130 placed 199 MB
12:33:18.187  BacktraceBreakpad: ... Added file 'crashcontext.log'
```

放置达到 **155 张 / 765 MB** 时标题崩,而且**我们的日志里没有任何崩溃记录**——是标题内部崩的。
这一趟 `counts` 全 0(没被任何门拒绝,是字节上限没到就崩了)。

### ⇒ 一条真实的边界

**255 MB 安全,765 MB 崩。** 这与历史记录里那句「96 textures / 158 MB lived 6 runs of 6」
方向一致(安全量在百 MB 级),但今天第一次是在**放置真正生效**的条件下量到的。

### 还没查清的

1. **崩在哪**:没有我们的崩溃记录,只有标题的 Breakpad dump(`t:\victory-20261130-203318-11804.crash.log`)。
   要看这个文件,或者下一次跑局前打开 `VICTORY_D3D12_DEBUG=1` + DRED。
2. **是"量"超了还是"某个格式"坏了**:`202521` 放的种类里 f28/f67/f42 都有,`203257` 放了更多。
   用 `VICTORY_TEXTURE_PLACE_FORMATS` 单格式试可以分开这两者。
3. **为什么 `placed=115` 而日志说 155**:两个计数器口径不同(`TEXTURE_COUNT` vs 那次普查),
   得查清哪个是"活着"的,免得以后又对着两个数发懵。

---

## 十二、边界定住了:511 MB / 186 张 稳,765 MB 崩(2026-11-30 20:36)

| 上限 | 实际放置(私有 + mapped) | `placed=` | 帧数 `frames_in_5s` | 结果 |
|---|---|---|---|---|
| 256 MB | 217 + 38 = **255 MB** | 154 | **149-151 全程** | ✅ 无崩溃 |
| **512 MB** | 473 + 38 = **511 MB** | **186** | **147-150 全程** | ✅ **无崩溃** |
| 1024 MB | 566 + 199 = **765 MB** | 115(日志 155) | 只到 18 s | ❌ **标题崩(Breakpad)** |

### 两条结论

1. **511 MB / 186 张 是安全的**,帧数 147-150,与基线(148-151)一致 —— **放置本身不掉帧**,
   而且这个量级已经把 `host textures` 的一部分真正省掉了。
2. **崩溃出现在 511 与 765 MB 之间**,而且那一趟 `counts` 全 0(没被任何门拒绝,是放着放着崩的)。

### 下一步(边界二分)

试 **640 MB**:
- 稳 → 边界在 640-765 之间,再往上探
- 崩 → 边界在 511-640 之间,说明安全量在 512 MB 附近,直接采用 512

### 顺带一个要对齐的口径

`placed=`(`TEXTURE_COUNT`)与「placed textures, by the memory under them」那两栏
数字不一(`512 MB` 那趟:`placed=186`,两栏 130+56=186 ✅ 这次对上了;
`1024 MB` 那趟:`placed=115` 而两栏 155+130=285 ❌ 对不上 —— 因为那一趟崩了,
计数器可能没来得及更新)。**正常情况下两者应当相等**,以后拿 `placed=` 作准。

---

## 十三、★ 边界收窄到 640-765 MB,而 640 MB 完全安全(2026-11-30 20:39)

| 上限 | 实际放置 | `placed=` | 帧数 `frames_in_5s` | 结果 |
|---|---|---|---|---|
| 256 MB | 255 MB | 154 | 149-151 | ✅ |
| 512 MB | 511 MB | 186 | 147-150 | ✅ |
| **640 MB** | **566 + 73 = 639 MB** | **255** | **147-151** | ✅ **无崩溃** |
| 1024 MB | 765 MB | 115(日志 155) | 18 s | ❌ 标题崩 |

**安全边界:640 MB / 255 张 稳,765 MB 崩。** 中间只有 125 MB 的空隙。

### 这意味着什么

- **放置本身不掉帧**,连 255 张 / 639 MB 也是 147-151,与基线一致。
- `ROADMAP-MEMORY.md` 里「placed 的可用量为 0」「32 MB 就掉帧」两条,**已被今天的实验推翻**
  (那七档实测缺四个前置开关,`placed` 恒为 0)。
- 真正的可用量是 **~640 MB**,不是 0,也不是之前引用的 158 MB。

### 下一步

1. **`host textures` 到底降了多少?** 要在同一时刻对齐比(`640 MB` 趟 vs `PLACE_MB=0` 基线)。
   这是"省下多少内存"的直接答案。
2. **640 → 700 再探一格?** 收益不大(125 MB 空隙),不如先把收益量清楚。
3. **崩溃那侧不追了**:765 MB 崩,但 640 已够用,追它要开 DRED + 复现,代价高收益低。

---

## 十四、★★ 收益量出来了:host textures 少 1,164 MB,帧数不掉(2026-11-30 20:42)

同一套配置、同样约 115 s 的时刻,唯一差别是放置:

| | host textures | host copies | staging | private | 帧数 |
|---|---|---|---|---|---|
| 基线 `182358`(`PLACE_MB` 未设) | **3,852 MB** | 178 MB | 17 MB | 13,560 MB | 148-151 |
| **放置 `203931`(640 MB 上限)** | **2,688 MB** | 186 MB | 17 MB | 12,850 MB | 147-151 |

**host textures 少了 1,164 MB(-30%),private 少了 710 MB,帧数一模一样。**

### 为什么省得比放的多

放了 **639 MB** 的纹理,`host textures` 少了 **1,164 MB** —— 因为:

- 被放置的纹理**完全不建 host copy**(它的字节就是标题自己的内存,卡直接读)
- 而 §十四 之前记过:`host textures` 会被驱动挤进 `NON_LOCAL`,挤出去的量比原尺寸大
  (WC 后备按资源取整),所以省掉一份 host copy 连带省掉了它带来的 WC 后备

**⇒ 这是今天第一笔"净收益、零代价"的改动。**

### 至此今天这条线的完整结论

| 项 | 之前 | 现在 |
|---|---|---|
| placed 可用量 | 「0,32 MB 就掉帧」 | **~640 MB / 255 张,帧数零损失** |
| 缺的前置 | 不知道 | **四个开关**(`INPLACE=2`、`INPLACE_SECTION=1`、`SECTION_CHUNK_MB=256`、`VKD3D_TEXTURE_IN_PLACE=1`) |
| host textures | 3,852 MB | **2,688 MB**(-1,164) |
| private | 13,560 MB | **12,850 MB**(-710) |

### 下一步(按收益排)

1. **把四个前置写进跑局脚本的默认配置** —— 否则下一趟又退回 `placed=0`,今天的成果白费。
2. **640 MB 是当前的实用上限**(765 崩)。想再往上要走格式分流,收益/风险比不如先固化。
3. **`host textures` 还剩 2,688 MB**,里面还有多少能放置?`counts[6]` 在 640 MB 趟是 1,107 个 ask
   被字节上限拦下 —— 说明候选还很多,只是安全量到了。

---

## 十五、固化完成并验证(2026-11-30 20:47)

### 写进了两个正式脚本

| 脚本 | 得到的开关 |
|---|---|
| `play_vkd3d.bat` | 放置六件套(`INPLACE=2`、`INPLACE_SECTION=1`、`SECTION_CHUNK_MB=256`、`VKD3D_TEXTURE_IN_PLACE=1`、`TEXTURE_PLACE=1`、`TEXTURE_PLACE_MB=640`、`DOORS=1`、`TEXTURE_IN_PLACE=1`);`GPU_UPLOAD=0` 保留但**注释已更正** |
| `run_past_burst.bat` | 同上,叠加它原有的 GPU upload 组(`GPU_UPLOAD=1`、`WINDOW_UPLOAD=1`、`MAX_KB=1024`、`CARD_BUFFERS_MIN_KB=64`) |

### 验证跑(`run-20261130-204709`,直接用固化后的 `run_past_burst.bat`)

```
counts=[0,0,0,0,0,0,2747,0,2]   placed=236   asks=3378
放置: 153 个 566 MB + 83 个 73 MB = 639 MB
```

**`placed=236`、639 MB —— 与手工实验一致,固化生效。**
`counts[8]=2`(无 heap 只有 2 次)说明诊断也在正常工作,不再是全 0 的瞎子。

### 也纠正了一句会误导后人的注释

`play_vkd3d.bat` 原来写「with them on the title died writing to address 0 … so they go first」。
今天两趟 A/B 证明**那个崩溃复现不出来**,而它真正的代价是别的(每窗口上卡时 private 高 1.5 GB、
物理底线到 3.00 GB)。注释已改成准确的理由,`GPU_UPLOAD=0` 保留(该脚本护栏 `MaxPrivateGB 15`,
本来也活不到那笔交易划算的地方)。

### 今天收尾时的状态

| 项 | 值 |
|---|---|
| placed | **640 MB 上限 / 实测 236-255 张,帧数零损失** |
| host textures | 2,688 MB(基线 3,852,-1,164) |
| private | 12,850 MB(基线 13,560,-710) |
| 边界 | 639 MB 稳,765 MB 崩 |
| 四个前置 | 已固化进两个正式脚本 |
| 新诊断 | `placed/asks/door 8` + `NON_LOCAL` 内存行 + 按键落地验证 |

---

## 十六、★ `host copies` 2,648 MB 的真因:是 `CARD_BUFFERS_MIN_KB=64`,而且它是净亏(2026-11-30 20:52)

### 曲线对比(同一天,两条完整轨迹)

```
204709(有 MIN_KB=64):  174 174 ... 174 → 178 → 2648 MB   ← 最后一步 +2,470
203931(无 MIN_KB=64):  174 174 ... 178 → 186 →  186 MB   ← 全程 174-186
```

**`host copies` 一步涨 2,470 MB,只出现在 `VICTORY_CARD_BUFFERS_MIN_KB=64` 的那一趟。**

### 机制

`cards()` 那条路的每个副本是**两份**:PC 内存里的 `staging`(CPU 写)+ 卡上的 `uav_buffer`(shader 读)。
`CARD_BUFFERS_MIN_KB=64` 把门槛从 1 MiB 降到 64 KiB,于是 3,000 多个小副本**全部变成两份**。

### ⇒ 撤回今天早些时候的一条建议

早上我量到「跨总线副本 231 MB → 8 MB(-96.5%)」,当时记为**正收益并建议默认开**。
**漏算了代价:**

| | 跨总线副本 | host copies | 净值 |
|---|---|---|---|
| `MIN_KB` 默认(1 MiB) | 231 MB | 178 MB | — |
| `MIN_KB=64` | **8 MB** | **2,648 MB** | 省 223 MB,**多 2,470 MB** |

**净亏约 2.2 GB。** 早上那趟 private 高 1.5 GB,我当时归因于"显存溢出"——真因是这个。

`host copies` 涨的比跨总线副本省的多十倍:因为省的是"跨总线流量"(那是**时间**),
而代价是"多一份 PC 内存副本"(那是**空间**),这两件事根本不是一个量纲,我混着比了。

### 处理

`VICTORY_CARD_BUFFERS_MIN_KB=64` 应当**撤掉**(保持默认 1 MiB)。
它服务的是"减少每帧 PCIe 往返",那是帧时间的事;而今天的目标是内存。
若将来要追帧时间,得单独量,且必须把 `host copies` 一起记进判据。

### 判据补充

以后评"副本上卡"这类改动,**必须同时记三样**:
1. PC 内存里的跨总线副本(省了)
2. `host copies`(可能涨了)
3. `named holdings` 合计(净效果)

---

## 十七、撤掉之后验证通过:host copies 2,648 → 182 MB(2026-11-30 20:54)

`run_past_burst.bat` 去掉 `VICTORY_CARD_BUFFERS_MIN_KB=64`,其余不动,跑一趟:

```
placed=254   counts=[0,0,0,0,0,0,9075,0,2]      <- 放置完全没受影响
host copies: 174 -> 174 -> 174 -> 182 -> 182 MB  <- 从 2,648 降回 182
host textures 峰值 2,845 MB(基线 3,852)
private 峰值 17.32 GB
frames_in_5s 到 14-17(与同阶段基线同量级)
```

**净省 2,466 MB,放置收益一分不少。** 这是今天净值最大的一次改动。

### 一天下来的净账

| 项 | 今早 | 现在 | 变化 |
|---|---|---|---|
| placed | 0(缺前置) | **640 MB / 236-254 张** | ✅ 从无到有 |
| host textures | 3,852 MB | **2,688-2,845 MB** | **-1,000 ~ -1,164 MB** |
| host copies | 178 MB | **182 MB** | 持平(撤回了 2,648 的弯路) |
| private | 13,560 MB | **12,850 MB**(同刻对比) | **-710 MB** |
| 帧数 | 148-151 | **147-151** | 零损失 |

### 今天被纠正的错误判断(七条)

1. `BAR1=8192` 判"ReBAR 没开" → 8192 恰恰是**开着**的表现(没开是 256)
2. vkd3d 的 "heap too small for effective ReBAR" 读成"ReBAR 没开" → 那句说的是显存太小
3. `private 13.41 GB / fps 28` 当大胜 → `disk 0%`+`draws 12` = 停在菜单
4. `write-combined` 6.5 GB 猜是我们开关造成 → 基线(全关)就是 7,082 MB
5. `placed=0` 以为"没候选纹理" → 实际是缺四个前置 + 一处 `?` 静默返回
6. "placed 可用量为 0"(文档旧结论)→ 实际 640 MB 可用、帧数零损失
7. "小副本上卡是正收益" → 净亏 2.2 GB,已撤回

**七条里有六条是把"假象"当成"结论"。** 共同点:没先确认实验对象真的产生了、或没把代价和收益放到同一量纲上比。

---

## 十八、★ 逐项算清楚之后:放置是净亏,不是净赚(2026-11-30 21:02)

### 同刻对比(两次都在 private 13.3-14.4 GB 的同一阶段)

| 项 | 今早 16:37(全关) | 现在 21:02(固化后) | 变化 |
|---|---|---|---|
| `host textures` | 3,689-3,786 MB | **2,362-2,388 MB** | **-1,330 MB** |
| `host copies` | 178 MB | 174 MB | -4 |
| **我们的 holdings 合计** | 3,867-3,967 MB | **2,535-2,562 MB** | **-1,330 MB** |
| **「标题自己的」** | **9,365-9,749 MB** | **11,586-11,775 MB** | **+2,100 MB** |
| `private` 合计 | 13,342-13,722 MB | 14,139-14,354 MB | **+617 MB** |

### 为什么省了 1.3 GB 反而多了 0.6 GB

`inplace.rs` 自己的注释给出了答案(`most()`,第 93-96 行):

> `VICTORY_INPLACE_MB`, 4096: **opening locks the pages into the PC's memory,
> also those the title never touched.**

`OpenExistingHeapFromFileMapping` 按**整段内存**锁页,不是按用过的那部分。
我们放了 640 MB 纹理,锁住的却是这些纹理所在的整段区间——**包括标题从没碰过的页**。

锁定的页是**驻留的**(不能换出),于是它从「我们的 `host textures`」搬到了「标题自己的份额」:
那一栏是用 `private − named` 算的,所以我们的 holdings 一降,它就等额上升,再加上多锁的页。

### ⇒ 结论:这条路的净效果是负的,应当关掉

| | 净效果 |
|---|---|
| 省 host texture | -1,330 MB |
| 多锁标题内存 | +2,100 MB |
| **合计** | **+617 MB(private 反而更高)** |

**放了 640 MB 的纹理会锁住约 2.7 GB 的标题内存。** 锁页比副本贵一倍以上。

### 处理

`VICTORY_TEXTURE_PLACE` **应当关掉**(从两个脚本里撤),理由和 `MIN_KB=64` 一样:
它服务的是"省掉一份副本",而代价(锁页驻留)比副本本身更贵。

保留的是**那份诊断**:`placed / asks / door 0-8` 现在能把"为什么没放"说清楚,
将来若锁页问题解决(`place_for_at_least` 改成只锁用到的页),这条路可以重新开。

### 今天真正立得住的结论只剩三条

1. **ReBAR 一直开着**(判据:`memoryTypes[4]` 在 `heapIndex=0` 且 `HOST_VISIBLE`)
2. **`NON_LOCAL` 首次可测**(我们 dxgi 忽略了 segment group),爆发时 +4.6 GB 来自显存不足
3. **`host copies` 2,648 MB 的弯路已撤回**(`MIN_KB=64`),回到 174-182 MB

放置与 `MIN_KB=64` 两条,**都是"省了副本、赔了锁页/多份"**,净负。

---

## 十九、最终状态:三条净负改动全部回滚,消耗回到起点(2026-11-30 21:21)

### 今天试过的三条路,全部是净负

| 改动 | 表面收益 | 实际代价 | 净值 |
|---|---|---|---|
| `TEXTURE_PLACE=1`(640 MB) | host textures -1,330 MB | 锁页使「标题自己的」+2,100 MB | **+617 MB** ❌ |
| `CARD_BUFFERS_MIN_KB=64` | 跨总线副本 231→8 MB | host copies 178→2,648 MB | **+2,470 MB** ❌ |
| `GPU_UPLOAD=1`(+WINDOW) | 副本合一份 | private 19.05→20.78,物理底线 3.00 GB | **+1.7 GB** ❌ |

三条共同的错:**省下的是副本,赔上的是锁页 / 多一份 / 显存溢出** —— 都比副本本身贵。

### 回滚后的干净基准(`run-20261130-212116`,三条全关)

| 项 | 今早 16:37 | 现在 21:21 |
|---|---|---|
| GPU upload | turned off | **turned off** |
| placed | 0 | **0** |
| host textures | 3,689-3,786 MB | **3,768 MB** |
| host copies | 178 MB | **178 MB** |
| 「标题自己的」 | 9,749 MB | **9,586 MB** |
| `private` | 13,342-13,633 MB | **13,549 MB** |

**完全对上。** 今天的净收益是 0 MB —— 这是诚实的结果。

### ★ 但今天真正留下的东西不是内存

1. **ReBAR 一直开着**(判据:`memoryTypes[4]` 在 `heapIndex=0` 且 `HOST_VISIBLE`)
2. **`NON_LOCAL` 首次可测**,爆发时 +4.6 GB 确认来自显存不足,不是我们的代码
3. **三个仪表**:`placed/asks/door 0-8`、`NON_LOCAL` 内存行、按键落地验证
4. **四个前置开关查清**(`INPLACE=2` / `INPLACE_SECTION=1` / `SECTION_CHUNK_MB=256` /
   `VKD3D_TEXTURE_IN_PLACE=1`)—— 没有它们,任何"放置"实验都测的是空气
5. **三条净负路线的确切代价**,以后再有人提,一句话就能否掉

### 一条重要的教训(写给自己)

今天七次把假象当结论,其中三次是**同一个错误**:只看了收益侧的数字,没把代价放到同一量纲上比。
`host textures` 降了 1.3 GB 是好消息,但「标题自己的」涨了 2.1 GB —— 这两栏是**同一张表上的两行**,
我第一眼只看了第一行。

⇒ **规矩:任何"省内存"的改动,必须同时读 `named holdings` 的三栏 + 「标题自己的」 + `private` 合计,
五个数一起看,缺一个都不算数。**
