# 2026-11-30:两次把机器打挂的真因 —— 不是内存爆,是 GPU 被 TDR 挂起

> 本轮为了重测「GPU 读主机内存有多快」写了新探针,连续两次让整台机器黑屏、必须硬重启。
> 查清之后,**这是本项目到目前为止最有价值的一次否定**:它否掉的不是某个参数,而是
> 「shader 直读标题内存」作为生产路径的可行性 —— 在 ReBAR 没开的这张卡上,它不只是慢,是**会把设备打挂**。

---

## 一、证据链(系统日志 + 探针日志,两边对得上)

系统日志:

```
nvlddmkm  Id 13  x6   @ 17:04:12     ← NVIDIA 驱动报错
nvlddmkm  Id 153 x6   @ 17:05:34     ← 驱动判定 GPU 超时(TDR),重置
Kernel-Power Id 41    @ 17:06:52     ← 系统在未正常关机的情况下重启
```

探针日志(`/tmp/bw2.log` 尾部):

```
err:vkd3d_wait_for_gpu_timeline_semaphore: Failed to wait for Vulkan timeline semaphore, vr -4
err:d3d12_command_queue_execute: Failed to submit queue(s), vr -4
err:d3d12_command_allocator_Release: ... still 35 pending command lists awaiting execution
test vkd3d_cost::what_streaming_bandwidth_the_card_has has been running for over 60 seconds
```

`vr -4` 是 `VK_ERROR_DEVICE_LOST`。**设备已经被丢掉了**,此后所有 semaphore 等待必然失败。

## 二、链条(五步,每一步都有日志)

1. 探针用 `OpenExistingHeapFromAddress1` 打开一块 cross-adapter heap(即 `inplace` 那条路),
   在 **ReBAR 未启用**的 RTX 5060 上(vkd3d 启动日志已经说了:
   `largest device local heap is too small (8278507520 bytes) for effective ReBAR`)。
2. 让 256 个 group × 256 个线程 × 256 步,每个元素读一次,一次性批量提交 4 遍 —— 密集、
   连续的跨 PCIe 读同一块 CPU 内存。
3. NVIDIA 驱动判定 GPU 卡住 → **TDR**,挂起设备 → 显示输出中断 → **黑屏**。
4. vkd3d 所有 timeline semaphore 返回 `-4`,命令队列提交全部失败。
5. 我的 `WaitForSingleObject(event, INFINITE)` **永远不会被 signal** → 进程挂在里面 →
   机器只能硬重启。

## 三、两个必须记住的教训

### 1 `INFINITE` 是这台机器上的自杀开关

`Rig::run` 原来写的是 `WaitForSingleObject(self.event, INFINITE)`。设备一旦丢失,这个等待
**没有出口**。已改成 5 秒超时 + 失败时读 `GetDeviceRemovedReason()`,把原因交回调用者。

> **规矩:任何等 GPU 的地方都不许 `INFINITE`。** 一次超时最多损失一趟跑局,一次挂死要重启机器。

### 2 cross-adapter heap 的密集读 = 打挂驱动,不只是慢

之前七档实测(32/64/128/158/192/256/512 MB)看到的是「放得越多越快停滞、`frames_in_5s` 掉到 2」。
当时归因为「上传路径时序被打乱」。**现在有了更硬的解释:GPU 通过 PCIe 密集读主机内存会把
驱动推到 TDR 边缘**,那 60 秒里驱动正在打嗝。

两种解释不冲突,但后者更致命:**它不是行为问题,是稳定性问题。**

## 四、顺带纠正:那个「90.8% 带宽」从来不是带宽

`vkd3d_cost.rs` 原来的 `SUM` 探针报「读主机内存 = 读显存的 90.8%」。两处让它不成立:

```hlsl
for (uint at = i; at < n; at += stride)
    acc ^= src.Load(at * 4u);   // HLSL 的 Load 收元素索引,乘 4 = 读量 ×4 且一半越界
```

- `Dispatch(1024,1,1)` = 262,144 个线程、`stride = 1024` ⇒ **每个地址被读 256 次**;
- 结算却写 `gbs = BYTES / 一次 dispatch 的墙钟`,读量被低估三个数量级。

修正版(`what_streaming_bandwidth_the_card_has`)按 `SV_GroupID` 切块、每元素读一次、
并自带一道自检(一遍 vs 四遍,等待有效才成正比)。**但它在跑出可信数字之前先把设备打挂了**,
所以「PCIe 到底多少 GB/s」至今仍然是**没有可信测量**的状态。

物理上的天花板先记在这里,免得再被荒唐数字骗:

```
RTX 5060          显存 448 GB/s(GDDR7 28 Gbps × 128-bit)
PCIe 4.0 x8       理论 15.75 GB/s,实测通常 12-13 GB/s
                  (5060 本身只有 x8 通道,主板 B650M-H 是 4.0 插槽)
⇒ 跨 PCIe 读 ≈ 显存的 2.8%,不是 90.8%
```

## 五、★★ 更正(同日 17:2x):ReBAR **本来就是开着的**,我读反了那句日志

我一开始拿两件事判定「ReBAR 未开」,两件都判错了:

| 我的判据 | 我的读法 | 实际含义 |
|---|---|---|
| `BAR1 Total = 8192 MiB` | 「与显存等大 ⇒ 没开」 | **反了**。8 GB 卡没开 ReBAR 时 BAR1 只有 **256 MiB**;8192 恰是开着的表现 |
| vkd3d 的 `largest device local heap is too small (8278507520 bytes) for effective ReBAR` | 「ReBAR 没开」 | 这句是「**显存只有 7.71 GiB,太小,撑不起 vkd3d 自己的 HVV 上传优化**」。那个数**是显存物理大小**,ReBAR 开不开都不会变 |

**真正的判据是 Vulkan 的内存类型**(`vulkaninfo` 的 `VkPhysicalDeviceMemoryProperties`,
完全只读、毫秒级、不碰 GPU 计算):

```
memoryHeaps[0]: size = 8278507520 (7.71 GiB)  flags = DEVICE_LOCAL     ← 显存
memoryHeaps[1]: size = 16957526016 (15.79 GiB)                        ← 系统内存

memoryTypes[1]: heapIndex = 0   DEVICE_LOCAL
memoryTypes[4]: heapIndex = 0   DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT   ← ★
```

`memoryTypes[4]` 落在 `heapIndex = 0`(显存堆)上并且带 `HOST_VISIBLE` ——
**这 7.71 GiB 显存对 CPU 可见可写,就是 ReBAR 生效的定义。** 没开 ReBAR 的卡上,
`heapIndex = 0` 的类型只会是纯 `DEVICE_LOCAL`,永远出不来 `HOST_VISIBLE`。

用户 BIOS 实拍确认(`Advanced → PCI 配置`):

```
Above 4G Decoding      : Enabled
Re-Size BAR Support    : Enabled        ← 就是 C.A.M
Above 4GB MMIO Limit   : 40bit (1TB)
SR-IOV Support         : Disabled       (无关,不用动)
```

**三项都对,一个字都不用改。**

> 教训:**别拿「某个数字看着不对」当判据去猜硬件状态。** ReBAR 有唯一的定义式判据
> (`heapIndex = 0` 且 `HOST_VISIBLE`),先查它,再谈别的。

## 五·二、⇒ 结论(更正后)

- **ReBAR 已开**:CPU 能直接写全部 7.71 GiB 显存。那么 `shadow.rs` 那套
  「标题内存 ↔ 卡上副本」的**存在理由就消失了** —— 它当初存在,只因为 PC 上 CPU 摸不到显存。
- 这条路 **不经过 PCIe 读主机内存**(所以今天那种 TDR 黑屏不会发生)、
  **不需要手写 BC 解码**、**不牺牲硬件过滤**。
- 仍然成立的部分:上面一到四节的 TDR 事故与 `INFINITE` 教训 —— 那是
  **cross-adapter heap 让 GPU 跨 PCIe 读主机内存**造成的,和 ReBAR 开关无关。

**所以在跑任何新的 GPU 探针之前,先做这一件事:**

```
BIOS(ASRock B650M-H/M.2+,BIOS 3.06)
  Advanced → PCIe/PCI Subsystem Settings → Above 4G Decoding = Enabled
  Advanced → 同上 → Re-Size BAR Support = Enabled
保存重启,然后确认:
  nvidia-smi -q | grep -A2 "BAR1"
  看到 16384 / 32768 MiB = 成了;仍是 8192 MiB = 没生效
```

## 六、下次动 GPU 之前的硬规矩

1. 跑探针前先看 `nvidia-smi` 和可用物理内存;**可用物理 < 15 GB 不跑**。
2. 任何 GPU 等待都有超时(现有 5 s),超时就报 `GetDeviceRemovedReason()` 而不是继续。
3. cross-adapter heap 的探针一次只做**一件事**,规模 ≤ 64 MiB,不批量提交。
4. 一旦看到 `nvlddmkm` 13/153 或 `vr -4`,**立刻停**,别再试第二次。
---

## 七、★ ReBAR 通道从来是通的,是跑局脚本把它关掉的(2026-11-30 17:3x 实测)

三件事各自独立、互相印证:

| 检查 | 结果 | 怎么查的 |
|---|---|---|
| 显存能否被 CPU 映射 | **能**:`memoryTypes[4]` 在 `heapIndex = 0` 且带 `HOST_VISIBLE` | `vulkaninfo`(只读) |
| 设备是否报 GPU upload heap | **`GPUUploadHeapSupported = true`** | 新写的能力查询,只 `CheckFeatureSupport`,零分配 |
| 跑局有没有用它 | **没有**:`VICTORY_GPU_UPLOAD=0` | `run_once.bat:138`、`play_vkd3d.bat:114`、`launch.bat:93` |

第三个才是关键。三个脚本都把这条通道写死关掉了,而 `VICTORY_WINDOW_UPLOAD`
从来没设过(默认关)。也就是说 **2026-11-27 之后每一趟跑局,`host copies` 都是
手工走「PC 内存 ↔ 卡」两面的路**,包括今天所有七档 placed 实测和两次 TDR。

### 关它的理由,只有一个样本

`play_vkd3d.bat` 原文:

> GPU upload heaps: vkd3d reports support, and with them on the title died writing to
> address 0 (`victory-image+0x23cf683`, the 4 MiB window hash) — a crash the same build
> does not have under Microsoft's D3D12. With them off the crash is gone (0 in the run
> after, 1 before). They are the one place here that takes a device capability at its
> word, so they go first.

「1 before, 0 after」—— 一次对照就定了罪。而那个崩溃点 `+0x23cf683`(4 MiB 窗口哈希、
地址 0)所属的那一类,在 11-29 已经查明真凶是 **`UpdateTileMappings` 在 inplace 打开的
heap 上移除设备**(见 `notes/HANDOFF-2026-11-29-PLACED-CLOSED.md`)。

⇒ **它当初的定罪理由已经不成立了,但开关没被重新打开过。**

### 代码这边早就写好了,只等开关

| 位置 | 内容 |
|---|---|
| `host.rs:9396` `gpu_upload_buffer` | 建 `D3D12_HEAP_TYPE_GPU_UPLOAD` 的 buffer,`Map` 出 CPU 指针 |
| `host.rs:9436` `WORKS` 自检 | **第一次用之前先写再读回**,不一致就整趟不用这条堆(liveness 保证已在代码里) |
| `shadow.rs:477` `window_upload_for` | 窗口副本**一份**就住显存,CPU 填、shader 读,不再有第二面 |
| `shadow.rs:469` `window_upload()` | `VICTORY_WINDOW_UPLOAD=1` 才开,**从未开过** |

### 与今天 TDR 的关系(必须分清,别混)

- 今天打挂设备的是 **`OpenExistingHeapFromAddress1` 的 cross-adapter heap**,让 GPU
  跨 PCIe **读**主机内存。
- GPU upload heap 是反方向:**CPU 写显存**。它不需要 GPU 跨 PCIe 读主机内存,
  也就没有那条把驱动推到 TDR 的路径。
- 两者都在 `VICTORY_GPU_UPLOAD` 这个名字下被一起关掉了 —— 但它们是两件不同的事。

### ⇒ 下一步(待跑)

打开 `VICTORY_GPU_UPLOAD=1` + `VICTORY_WINDOW_UPLOAD=1`,跑一局短局,只看三样:

1. `host copies` 那一栏是否从「两面」变成「一面」
2. `host copies made so far` 里 card-memory 的份额
3. 是否重演 `+0x23cf683` 那次崩溃(真凶若真是 `UpdateTileMappings`,这里应当不出现)

---

## 八、★ 打开之后:开关是真的,崩溃没有复现,但净效果是负的(2026-11-30 17:36/17:39 实测)

两个脚本,同一份 `play_vkd3d.bat` 配置、同一套护栏(`phys>=5 commit>=12 vram>=128
private<=19`、采样 500 ms)、同样 150 s、同样的两次按键。唯一变量是两个开关:

| | 开 `GPU_UPLOAD=1` + `WINDOW_UPLOAD=1` | 关(基线) |
|---|---|---|
| 日志跑局 | `run-20261130-173633` | `run-20261130-173952` |
| `supported=` | **true** | false |
| private 峰值 | **20.78 GB** @75 s | **19.05 GB** @77 s |
| 最低可用物理 | **3.00 GB**(击穿 5 GB 底线) | 5.06 GB(稳在底线) |
| commit 最低 | 12.99 GB | 14.87 GB |
| 尾部 fps | 13 | 11 |
| 崩溃 | **无**(没有 `+0x23cf683`) | 无 |

### 1 11-27 那次定罪不成立

开着的整趟里**没有**地址 0 写入、没有 device removed、没有 fault 崩溃。
`play_vkd3d.bat` 注释里那句「with them on the title died writing to address 0
(`victory-image+0x23cf683`), with them off the crash is gone」,**在这台机器的
当前状态(ReBAR 已确认开启)下复现不出来**。当时的对照只有 1 次,而现在两次
对照都干净 ⇒ 那个崩溃更可能来自当时的另一个变量(`UpdateTileMappings` 那时也
在场),不是 GPU upload heap 本身。

**所以这个开关不该继续以「会崩」为理由关着** —— 但也不该就这么开着,理由见下。

### 2 副本确实合成了一份

开的那趟 `host copies made so far`:

```
98 in the card's memory 1005 MB;
in the PC's memory (read over the bus): 3206 of 64 KiB 200 MB, 88 up to 256 KiB 15 MB,
                                       31 up to 1 MiB 17 MB, 0 larger 0 MB
host copies of title memory: 2 alive 178 MB, of them 1 windows outside buffers 4 MB
```

**98 份 / 1005 MB 直接住在卡里**,PC 内存里只剩零碎小副本(232 MB)。
`HOST_VISIBLE|DEVICE_LOCAL` 这条 ReBAR 通道确实被用上了,而且是第一次。

### 3 但 —— 净效果是负的,而且原因和之前每一次都一样

```
70s  vram 1076  private 13.89
72s  vram  782  private 15.23
75s  vram  395  private 20.78   ← 被看门狗杀掉
```

**显存先被塞满(1076 → 395 MB),然后溢出把压力推回系统内存。** private 峰值
比不开时高 1.7 GB,最低可用物理从 5.06 掉到 3.00 GB —— 已经击穿了我们自己定的
5 GB 底线,是靠看门狗在 75 s 才没出大事。

⇒ 病灶没变:**8 GB 显存装不下那份工作集**。把副本从 PC 内存搬进显存,只是换个
地方溢出,而且换到了更小的地方。这和 `GPU-READS-TITLE-MEMORY.md` 第 25 轮
`内存上限 = 标题自己 + max(0, GPU 工作集 − VRAM 可用)` 是同一件事的又一次实例。

### 4 那这两个开关的正确用法是什么(下一步)

不是「开着省内存」,而是**「只给真正受益的那一小类副本用」**:

- 现在上了卡的是「大于 `CARD_BUFFERS_MIN`(1024 KiB)的副本」(98 份 1005 MB)。
  它们本来就已经住在卡里(`cards()` 默认开,走 `uav_buffer`),**不是** GPU upload
  heap 独有的收益。
- GPU upload heap 真正独有的价值在于 **CPU 要频繁写、shader 频繁读的那一类**:
  日志里 `3206 of 64 KiB` + `88 up to 256 KiB` 这些**小副本**(合计 232 MB),
  按源码注释,它们每次 load/store/atomic 都要跨总线(`VICTORY_CARD_BUFFERS_MIN_KB=64`
  就是为它们准备的,一直标着 "Not tried in a game yet")。
- 所以正确的实验是:**限制 GPU upload heap 只用在小副本上**(把 `CARD_BUFFERS_MIN`
  调回 1 MiB 以上那一档不动,另给小副本开 `GPU_UPLOAD` 通道),而不是把 1005 MB
  一起搬上去。

⇒ 待办(下一轮):找出一个只看小副本的开关组合,再跑一次 A/B。目标不变,仍是
让 `host copies` 那一栏变薄,而不是把溢出点从 PC 内存挪到显存。

---

## 九、第三趟:尺寸上限挡住了击穿,但没省下内存 —— 两条路不是一条

`run-20261130-175324`(200 s、三次按键、`GPU_UPLOAD=1` + `WINDOW_UPLOAD=1` +
`WINDOW_UPLOAD_MAX_KB=1024`、同护栏)。三趟同配置,唯一变量是 GPU upload heap 的用法:

| | 关(173952) | 全开(173633) | 只上小副本(175324) |
|---|---|---|---|
| private 峰值 | **19.05 GB** | 20.78 GB | 20.12 GB |
| 最低可用物理 | 5.06 GB | **3.00 GB**(击穿) | **5.14 GB** |
| 最低 commit | 14.87 GB | 12.99 GB | 14.06 GB |
| PC 里的副本 | 两面 | 200+15+17+0 MB | 199+15+17+4 MB |

**尺寸上限的价值**:最低可用物理从 3.00 回到 5.14 GB,commit 从 12.99 回到 14.06 ——
**机器安全回来了**。这一条值得保留(`VICTORY_WINDOW_UPLOAD_MAX_KB`,默认 1024 KiB)。

**但它没省内存**:private 20.12 仍高于基线 19.05,而 PC 内存里那
`3190 × 64 KiB` 一分没少。

### 原因:那是两条不同的路

```
windows kept off the GPU upload heap by their size (VICTORY_WINDOW_UPLOAD_MAX_KB)
  size=4194304 most=1048576 asked=1
host copies made so far: 3190 of 64 KiB 199 MB ... (the least size for the card: 1024 KiB;
  VICTORY_CARD_BUFFERS_MIN_KB)
```

- `window_upload_for` 只管 `loose()` 里的**窗口外散内存**,我的上限只让大窗口退回原路;
- 那 3190 个 64 KiB 副本走的是 `card_limits()` 那条路,**判据是「大于等于最小尺寸才上卡」**
  (默认 1 MiB),所以 64 KiB 的**永远不上卡** —— 和 `window_upload` 毫无关系。

⇒ 要让小副本上卡,该开的是 **`VICTORY_CARD_BUFFERS_MIN_KB=64`**
(`shadow.rs` 注释:"64 is every title buffer",并标着 "Not tried in a game yet"),
不是 `WINDOW_UPLOAD_MAX_KB`。我这一轮加错了旋钮 —— 上限本身有用(保住了机器),
但它答的不是"小副本能不能上卡"这个问题。

### ★ 顺带修好一个会持续骗人的判据

第三趟之前有两趟(173633/173952)看着"进了加载",而 `174632` 那趟 private 只到
13.41 GB、跑满 150 s、fps 28 —— 看着像大胜。真相:`disk` 全程 **0%**、`draws` 恒为
**12**、心跳 `frames_in_5s=150 stuck=false`。**它停在菜单里空转,一秒加载都没做。**

用户补充:那一趟的键是他**手动按的**,因为游戏窗口没拿到焦点。

⇒ **判据(三条同时成立才算进了加载,缺一不算):**

1. `disk` 有活跃读数(不是 0%)
2. `draws/frame` 在爬升(不是恒定 12)
3. private 在涨(不是一直平在 11.67)

并且给 `run_guarded.ps1` 的按键加了**落地验证**:按之前 `ShowWindow(SW_RESTORE)` +
`BringWindowToTop` + `SetForegroundWindow`,按之后读回 `GetForegroundWindow()` 与
标题的 `MainWindowHandle` 比对,写进 timeline:

```
# key 1 sent at 16s held 150ms window=True handle=135032 foreground=135032 ours=True
```

`ours=False` 时会另写一行 `WENT NOWHERE: ... gameinput never read it`。
**理由**:`gameinput` 用 `GetAsyncKeyState` 每 8 ms 读,且**只在标题自己是前台窗口时**
才读;`SetForegroundWindow` 在别的进程握着前台时会被拒绝(前台锁)。所以一次被拒绝的
调用 = 一次落进空气的按键,而它以前和"按到了"在日志里长得一模一样。

---

## 十、收尾:五趟对照,以及「avail 才是硬约束,private 不是」

### 五趟(同一套 vkd3d 配置、同样的按键、同样 150-240 s;变量是 GPU upload heap 的用法)

| 跑局 | 开关 | 上卡副本 | PC 内存跨总线副本 | private 峰值 | 最低可用物理 | 被谁停下 |
|---|---|---|---|---|---|---|
| 173952 | 全关 | 1 份 174 MB | 两面(基线) | **19.05 GB** | 5.06 GB | `private>=19` |
| 173633 | 全开 | 98 份 1005 MB | 200+15+17 MB | 20.78 GB | **3.00 GB** ❌ | `private>=19` |
| 175324 | +上限 1 MiB | 96 份 1001 MB | 199+15+17 MB | 20.12 GB | 5.14 GB | `private>=19` |
| 175839 | +MIN_KB=64 | **3328 份 1024 MB** | **2+3+3 MB** | 20.57 GB | 5.31 GB | `private>=19` |
| 180334 | 同上 + 上限抬到 23 + 250 ms | 3328 份 1024 MB | 8 MB | 20.83 GB | 4.83 GB | **`available<=5GB`** |

### 1 小副本上卡:效果干净,建议默认开

`VICTORY_CARD_BUFFERS_MIN_KB=64` 让 PC 内存里那些要跨总线的小副本
**从 231 MB 掉到 8 MB(-96.5%)**:3190 × 64 KiB + 88 × 256 KiB + 31 × 1 MiB
全部搬上卡(卡上 96 份 → 3,328 份)。

它**不省内存**(private 反而高 1.5 GB),但它省的是**每帧的 PCIe 往返**,而且
最低可用物理 5.31 GB 比全关时的 5.06 还宽裕。**建议默认开。**

`VICTORY_WINDOW_UPLOAD_MAX_KB`(默认 1024)也留着:没有它,1005 MB 的大窗口一起
上卡会把显存塞满、把可用物理打到 3.00 GB(173633)。

### 2 「世界期稳态」还是没量到,而且现在知道为什么量不到

把 `MaxPrivateGB` 从 19 抬到 23、采样加密到 250 ms 之后:

```
68s  avail 9.37  commit 19.02  vram 1202  private 14.93  ws  8.70
73s  avail 3.23  commit 13.99  vram  689  private 20.83  ws 15.83
```

**5 秒里 `avail -6.14 GB`、`private +5.9 GB`**,被 `available<=5GB (grace)` 拦下 ——
**是物理内存的闸,不是 private 的闸。**

⇒ **`private` 从来不是瓶颈,`avail` 才是。** 抬 private 上限只让标题多跑几秒,然后
物理先没。爆发要 6 GB,而爆发前只剩 9.4 GB(进程已吃 13.5 GB private / 8.7 GB 工作集),
中间还有系统文件缓存与驱动占着、清不出来的部分。

这不是「跑得不够久」,是**落点不够**。`ROADMAP-MEMORY.md` §十 的结构性结论,今天是它的
第三次独立复现,而且这次有 250 ms 的曲线。

### 3 爆发时的帧率形态(顺带确认)

```
frame=1857  frames_in_5s=151  stuck=false  in_flight=0  making=2310
frame=1872  frames_in_5s=15   stuck=false  in_flight=0  making=2268
```

**帧率从 151 塌到 15,但 `stuck=false`、`in_flight=0`** —— 没卡死、没有提交在飞,
只是慢。和 11-29 那次 `frames_in_5s=4` 是同一副形态:不是死锁,是资源跟不上。

### 4 今天真正留下的三件东西

| 改动 | 位置 | 状态 |
|---|---|---|
| 等 GPU 从 `INFINITE` 改为 5 s 超时 + `GetDeviceRemovedReason()` | `vkd3d_cost.rs::Rig::run` | 已改,编译过 |
| 按键落地验证(`ShowWindow`+`BringWindowToTop`+`SetForegroundWindow`,读回 `GetForegroundWindow()`) | `run_guarded.ps1` | 已改,`ours=True` 已验证 |
| GPU upload heap 的尺寸上限 | `shadow.rs::window_upload_max` | 已改,保住物理底线 |

### 5 判据(以后别再被骗)

**「进了加载」必须三条同时成立**:`disk` 有活跃读数、`draws/frame` 在爬升、private 在涨。
缺一条就是停在菜单空转(`174632` 那趟:30 fps、12 draws、disk 0%、private 平在 11.67 GB,
看着像大胜,实际一秒没加载)。

---

## 十一、★ 打开了那个黑箱:`NON_LOCAL` 第一次被量到(2026-11-30 18:16)

### 为什么以前量不到

一直挂着的那个问题是:「`other private ≥ 1 MB` 那 +2.9 GB 里,我们的 D3D12 资源
和标题的私有分配各占多少?」`ROADMAP-MEMORY.md` §十 自己写着这一项**无法从内存地图
上单独 identify**,只能给上界估计。

根因在**我们自己的 dxgi**:

- `dxgi-min/adapter.inc` 的 `QueryVideoMemoryInfo` **忽略了调用者问的是哪个段**,
  把卡自己的数字同时填给 `LOCAL` 和 `NON_LOCAL` —— 所以日志里两个段永远一模一样
  (1745 / 1745),`NON_LOCAL` 从来没被真正测量。
- 而 `dxgi-min/sysmem.cpp` 的 `bridge_system_video_memory` 也只查了
  `DXGI_MEMORY_SEGMENT_GROUP_LOCAL`。

### 改了什么

| 文件 | 改动 |
|---|---|
| `sysmem.cpp` | `bridge_system_video_memory` 增加两个出参,把 `NON_LOCAL` 的 budget/usage 也问出来(`sysdxgi: query shared` 一行进 `dxgi.log`) |
| `adapter.inc` | `QueryVideoMemoryInfo` **按 `group` 分别回答**;`NON_LOCAL` 返回 PC 共享给卡的用量 |
| `dxgi.cpp` | 更新该函数的前向声明 |

`vmtest.exe` 验证:`sysdxgi: query shared 0 0` —— 查询成功,空载时为 0(正确)。

### 实测(`run-20261130-181555`,跑局里每秒一次)

| 时刻 | LOCAL 在用(显存) | **NON_LOCAL 在用(卡装不下、被系统移进 PC 内存的部分)** |
|---|---|---|
| 10:16:06 | 1,285 MB | **581 MB** |
| 10:16:47 | 4,954 MB | **823 MB** |
| 10:16:53 | 5,687 MB | 835 MB |
| **10:17:06(爆发)** | **7,435 MB**(预算 7,127) | **5,418 MB** ← 一步 +4.6 GB |

### ⇒ 这是"8 GB 显存装不下"第一次拿到直接证据

链条现在是完整且带数字的:

```
标题的世界工作集 > 8 GB 显存
  → 显存打满:LOCAL 5,687 → 7,435 MB(预算 7,127,超了)
  → 装不下的 4.6 GB 被系统移进 PC 内存:NON_LOCAL 835 → 5,418 MB
  → 本层为了"两边都能访问"再复制一份 → private 到 20.29 GB
```

**在此之前,`ROADMAP` §十 的这条结论只有上界估计(1.0–1.4 GB 是我们的、其余是标题的);
现在有了系统自己的计数。** 那 4.6 GB 不是"谁的代码写坏了",是 `VRAM 不够` 的直接后果。

### 注意

- `LOCAL` 预算 7,127 MB,**有用量 7,435 MB 超了预算** —— 系统允许超额,代价就是往
  `NON_LOCAL` 里倒。所以"显存还剩多少"这个问法在爆发点没有意义,它已经在超额状态。
- 这一趟 `circulation: victory* processes = 1` 出现了残留进程,已手动清掉(19.8 GB 恢复)。
  下次跑局后要检查这一行。

---

## 十二、`NON_LOCAL` 接进了内存行,并且它自己回答了「份额」问题(2026-11-30 18:25)

### 改动

`copystat.rs::log_memory` 新增一行,和内存行同频(每六条内存行一次):

```
memory, what the card pushed into the PC: {N} MB of the system's memory is the card's own
(NON_LOCAL in use; budget {B} MB), against {M} MB on the card itself (LOCAL in use; budget
{L} MB{, over its budget})
```

读的是 `Host::video_memory()`(`[LOCAL budget, LOCAL usage, NON_LOCAL budget, NON_LOCAL usage]`),
而它现在能拿到真值,是因为 `dxgi-min` 那边按 `segment group` 分别回答了(§十一)。

### 它顺带回答了「我们的 D3D12 资源占多少 `NON_LOCAL`」

`run-20261130-182358` 的全程轨迹:

| 卡上(LOCAL 在用) | 溢出(NON_LOCAL 在用) |
|---|---|
| 2,287 MB | 731 MB |
| 2,640 MB | 825 MB |
| 3,570 MB | 829 MB |
| 4,850 MB | 823 MB |
| 5,069 MB | 823 MB |

**卡上从 2.3 GB 涨到 5.1 GB(+2.8 GB),`NON_LOCAL` 一直稳在 823–829 MB 不动。**

⇒ 结论(两条,都比"差分估计"硬):

1. **我们自己的 D3D12 资源在 `NON_LOCAL` 里的常驻份额约 823 MB,是个稳定底数**,不随资源
   数量增长。显存没满之前,我们的资源全都住在卡上,**不占系统内存**。
2. **爆发时那 4.6 GB(`-181555` 里 835 → 5,418)不是我们的资源在膨胀**,是显存打满
   (LOCAL 5,687 → 7,435,超预算)之后**标题的工作集装不下被系统倒出来的**。

这把 §十一 的链条补齐了,也把「我们的份额」从"1.0–1.4 GB 的上界估计"变成一个
**有底、有趋势的实测数**:常态 823 MB,爆发时那 4.6 GB 不属于我们。

### 顺带:这趟比上一趟温和

`private` 峰值 18.69 GB(上一趟 20.29),最低可用物理 6.99 GB(没击穿 5 GB 底线)。
两次配置相同、时长相同,差别在加载进度——85 s 时卡上才 5,069/6,693,还没到溢出那一步。

### 待办

- 每次跑局后要检查 `circulation: victory* processes = N` 这一行(今天出现过两次残留)。
- 下一步若要真正动那 4.6 GB,方向是「已经落在 `NON_LOCAL` 的资源不再另做一份系统内存副本」,
  而不是继续在副本上打转。
