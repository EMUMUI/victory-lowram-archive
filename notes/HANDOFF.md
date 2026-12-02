# 交接文档（2026-11-26 凌晨，收工）

> 给下一次开工的自己和协作者。**先看这一页，再看 `baseline-8gb.md`。**

---

## 一、现在能跑到什么程度（可复现，三次验证）

| 项 | 状态 |
|---|---|
| 菜单 / 过场 / 存档 | 正常，30 fps |
| 世界画面 | **正确**（人物脸部/皮肤/发色/金属/霓虹/光照都对） |
| 世界帧率 | **2.9 fps ≈ 345 ms @ 约 3000 draws**（三趟独立跑局，3000 draws 那两趟差 1.1%） |
| 稳定性 | 260–280 秒后**被内存判据主动收掉**；不掉设备、不冻机 |
| 着色器 / 管线 | **已全暖**：`misses=0`，管线库命中 2561 条 |

**真相**：不是不能跑，是**跑不到 10 fps**。

---

## 二、一键怎么跑

```
E:\victory-fork\play_correct.bat        ← 双击，正确画面版（六项开关已写好）
```

真机稳妥跑法（**推荐**，机器以前冻过三次）：

```powershell
pwsh -NoProfile -File E:\victory-fork\scripts\run_guarded.ps1 `
  -Seconds 330 -Keys -KeyCount 3 `
  -GraceSeconds 280 -GraceFloorGB 0.6 -MinFreePhysGB 1.0 `
  -Exe E:\victory-fork\target\release\victory.exe
```

**铁律（血泪换来的）**
1. 跑前跑后都要 `Get-Process victory* | Stop-Process -Force`——**残留进程吃 8–16 GB**，会造成假的内存墙。
2. `MinFreeVramMB` 用 **128**，不要 1536（会在世界加载点误杀）。
3. 世界入场有一次性 **+9.5 GB** 尖峰（private 9.29 → 18.76），所以要用 `-GraceSeconds`。
4. 二进制必须是最新的（今天两次栽在旧二进制上）。

---

## 三、这 24 轮做到的事

### ✅ 修好了（硬成果）

**「人物脸部/皮肤/建模黑色纹理」**。根因两处互证：

1. `draw.rs:1871-1883` 作者自己的注释：
   *"a texture the title filled after its first upload kept its empty host copy from the moment **the card reached the line** … **the main character's face had its colour only in the launches that entered the world under the line**"*
2. `resource.rs:1444` `room()`：`used + card_room_kept() + targets_room_kept() < budget/100 × room_percent()`
   —— `targets_room_kept` 默认预留 **3072 MB**，8 GB 卡上永远超线，纹理永远拿不到 host copy。

**修法（六项开关，已固化进 `play_correct.bat`）**：

```
VICTORY_TEXTURE_NO_WAIT=1             纹理等锁 848 ms → 3–17 ms
VICTORY_LEVELS_ON_DEMAND=1            省 2.2 GB 显存
VICTORY_CARD_ROOM_FOR_TARGETS_MB=512  3072 → 512，腾出显存
VICTORY_TEXTURE_ROOM_PERCENT=95       90 → 95（97 更慢，95 是找到的甜点）
VICTORY_INDIRECT_WINDOW=1             GPU −28%（每 draw 一次 compute clamp → 64 条一次）
VICTORY_WIDE_MERGE=1                  copy-back 合并摊到 8 线程
```

验证：**同镜头对照**（两人举手、背后路灯耀斑），默认配置几乎纯黑，修复后肤色/发色/耳环/胡须全正常。

### ✅ 代码改动（两处，都可 `git checkout` 回滚）

| 文件 | 改动 | 效果 |
|---|---|---|
| `pipeline/make.rs` | worker 6→12、优先级 BELOW_NORMAL→NORMAL | 管线新建 133→633/3min，`being made`→0 |
| `xmem.rs` | 新开关 `VICTORY_SECTION_COMMIT`（默认关） | 无效，留作记录 |

---

## 四、明天要做的（用户定的方向）

> **不执着帧率。降占用率、减重复计算、治内存膨胀才是主任务。**
> 核心假设：**Xbox 转译 Windows 导致双倍资源占用**。这部分解决了，帧率自然上来。

### 第一件：查上游最新提交
`https://github.com/fxceless/victory-fork` —— 注意本机 `git fetch` 会被**连接重置**，要试多次或换代理。

### 第二件：给游戏内置「开发者 DEBUG 模式」
要实时看到：
- **GPU 利用率**（不是"GPU 时间"，是真利用率）
- **运存利用率 / 显存利用率**
- **重复计算**（同一帧同一份工作做了几次）

现有可用的诊断开关（都在 `victory-gpu` 里）：
`VICTORY_MEMSTAT` / `VICTORY_CARD_ACCOUNTING` / `VICTORY_GPU_TIMING` + `VICTORY_D3D12_DRED` /
`VICTORY_CAPS` / `VICTORY_MEMORY_MAP` / `VICTORY_SHADER_CENSUS` / `VICTORY_WALLS_TRACE` / `VICTORY_STACKS`

**缺口**：没有一个是「开机就在屏幕上滚动的实时 HUD」。要做的是一个 **overlay**：把上面这些计数器汇成一屏，
每帧更新，按 F 键开关。

---

## 五、一条重要的新线索（用户观察）

> **GPU 占用率上去了，但显卡风扇甚至都没转。**

这条很值得追。帧行里的 "on the GPU 151.9 ms" 可能是**等待**而不是**执行**——
风扇不转说明卡长期处在低功耗态。**如果属实，我们一直盯的「GPU 时间」是个错的靶子。**

验证方法：跑局时同步采 `nvidia-smi --query-gpu=utilization.gpu,power.draw,clocks.sm`，
和帧行的 "on the GPU" 对比。**如果 `utilization.gpu` 只有个位数百分比而帧行说 150 ms，就证死了。**

---

## 六、已经证否的路（别重走）

| 方向 | 结论 | 出处 |
|---|---|---|
| `CARD_BUFFERS=0` / `=512` | 更慢（CPU 比较那条路更贵） | §13.7 / §22.2 |
| `INPLACE=2`（小 buffer） | 只覆盖 29 MB，且必须关 relay → GPU 5 倍恶化 | §13.2 |
| 大 buffer 走 in-place | **在页池里，`place_for` 硬拒** | §25 |
| 页池改 `SEC_COMMIT` | 代码硬策略拒绝 | §10 |
| 只读 buffer 特判 | 创建时没有写信号 | §22 |
| `CARD_FETCH_INFLIGHT` | 三次实测：时间搬到 GPU，净零/更差 | §23 |
| `CARD_REHASH_RUNS` | piece 不相邻，合不起来 | §13.5 |
| `PIECE` 放大 | 比较少但取回字节翻 4 倍，更糟 | §24.1 |
| `DISPLAY_MODE` | 只改报给标题的模式，不改内部分辨率 | §14 |
| 看门狗 standby 误杀 | `phys` 与 `avail` 实测几乎一致，不是误杀 | §9.2 |

---

## 七、方法与坑（这 24 轮栽过的）

1. **跨跑局不能用帧号对齐场景**（踩了三次）。帧率不同 ⇒ 同一帧号落在不同剧情点。
   唯一可靠的是**找到同一个镜头**（例如「两人举手」那一帧）做定性比较。
2. **PowerShell / sed 会吃转义字符**，改脚本一律用 `edit` 工具。
3. **`ops_bash` 里的 heredoc、反引号**别用；长脚本写文件再执行。
4. 缓存目录曾经因为 `Start-Process` 没设 `-WorkingDirectory` 落到 C 盘——
   现在脚本里显式设了 `VICTORY_CACHE_DIR`。
5. 世界段 draw 数和帧时间近似线性：2130 draws→313 ms，3140 draws→349 ms。

---

## 八、文件清单

| 路径 | 内容 |
|---|---|
| `E:\victory-fork\` | 唯一工作树（fxceless/victory-fork @ `9376fd6` + 本地改动） |
| `play_correct.bat` | **正确画面版启动器**（推荐日常用） |
| `play_fork.bat` / `play_fork_safe.bat` | 早期启动器（开关较旧） |
| `scripts/run_guarded.ps1` | 看门狗（含 `-GraceSeconds` 保护期） |
| `notes/baseline-8gb.md` | **二十七节实测记录**，每个数字都可复查 |
| `notes/design-lazy-inplace.md` | 延迟迁移 in-place 设计稿（未实现，留给以后） |
| `E:\victory-archive\` | 删掉的三棵树的归档 + 还原说明 |
| `E:\victory-caps*` | 各轮截图证据 |