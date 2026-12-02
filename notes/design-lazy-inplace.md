# 延迟迁移 in-place：设计方案（只读评审稿，尚未实现）

> 2026-11-26。目标：让**大 buffer** 也能走 `inplace`（零拷贝），从而砍掉 copy-back 的
> 187–217 ms/帧。**本文不含代码改动**，等评审通过再动 `shadow.rs`。

## 一、为什么现在的路走不通

| 事实 | 出处 |
|---|---|
| `place_for` 只覆盖 `< 1 MiB` 的 buffer | `shadow.rs:3427` `let big = cards() && size >= card_limits().0;` |
| 创建时**没有**「会不会被着色器写」的信号 | `shadow.rs:247` `card_for(size)` 只看大小与显存余量 |
| `INPLACE=2` 不能与 late wait（relay）并存 | `inplace.rs` 文档：写序假设 |
| 关 relay 后 GPU 714–808 ms | §13.2 实测 |

⇒ 只要「创建时不知道会不会被写」，就只能**先猜**再**纠正**——这就是延迟迁移的思路。

## 二、要改的三处

### 2.1 放置策略：默认 in-place，而不是默认上卡

`shadow.rs:3427` 附近，把

```rust
let big = cards() && size >= card_limits().0;
if !big && let Some(placed) = crate::inplace::place_for(key.0, len, false) { ... }
```

改为：**先尝试 `place_for`（含 big）**，失败才走 `shared_buffer` + `card_for` 的老路。

放不下的原因保持原样：`cover() != None`（页池）、超 `VICTORY_INPLACE_MB`、`place_part` 失败。
新增一个上限 `VICTORY_INPLACE_BIG_MB`（建议默认 0 = 关闭，先手动开）控制 big 走 in-place 的总量。

### 2.2 写声明：发现被写就迁移

现有代码里，shader 声明 UAV 写范围的路径是 `draw.rs::write_skip()` 那段
（「a buffer range a shader names through an unordered access view」）。
**在那里加一个钩子**：如果该范围属于一个 placed buffer，且该 shader 能 store，
就调用新的 `Shadow::unplace_and_card()`：

1. `inplace::gone(false, bytes)` —— 让出 in-place 统计与 heap
2. 建 `shared_buffer`，把标题内存整段拷进去（`copy_wide`，已有）
3. 调 `card_for(size)`，成功则建卡副本
4. 之后走原路径

**代价**：迁移那一次要全量拷贝（最多几百 MB）。若一个 buffer 每帧都被写，
就等于每帧迁移一次——必须有「迁移后不再回退」的标记，避免来回跳。

### 2.3 正确性边界（最关键）

延迟迁移的安全前提：**在迁移完成之前，不能有任何 shader 已经写过这块内存**。
所以钩子必须挂在**提交之前**（`Host::settle` 之前），而不是 fetch 之后。

风险点：同一个 submission 里，前面的 draw 已经写过、后面的 draw 才声明写。
→ 解决：钩子在**每个 list 的第一次 UAV 写声明**处触发，且一旦触发就等该 list 结束，
   **丢弃该 list 的其余部分重放**（代价大但正确）。

**这一条我还没有验证过可行性**——需要先确认 `draw.rs` 里能不能拿到「list 已经提交了多少」的状态。
如果拿不到，这条设计就作废，方案退回到「只对明确只读的 buffer 生效」，
那需要另一个信号源（见第三节）。

## 三、替代方案：找一个「只读」信号

如果 2.3 走不通，退而求其次：

- 观察一段时间后，「从未被任何 shader 声明为 UAV 写」的 buffer 标为只读；
- 只读 buffer 走 in-place，且**不需要迁移逻辑**，也不需要关 relay（无写序问题）。

可行性取决于：能否在一次 submission 内记录「谁被写了」而不额外开销。
`draw.rs` 已有 `UsedResource` / `tables` 的遍历，可能可以在那里记一笔。

## 四、验证方法（必须做，否则不算成）

1. **同镜头对照**：抓到「两人举手、背后路灯耀斑」那一帧（见 §19.1、§21.1），
   确认人物肤色仍正确——这是唯一可靠的正确性判据（跨跑局帧号不可比，见 §19.4、§16.4）。
2. **copy-back 数字**：`copying back` 应从 187–217 ms 显著下降。
3. **帧率**：同 draws 量级下帧时间应下降。当前基线 3101 draws / 359.9 ms。
4. **稳定性**：跑满 300 s 不掉设备、不冻机。

## 五、我建议的顺序

1. 先做 **2.1 单独**（只把 big 也尝试 place_for，上限设小一点如 256 MB）——
   即使没有迁移逻辑，也能测出「in-place 到底值不值得」。**风险最低，信息量最大。**
2. 看 1 的结果：如果 copy-back 明显降且画面没坏，再做 2.2/2.3 的完整迁移。
3. 如果 1 就让画面坏了（说明确实有 shader 写在 placed 的大 buffer 上），
   说明就地放置的前提不成立，本方案作废，转向第三节的只读信号。

**这一步（2.1 单独）我可以下一轮直接做，改动约 5 行，带开关、可回滚。**