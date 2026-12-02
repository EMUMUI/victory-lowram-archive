# 2026-11-30：方案三条的可行性验证（反汇编级证据）

> 命题：内存能不能压到"近乎原生 Xbox"。
> 本轮只做**验证**，不改行为、不跑游戏。结论先说：
>
> | 方案 | 可行性 | 依据 |
> |---|---|---|
> | ① 修 `XMemGetWorkingSetStatistics` 的 `title_used` 口径 | **成立，但要修正我原来的说法** | 反汇编证实标题确实用它判"内存不足"，但**只用在 OOM 处置路径**，不是流式预算 |
> | ② shader 直读标题内存（含 BC7 解码） | **成立**，卡点已解 | BC7 分区表可以**自动反推**，不需要外部权威来源 |
> | ③ 页池窗口归拢 | **成立，但要改分配模型** | 页号→物理位置必须线性绑定，靠"事后找窗口"永远只有 1 GB |

---

## 一、① 标题的预算反馈：反汇编证据

### 1.1 标题确实导入并调用了它

`game_scarlett_master.exe` 的导入表（`scripts/pe_imports.py`）：

```
=== xmem.dll  (12 imports)
    XMemAlloc / XMemAllocDefault / XMemAllocatePhysicalPages / XMemFree / XMemFreeDefault
    XMemFreePhysicalPages / XMemGetWorkingSetStatistics / XMemIsToolsMemAvailable
    XMemMapPhysicalPages / XMemMapPhysicalPagesScatter / XMemTransferMemory / XMemVirtualAlloc
```

它走的是增量链接 thunk（`jmp [rip+d]`，`scripts/pe_iat_calls.py`）：

```
XMemGetWorkingSetStatistics   IAT slot rva 0x6793a30 → thunk rva 0x5f3fcf0
```

thunk 的调用点只有 **3 处**（`scripts/pe_callers.py`）：

```
0x02216008   out1 在 rsp+0xa0, which = 0x2000000a
0x02216042   out2 在 rsp+0x20, which = 0x2000000a
0x0247454e   out  在 rsp+0x20, which = 0x20000001
```

### 1.2 调用点二（0x02216042）：tools 内存归还，零售机上无意义

```asm
0x02216008  call XMemGetWorkingSetStatistics        ; out1
0x02216042  call XMemGetWorkingSetStatistics        ; out2
0x0221604c  mov  eax, [rsp+0x6c]        ; out2 + 0x4c = kernel_pool_limit
0x02216050  cmp  [rsp+0xec], eax        ; out1 的同一个字段
0x02216057  je   0x2216064              ; 内核池额度没变 → 走下面
0x02216059  sub  eax, [rsp+0x68]        ; out2 + 0x48 = kernel_pool_used
0x0221605d  cmp  eax, 0xffffff          ; 内核池空闲 > 16 MiB → 跳过
0x02216062  ja   0x2216098
0x02216064  mov  rax, [rsp+0x30]        ; out2 + 0x10 = tools_limit
0x02216069  sub  rax, [rsp+0x38]        ; out2 + 0x18 = tools_used
0x02216078  add  rax, 0x1fffff
0x0221607e  and  rax, ~0x1fffff         ; 按 2 MiB 对齐
0x02216084  cmp  rax, 0x1000000
0x0221608a  cmovb rdx, rax              ; min(对齐量, 16 MiB)
0x0221608e  call XMemTransferMemory(1, rdx)   ; kind = 1
```

字段偏移对得上 `victory-hle/src/modules/xmem.rs` 的 `WorkingSet`：
`tools_limit` 在 0x10、`tools_used` 在 0x18、`kernel_pool_used` 0x48、`kernel_pool_limit` 0x4c。

**这条管的是把 tools 内存还给系统**（kind=1，不是 `TITLE_TO_SYSTEM=0`）。零售主机
tools 内存为 0，而我们的实现 `WorkingSet` 其余字段全是 `Default::default()` 的 0 ⇒
`tools_limit - tools_used = 0` ⇒ `size = 0` ⇒ `XMemTransferMemory` 立刻返回。
**这条在零售配置下是空转，不用管。**

### 1.3 ★ 调用点三（0x0247454e）：真的在拿 `limit − used` 判"内存不足"

```asm
0x02474546  mov  ecx, 0x20000001        ; which = standard
0x0247454e  call XMemGetWorkingSetStatistics
0x02474553  mov  rax, [rdi]             ; +0x00 = title_limit
0x02474556  sub  rax, [rdi+8]           ; +0x08 = title_used
0x0247455a  cmp  rax, 0x6400001         ; 与 100 MiB + 1 比
0x02474560  jb   0x24745fd              ; 够用 → 直接返回
0x02474566  mov  rdx, [rip+…]           ; 不够用 →
0x0247456d  mov  ecx, 0x80
0x02474572  call 0x5f3fd90              ;   分配/取一个 0x80 字节结构
0x0247457f  mov  [rip+…], rax
0x024745c2  mov  rcx, [rip+…]
0x024745cf  call [rax+0x190]            ;   虚调用一
0x024745d5  mov  rcx, [rip+…]
0x024745dc  mov  edx, 3
0x024745e4  call [rax+0x420]            ;   虚调用二，参数 3
```

函数体开头（`0x02474500`）还有一句无条件的 `mov byte ptr [0x75e7620], 1`
——一个"内存告急已发生"的全局标志。

**调用者是谁**（`scripts/pe_calls_into.py` → `0x04e9b660`）：

```asm
0x04e9b667  test ecx, ecx
0x04e9b669  js   0x4e9b673             ; 只看负的错误码
0x04e9b673  lea  eax, [rsi+0x7785fffb]
0x04e9b679  cmp  eax, 0x1b
0x04e9b67c  ja   0x4e9b66b
0x04e9b67e  mov  ecx, 0x8000007
0x04e9b683  bt   ecx, eax
0x04e9b686  jae  0x4e9b66b
0x04e9b688  call 0x2474500            ; ← 只有落在这组错误码里才进来
```

`0x7785fffb + rsi` 落在 0..0x1b 再用位图筛，这是一张**错误码表**。
所以整条链的语义是：

> **分配失败（OOM 类错误码）→ 先问"还剩多少额度"→ 若 `limit − used < 100 MiB`
> 才认定是内存压力，走全量告警 + 两个虚调用；否则认为是别的原因（碎片、大块不可用），轻放。**

### 1.4 所以我们的现状是：无符号回绕，永远判"内存不足"

```rust
// victory-hle/src/modules/xmem.rs:1196
title_limit: gpu_optimal + standard - TRANSFERRED,   // 10 GiB + 3.5 GiB = 13.5 GiB
title_used:  counters.PagefileUsage,                 // 整个进程的提交，实测 17.11 GB
```

`sub rax, [rdi+8]` 是无符号减法：13.5 GiB − 17.11 GB **回绕成 1.8×10¹⁹**，
`cmp 0x6400001 / jb` 永不成立 ⇒ **每一次走到这里的分配失败，都被判成"内存真的没了"**。

### 1.5 ★ 对我上一条判断的修正（重要，别按错的做）

| 我上一条说的 | 实际 |
|---|---|
| "标题按错误预算自我裁剪，流式淘汰从第一帧就没在正确数值下跑过" | **不成立**。3 个调用点全在 OOM 处置与 tools 归还里，**没有任何一处拿 used 做流式预算/mip 选择** |
| "这既是最大的一块，也是最便宜的一块" | 价值仍在（每次分配失败都被误判成内存耗尽 → 全量告警 + 两次虚调用），但**它不是 13 GB 的来源，改它不会让标题少分配内存** |

**这条改动的正确预期**：让标题在"分配失败但仍有额度"时走轻量分支，
不再每次失败都触发全量内存告急处理。**收益是行为正确性，不是省 4 GB。**

### 1.6 改动可行性

`title_used` 要改成"标题自己的内存"。需要的口径我们**已经有**：
`VICTORY_MEMSTAT=1` 的 166,885 个 region 分类（`notes/baseline-8gb.md` §二）：

```
标题的堆 private 4664 MB + 页视图 mapped 7294 MB + 页池 6236 MB + 窗口 1805 MB + 写合并 7038 MB
```

取"标题的堆 + 页视图 + 页池 + 窗口"即可（写合并是与卡共享的缓冲，属于标题）。
实现点：`XMemGetWorkingSetStatistics` 里换成我们自己记的账，不再读 `PagefileUsage`。

**风险（必须说清）**：口径改对之后，`limit − used` 变成真的约 3 GB 余量，
标题会认为"还有很多钱"，可能**更加放手分配**。所以这条必须与"降本层的份数"同时做，
不能单独上线。

---

## 二、② shader 直读标题内存：BC7 表的卡点已解

原判断「BC7 的 1,024 项分区表没有权威来源，不能凭记忆写」——**这个判断可以撤销**。
不需要外部表，也不需要凭记忆：

**用 Windows 自带的 BC7 解码器当 oracle，把表反推出来。**

原理：BC7 的每个 mode 都声明了"哪个分区号 → 16 个 texel 分属哪几个子集"。
构造一个块，把子集 0 的端点设成黑、子集 1 设成白、索引全 0，**解码后每个 texel 的
亮度就直接读出了它属于哪个子集**。mode 0–3 需要 3 个子集（用三档亮度分配），
mode 4–5 两个子集，mode 6 单一分区。

- oracle 在哪：D3D11 FL11_0 支持 BC7 的 SRV + compute 采样（BC7 不能直接读回，
  但可以绑成 SRV 让 compute 采样）。项目里 `inplace.rs` 已经有 WARP 上的 compute rig
  （`Rig::shade`、`a_shader_folds_the_same_addresses_as_the_reference`），
  加一个"采样 BC7 纹理"的探针是同一套基础设施。
- 反推结果如何自证：拿真纹理（标题的 BC7 数据）解码，与 CPU 侧逐 texel 比；
  再与已实现的 `bc::bc7_mode6` 交叉验证同一个 mode。
- 表生成一次，固化进代码（64×16 字节 ≈ 1 KB，或三张表）。

⇒ **第 ② 条从"以周计且可能卡死"降为"有确定路径的工程量"**。
收益仍是 2.7–4.4 GB（纹理副本那一层），性能上不是问题：实测 GPU 读主机内存
**89–99 GB/s，是读显存的 90.8%**（`notes/HANDOFF-2026-11-29-INPLACE-AB.md` §四）。

---

## 三、③ 页池窗口归拢：为什么现在只能到 1 GB

### 3.1 现在的分配模型

`victory-hle/src/modules/xmem.rs`：

```rust
fn take_page() -> Option<(Arc<Section>, usize)> {
    let mut guard = POOL.lock()…;
    pool.take(make_section)      // 从 current 这个 section 顺序 bump
}
```

页是从当前 section **顺序**发出去的。所以「同一批申请」的页天然连续。

### 3.2 散的真正原因

标题要的不是"一批"，而是**任意一组页号组成一个 4 MiB 视图**
（`XMemMapPhysicalPages` / `…Scatter` 收的是页号数组）。一个窗口底下的 64 页
往往来自**不同时间**的申请 ⇒ 落在不同 section ⇒ placed buffer 要"同一 section 连续一段"
⇒ `section_run` 逐页走查、**一页不合就整段作废**（`inplace.rs:425` 附近）。

这就是"view 有洞 1,356 MB"的来源，也是天花板只有 908 MB / 1 GB 的原因。

### 3.3 可行的改法（不是"优化"，是改模型）

**让页号与物理位置线性绑定**：

```
页号 n  →  虚拟地址 = BASE + n × 64 KiB  →  落在第 n / (块大小/64KiB) 块的第 k 页
```

- 预留 128 GiB 地址空间（页号是 21 位 `number>>4`），**按 256 MiB 块懒提交**；
- 页号连续 ⇒ 地址连续 ⇒ **必然同一块 ⇒ 必然可整段 open**；
- 与现状的差别：现在是"分配时随机落，事后找窗口"，改后是"落位由页号决定，窗口天然成立"。

这就是 Xenia 用"一整块 tiled buffer 覆盖全部客户机内存"的同一思路
（`notes/memory-plan.md` §一 已记过）。

**代价与风险**：动的是页池核心（`Physical`/`Pool`/`take_page`/视图映射全部要改），
一次性提交的块数决定 pagefile 压力（256 MiB 一块，6.2 GB 需要 25 块）。
必须保留 `SEC_RESERVE` 的懒提交性质，否则 `baseline-8gb.md` 里
"页池 6,236 MB 只占 0 MB 物理"这条优势就没了。

⇒ **第 ③ 条可行，但它不是"调参数"，是一次分配器重写，得单独排一轮。**

---

## 四、本轮结论

1. **① 的因果链被我上一轮说过头了**：标题不用工作集统计做流式预算。
   要修的是"每次 OOM 都被误判成内存耗尽"这条，收益是行为正确性。改动本身可行，
   但必须和降本层份数一起上，不能单独上线。
2. **② 的卡点（BC7 分区表）有确定解法**：用 D3D11 的 BC7 采样当 oracle 自动反推，
   与已有 WARP rig 同一套基础设施。这条从"可能卡死"变成"工程量"。
3. **③ 可行，但要重写页池分配模型**（页号→物理线性绑定 + 分块懒提交），
   不是调参。这是把 inplace 从 1 GB 抬上去的唯一路。
4. **不变的事实**：标题自己按 13.5 GiB 预算分配，这部分要靠 ③ 的池语义 +
   ② 的零副本才动得了；本层多出来的份数（纹理 4.4 GB + 部分 buffer 副本）才是我们能砍的。

## 五、下一步（按风险从低到高）

1. **低风险**：`XMemGetWorkingSetStatistics` 改成记自己的账 + 每次询问都打日志
   （现在每 1,024 次一条，两次跑局里 0 命中，等于没观测）。一次跑局就能看出
   标题在什么阶段问、问几次。
2. **中风险**：写 BC7 oracle 探针（`--features diagnostics` + `#[ignore]`，离线），
   产出三张分区表并与 `bc::bc7_mode6` 交叉验证。
3. **高风险**：页池线性映射重写，需要单独的 A/B 与护栏。

## 六、工具（本轮新增，都在 `scripts/`，只读）

| 脚本 | 用途 |
|---|---|
| `pe_imports.py` | 打印 PE 导入表，可按名字筛 |
| `pe_iat_calls.py` | 给出导入符号的 IAT 槽 RVA 与所有 `call/jmp/mov [rip+d]` 到达点 |
| `pe_callers.py` | 找所有 `call rel32` 到指定 RVA 的位置 |
| `pe_calls_into.py` | 找所有调用目标落在某区间内的位置（定位函数入口） |
| `pe_range.py` | 反汇编任意 RVA 区间，`--str` 解析 RIP 相对目标处的字符串 |

**踩坑**：`lea rcx, [rip + 0x…]` 的 op_str 在 capstone 里是 `[rip + 0x…]`，
按空格切分会把 `[rip` 和 offset 拆开，直接判断 `tok.startswith("[rip")` 匹配不到偏移，
要用正则 `\[rip\s*([+-])\s*(0x[0-9a-f]+)\]`。
