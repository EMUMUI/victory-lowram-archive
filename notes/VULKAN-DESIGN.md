# Vulkan 后端：设计与工作量评估（阶段②交付）

> 2026-11-26。这份文件回答一个问题：**要用 Vulkan 消掉双份内存，到底要做什么、多大。**
> 所有数字都来自实测或代码测量，不是估计。前置事实见 `VULKAN-FEASIBILITY.md`。

---

## 一、已经确证的事实（不改了）

| 事实 | 依据 |
|---|---|
| Vulkan 能导入**任意宿主内存**，GPU 直接读写 | 实测：`0xDEADBEEF` 写进 2 MiB / 64 MiB 宿主字节 |
| 导入路径带宽 **11 GB/s**（PCIe 量级） | 实测 64 MiB × 10 轮 |
| 导入内存**不能**共享给 D3D12 | 实测：`vkGetMemoryWin32HandleKHR` 返回 NULL |
| Vulkan 显存导出句柄**有效**，但 D3D12 `OpenSharedHandle` 崩 | 五次尝试，无 HRESULT、无异常码 |

**⇒ 结论：要用 Vulkan 消双份内存，只能由 Vulkan 承担渲染。**

---

## 二、要替换的是什么（代码测量）

| 部分 | 行数 | 说明 |
|---|---|---|
| **`victory-gpu`** | **62,023** | 整个 D3D12 后端 |
| ├ `host.rs` | 10,026 | 设备、提交、settle、relay、显存查询 |
| ├ `shadow.rs` | 4,798 | 标题内存 ↔ 卡上副本（**双份占用的核心**） |
| ├ `resource.rs` | 4,053 | 资源、页池、`room()`、sweep |
| ├ `draw.rs` | 3,772 | 绘制、间接、纹理堆 |
| ├ `descriptor/host.rs` | 3,722 | 描述符堆与镜像 |
| ├ `indirect.rs` | 3,074 | 间接绘制 |
| └ 其余 | ~32,578 | queue / watch / list / texture / inplace / … |
| **`victory-shader`** | **42,782** | 着色器翻译（**输出 DXIL**） |
| `victory-hle` / `loader` / `formats` | 26,942 | 不直接受图形 API 影响 |

**D3D12 专有构造**（Vulkan 没有直接对应，需要重新设计）：
根签名 **51** 处、PSO **36** 处、命令分配器 **18** 处、栅栏 **26** 处、
描述符堆 **20** 处、查询堆 **11** 处。

---

---

## 二·五、★★ 已实测的能力与硬限制（2026-11-26 20:15）

### 能做（都有像素级证据）

| 能力 | 证据 |
|---|---|
| 导入宿主内存、GPU 直接读写 | `0xDEADBEEF` 写进 2 MiB / 64 MiB 宿主字节 |
| 带宽 | 11 GB/s（64 MiB × 10 轮，fence 等待） |
| **顶点从导入内存画出来** | V0：中心像素 `64 127 191 255`，正是宿主内存里的颜色 |
| **纹理住在导入内存并被采样** | V0.5：8×8 线性纹理，采样值 `255 128 64` 分毫不差 |

### 两个必须处理的坑（都已踩过）

1. **`VK_IMAGE_TILING_LINEAR` 的 row pitch 由驱动决定，不是 `width*4`**
   实测 8×8 RGBA8：`row pitch 128`（而非 32）。按紧凑排列写宿主字节 ⇒ **每行错位 ⇒ 采样全零**。
   必须用 `vkGetImageSubresourceLayout` 取真实 pitch 再排列。

2. **★ 线性图不能当渲染目标**（三种格式实测一致）
   ```
   R8G8B8A8_UNORM  linear : colour_attachment=false  sampled=true
   R8G8B8A8_UNORM  optimal: colour_attachment=true   sampled=true
   ```
   ⇒ **渲染目标不能直接住在导入的宿主内存里。** 这是驱动约束，不是实现问题。

### 对 3.2 GB 渲染目标副本意味着什么

**RT 仍然必须放在显存（OPTIMAL）。** 要让它对标题 CPU 可见，只能
`vkCmdCopyImageToBuffer` 到导入内存——**但那是一次拷贝**：

> 3.2 GB / 11 GB/s = **290 ms/帧**，**不可接受**。

⇒ **RT 副本这块，Vulkan 只解决了一半**：省不掉副本，但能把「比较 + 等卡」
换成一次有带宽保证的拷贝。**必须只拷变化的区域**，否则比现在的 167–252 ms 更慢。

**真正的解法**（未验证）：让标题的 shader 直接写一张 `OPTIMAL` 的 image，
而标题 CPU 侧读同一块内存——这在 Vulkan 里没有对应机制（与 D3D12 的 `OpenExistingHeapFromAddress` 同类的限制）。
⇒ **RT 这块可能仍然是无解的，和 D3D12 一样。**

---

## 三、★ 一个额外的、被忽略的大工程：DXIL → SPIR-V

**`victory-shader` 输出 DXIL，Vulkan 要 SPIR-V。** 这不是小差距：

### 3.1 先纠正我自己的初版评估（2026-11-26 20:10，实测后）

初版写「要重写 `victory-shader` 的一半」——**这是错的。** 实测结构后：

```
victory-shader 的管道：
  RDNA2 指令 → ir::Program (ir.rs, 1,791 行)
             → structure::Structured (控制流结构化)
             → emit_program(mod.rs:629) → DXIL 位码 (emit/bitcode.rs + opt.rs, 3,562 行)
             → HostShader { dxil: Vec<u8>, user_data, samplers, ... }
```

**DXIL 位码后端只占 3,562 行**，前端（翻译 + 结构化）约 38,000 行**完全不用动**。
⇒ **SPIR-V 后端 ≈ 与 DXIL 后端同量级**，因为它吃**同一个 `ir::Program`**。

**这不是「重写 victory-shader」，是「加第二个后端」。**

### 3.2 本机已有的工具（实测）

| 工具 | 路径 | 能做什么 |
|---|---|---|
| `glslangValidator` | `C:\VulkanSDK\1.4.363.0\Bin\` | GLSL → SPIR-V |
| `dxc` | 同上 | HLSL → **DXIL 或 SPIR-V**（`-spirv`） |
| `slangc` | 同上 | Slang/HLSL → SPIR-V 或 DXIL |
| `spirv-as` / `spirv-val` / `spirv-dis` / `spirv-opt` | 同上 | SPIR-V 汇编/校验/反汇编/优化 |

**实测否掉的两条捷径：**
- `dxc -spirv` **吃不了 DXIL**（只吃 HLSL/Slang 源码）；而 `victory-shader` **手搓 DXIL 位码、没有 HLSL 文本路径**
- `slangc` / `spirv-cross` 都**不吃 DXIL**（`spirv-cross` 是 SPIR-V → 别的东西，反方向）

⇒ **只能自己从 `ir::Program` 生成 SPIR-V**（或引入 vkd3d-proton 的 `dxil-spirv` C++ 库做 DXIL→SPIR-V，但那要多维护一层）。

---

## 四、分阶段方案

### 阶段 V0：证明可行性（不替换任何东西）
**目标**：用 Vulkan 画出一帧，内容来自导入的标题内存。
- 用现有的 `vk-hostmem` 工程扩展
- 一个全屏三角形，顶点数据在**导入的宿主内存**里
- 输出到一张纹理，读回验证像素

**工作量**：2–4 轮。**这是唯一低风险、且能真正回答「值不值得」的一步。**

### 阶段 V1：最小后端（能跑菜单）
**目标**：`victory runner` 用 Vulkan 起设备、建交换链、画清屏和一张纹理。
- 需要：设备/队列/交换链/命令缓冲/栅栏/描述符/管线（对应 D3D12 的 51+36+18+26+20+11）
- 着色器：先用阶段 V0 的固定管线 + 手写 SPIR-V

**工作量**：**数十轮起**。这一阶段就要动 `host.rs` 的核心。

### 阶段 V2：换掉 `shadow.rs`（真正的收益点）
**目标**：标题 buffer 走导入内存，**删掉 copy/copy-back/比较**。
- 这是唯一能兑现「双份占用消失」的一步
- 需要在 V1 之上有可用的绘制

**工作量**：**数十轮**。

### 阶段 V3：着色器全量
- 引入 `dxil-spirv` 或自研 RDNA2→SPIR-V
- 26,503 个离线着色器 + 2,675 个运行期着色器

**工作量**：**数月**。

---

## 五、总量评估（诚实版）

| 口径 | 估计 |
|---|---|
| 只做 V0（可行性） | **2–4 轮** |
| V0 + V1（能画，不能玩） | **数十轮** |
| V0–V2（能玩，双份内存消失） | **数月** |
| V0–V3（完整） | **半年以上，多人** |

**参照物**：Leonida CE 有 GPLv3 源码、有 26,503 个着色器翻好、有一整个 D3D12→Vulkan 层，
**运行到「法务条款后约 2 分钟丢 GPU」**——**还没进世界**。
我们如果要重写，起点比它低（它已经写了那个层），而它都没到世界。

---

## 六、我的建议

**做 V0，不做 V1。** 理由：

1. **V0 花 2–4 轮，能回答「这条路的收益是不是真的」** ——
   如果连「导入内存喂一帧渲染」都画不出来，后面全部免谈
2. **V1 之后是数十轮起步、数月完成**，而**我们这 40 轮窗口装不下**
3. **已有的 D3D12 版本能跑、画面正确、能到 11,783 draws** ——
   重写期间它不能用，风险是「两头落空」

**如果 V0 成了，正确的做法不是我们硬写，而是**：
- 把 V0 的代码 + 这份评估交给 Leonida CE（它有基础设施、有动力）
- 或者等有 64 GB 机器时直接用 `avatarmanz` 那棵树（19 fps）

---

## 七、V0 的具体设计（下一版实现）

```
输入：一段 VirtualAlloc 的宿主内存（模拟标题 buffer）
处理：
  1. VkImportMemoryHostPointerInfoEXT 导入（已验证可行）
  2. 建 VkBuffer + VkBufferView，作为 vertex buffer
  3. 手写一个 SPIR-V 的全屏三角形着色器（顶点从 buffer 读）
  4. 渲染到一张 offscreen 纹理（device-local）
  5. vkCmdCopyImageToBuffer 读回
输出：像素值 = 我们写进宿主内存的那个值
```
**判据**：读回的像素等于宿主内存里的值 ⇒ 「Vulkan 能直接用标题内存渲染」成立。

**风险**：SPIR-V 手写麻烦；可用 `glslangValidator`（Vulkan SDK 有）或直接嵌一个已知的
最小 SPIR-V blob。**先确认 SDK 是否装了。**

---

## 八、这份评估与既有结论的关系

- **D3D12 路线的结论不变**：`play_correct.bat` 是最优配置，世界段 ≈ 0.1 ms/draw
- **Vulkan 路线的价值**：唯一能消掉双份内存的 API 层方案，但**代价是重写**
- **不换硬件的前提下**，两条路都不指向「现在就更快」
