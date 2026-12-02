# 2026-11-29 下午：inplace 第一组可信 A/B（以及一个一直存在的实验缺陷）

> 一句话：**之前所有"按回车推进游戏"的跑局，游戏很可能根本没收到按键** —— 已修好（按住 150 ms）。
> 修好后第一次拿到干净的 A/B：`SECTION_CHUNK_MB=256` + `INPLACE_SECTION=1` 让原地映射
> **384 MB → 908 MB（2.4 倍）**，但上限就在 1 GB 量级，而目标是砍 5 GB。

---

## 一、★ 一个悄悄污染了所有实验的工具缺陷（已修）

### 症状

跑局日志里明明写着按键发出去了：

```
# key 1 sent at 18s
# key 2 sent at 40s
```

但标题的 private 全程停在 **9.2–9.4 GB** 不动，inplace 只有 1 个窗口 4 MB。
即：**标题根本没开始加载。**

### 根因

`crates/victory-hle/src/modules/gameinput.rs`：

```rust
fn focused() -> bool {                      // 前台窗口必须属于本进程
    GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
    process == GetCurrentProcessId()
}
// 且轮询间隔 8 ms
const POLL: Duration = Duration::from_millis(8);
...
if focused() {
    let held = (0x08..=0xFE_u8)
        .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0)
        .collect();
}
```

而 `run_guarded.ps1` 原来用的是：

```powershell
[System.Windows.Forms.SendKeys]::SendWait('{ENTER}')   # 按下-释放 < 1 ms
```

**按键必须恰好跨过某一个 8 ms 采样点才会被看见。** 主线程 20 fps 时轮询被拖得更慢，漏掉是常态。

### 修复（`scripts/run_guarded.ps1`）

```powershell
[Win32.Kbd]::keybd_event(0x0D, 0, 0, [UIntPtr]::Zero)     # 按下
Start-Sleep -Milliseconds 150                            # 跨约 18 个轮询点
[Win32.Kbd]::keybd_event(0x0D, 0, 2, [UIntPtr]::Zero)     # 释放
```

并先 `AppActivate` + `SetForegroundWindow`，再把窗口句柄写进 timeline：

```
# key 1 sent at 17s held 150ms window=True handle=658176
```

### 修复的效果

| | 瞬时 SendKeys | **按住 150 ms** |
|---|---|---|
| private 峰值 | 9.44 GB（没动） | **17.36 GB @74s** |
| 工作集 | 4.34 GB | **14.89 GB** |
| 空闲物理最低 | 15.23 GB | **4.43 GB**（触发护栏） |

**世界加载开始了。** 同样的时长、同样两次按键，唯一差别是按住时长。

### 键码本身没问题

`FALLBACK_BUTTONS`（`gameinput.rs:66`）：

```rust
const FALLBACK_BUTTONS: [(u8, u32); 14] = [
    (0x1B, MENU), // Esc
    (0x09, VIEW), // Tab
    (0x0D, A),    // Enter      ← 回车 → 手柄 A 键，正确
    ...
];
```

---

## 二、★ 因此作废的结论（不要再引用）

以下全部来自"按键可能没送达"的跑局，测的是**某几次按键碰巧撞上轮询点的随机结果**，不是开关效果：

| 作废的结论 | 当时的"依据" |
|---|---|
| inplace 原地映射 852 MB / 400 MB | 153152 按 5 次存活 140 s vs 153837 按 2 次存活 54 s，两趟不可比 |
| draws 峰值 1,234 / 515 | **误读**：`grep -o "\d+ draws/frame" \| sort -n \| tail -1` 抓到孤立一次性数值；真实 draws 一直 **6–13** |
| `VICTORY_SECTION_CHUNK_MB` 让原地映射翻倍 | 未控制按键变量 |
| `VICTORY_INPLACE_COMMIT_MB=2048` 是负收益 | 同上（不过该开关在代码上确实对 placeholder 预留无效，见下） |

**教训写在最前面**：任何以"按回车推进游戏"为前提的跑局，必须先确认
(a) 按键是按住 ≥150 ms、(b) timeline 里有 `window=True`、(c) private 真的冲上去了。
三者缺一，数据不可用。

---

## 三、第一组可信 A/B（2026-11-29 16:09 / 16:14）

条件：150 秒、两次按键（≈17–18 s 与 44 s，均 held 150 ms、`window=True`）、
护栏 `4.0 / 4.5 / 13 / 20`、`VICTORY_INPLACE=1`、`VICTORY_INPLACE_WHY=1`、
`VKD3D_TEXTURE_IN_PLACE=1` 两趟都开。**唯一差别是两个 section 开关。**

| 指标 | **A：`SECTION_CHUNK_MB=256` + `INPLACE_SECTION=1`** | **B：两者都关** |
|---|---|---|
| 原地映射成功 | **183 窗口 / 908 MB** | 80 窗口 / 384 MB |
| 「section 一段被拒」 | **0 个 / 0 MB** | 51 个 / 240 MB |
| 「view 有洞」 | 337 个 / 1,356 MB | 427 个 / 1,836 MB |
| 「非整块私有」 | 117 个 / 468 MB | 123 个 / 492 MB |
| private 峰值 | 17.36 GB @74 s | 18.16 GB @73 s |
| 崩溃 | 0 | 0 |
| 结束方式 | 护栏 `available<=4.5GB` | 护栏 `available<=4.5GB` |

### 结论

1. **开关有效且方向明确**：原地映射 384 → 908 MB（2.4 倍）；
   「section 一段」拒绝 **240 MB → 0**（这个开关就是治它的，干净命中）；
   「view 有洞」也跟着降 480 MB（分块后每段更小，更容易整段落在已提交页上）。
2. **但天花板在 1 GB 量级**：最好一趟仍被拒 1,828 MB，成功只有 908 MB，而目标是 5 GB。
3. **两趟都冲到 private ≈18 GB**：inplace 省下的 908 MB 在这个体量面前不起决定作用；
   世界的账主要是标题自己的 13 GB + 纹理副本 5 GB。

---

## 四、仍然有效的结论（这些是自己控制参数的实验，不受按键影响）

### 探针实测（`crates/victory-gpu/src/vkd3d_probe.rs`、`vkd3d_cost.rs`）

跑法：
```
VKD3D_TEXTURE_IN_PLACE=1 cargo test -p victory-gpu --release --features diagnostics \
    --lib what_reading_title_memory_costs -- --ignored --nocapture
```

| 问题 | 答案 |
|---|---|
| opened heap 能放纹理吗？ | **能**：`TEXTURE_IN_PLACE=1` 时 64 KiB undefined / 64 KiB standard swizzle / unknown 三种 tiled 布局**全部 ok**；row-major 两种情况都拒 |
| 资源要带什么标志？ | 必须 `D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER`，否则连 buffer 都被拒（`0x80070057`） |
| 读导入主机内存有多快？ | 读显卡 **98.97 GB/s** vs 读主机 **89.85 GB/s** = **90.8%**（热页、乐观上限） |
| ReBAR 呢？ | vkd3d 报 `largest device local heap is too small (8278507520 bytes) for effective ReBAR` —— 但实测带宽仍有 90.8%，**推翻"必然慢一个数量级"的担心** |

### BC1 端到端（`inplace.rs`）

`a_shader_finds_and_decodes_a_bc1_texel_where_the_title_wrote_it`：
真实 4 KiB swizzle 布局 + 4 个 BC1 块写在 `Layout::offset_from_bits` 算出的偏移上，
shader 自己折叠地址、读 8 字节、解 BC1，**64 个纹素与 CPU 参考全一致**。

### builder 修复（`HANDOFF-2026-11-29-BUILDER-FIX.md`）

`BUILDER=4` 优先级让 builder 的 53 个程序抢占编译队列：
562 stage 丢弃 → 0、单帧 +5713 MB → +418 MB、`ever_ran=false` → 53/53 就绪。

---

## 五、代码层面已经查清的两个硬限制

1. **`commit_reserved` 对页池无效**（`inplace.rs:425`）：
   ```rust
   if (info.BaseAddress as usize).saturating_add(info.RegionSize) < at.saturating_add(bytes) {
       return false;   // 带 placeholder 的预留直接拒，页池正是这种
   }
   ```
   所以 `VICTORY_INPLACE_COMMIT_MB` 填不了「view 有洞」那个坑 —— 与实测一致（开了反而更差）。

2. **`section_run` 逐页走查，一页不合就整段放弃**：
   ```rust
   if n == 0 || info.State == mem::MEM_COMMIT {
       ... return None;      // 有一页没提交 → 整段作废
   }
   ```
   这是「view 有洞」1,356 MB 的来源。

---

## 六、下一步

**inplace 这条路上限约 1 GB，而 5 GB 全在 `host textures` 里。** 所以重心得转到
**让纹理以 tiled 布局直接 placed 进 opened heap**：

- 能力已由探针验证（三种 tiled 布局都能放）
- 差的只是**我们的代码从来没把纹理往这种 heap 里放**：
  `shadow.rs` 只给 buffer 用 inplace，`resource.rs` 的 `host_texture` 根本不知道 inplace 存在
- 动的地方：`resource.rs` / `hosted()` / `host_texture()`，加一条「能 inplace 就不建 host texture」的分支，
  默认关，A/B 验证后再定

### 跑局之前必须确认的三件事（写进纪律）

1. 按键按住 ≥150 ms（现在是默认行为）
2. timeline 里有 `# key N sent ... window=True`
3. private 峰值确实冲上 15 GB 以上 —— 否则没进加载，数据不可用