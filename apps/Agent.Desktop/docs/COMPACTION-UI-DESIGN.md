# 压缩与维护 UI 设计（按本仓库后端）

> 依据：`crates/agent-contracts/src/context.rs` 与 `event.rs` 的真实类型。
> **本仓库后端与主流 Agent 不同**：主流是"上下文占满 → 自动压缩"，本仓库是
> **维护通道按 trigger 运行 → 产生有界的 compaction pass + 生命周期状态迁移**。
> 因此 UI 不能照抄"进度条 + 百分比"那套。

---

## 1. 后端给到的事实（逐字段）

### 事件（已存在，客户端已能收到 `context_compacted`）
| 事件 | 关键字段 |
|---|---|
| `ContextCompacted` | `reason` / `input_tokens` / `output_tokens` / `source_items` / `usage_identity` / `cached_input_tokens` / `cache_write_input_tokens` / `cache_miss_input_tokens` / `attempts` / `retries` |
| `ContextMaintained` | `trigger` / `report`（**审计事件，在压缩事件之后发一次**） |

### `ContextMaintenanceReport`
`promoted` / `cooled` / `archived` / `tombstoned` / `turn` / `transitions` / `transitions_truncated` /
`compaction_input_tokens` / `compaction_output_tokens` / `compactions[]` / `compactions_truncated` /
**`deferred_folds`**（本 pass 预算用尽而推迟的折叠数） / **`compaction_budget_exhausted`** /
`episode_distill_deferred_sources` / `episode_distill_budget_exhausted`

### `CompactionReason`（三种，决定文案）
`episode_rotation`（episode 轮换） / `task_completed`（任务完成时） / `rolling_fold`（滚动折叠）

### `ContextMaintenanceTrigger`（七种，决定"为什么这次维护跑"）
`user_input` / `before_model` / `after_model` / `after_tool` / `focus_changed` / `task_completed` / `checkpoint`

### `usage_identity`（三态，**绝对不能混算**）
`observed`=实测 / `estimated`=运行时估算 / `unknown`=调用失败、成本不可知（**不许当 0**）

---

## 2. 设计原则（由后端结构直接推出）

| 后端事实 | UI 必须怎么做 | 不能怎么做 |
|---|---|---|
| 压缩由 trigger 驱动，不是百分比 | 显示**触发时机**（"输入后/模型前/工具后/检查点…"） | 不画"上下文 80% 将自动压缩"的进度条 |
| 一个 pass 里有 0..N 次 compaction | 列表 + "本次 pass 共 N 次" | 不说"压缩了 1 次" |
| `deferred_folds>0` | 明确写"**预算用尽，剩余 N 项推迟**" | 不说"已完成压缩" |
| `compaction_budget_exhausted` | 单独徽标 | 与 deferred 混为一谈 |
| `usage_identity` 三态 | 每条 compaction 带身份徽标；未知**不计入总成本** | 把 unknown 当 0 求和 |
| `cached_input_tokens: Option` | None 显示"未报告"，Some(0) 显示 0 | 把未报告说成 0 命中 |
| `*_truncated` | 显示"已省略 N 行（有界报告）" | 假装完整 |
| 维护车道需 `MAINTENANCE_TIMEOUT_SECS` | 车道未配置时，压缩区显示"**维护车道未启用**" | 显示"0 次压缩"（那是未运行，不是没发生） |

---

## 2.5 上下文交互图

![上下文交互图](assets/context-interaction-diagram.png)

## 3. 草图

![压缩与维护面板草图](assets/compaction-panel-sketch.png)

结构（从上到下）：

1. **标题行**：`压缩与维护` + 右侧「维护车道：已启用 · 30s 超时」/「未启用（MAINTENANCE_TIMEOUT_SECS 未设置）」
2. **本次维护 pass 卡**（对应 `ContextMaintained`）
   - 触发：`工具后 after_tool` · 第 `N` 轮
   - 四个计数胶囊：`晋升 3 · 冷却 5 · 归档 2 · 语义终结 1`
   - 有省略时：`转移记录已省略 12 行`
3. **压缩条目列表**（对应 `compactions[]`，每条一行）
   - 左：原因徽标 `滚动折叠` / `episode 轮换` / `任务完成`
   - 中：`12 项 → 1 条摘要 · 1,240 → 180 token`
   - 右：身份徽标 `实测` / `估算` / `未知`；若有缓存读：`缓存读 900`
   - 悬停：`attempts 2 · retries 1`、cache write/miss
4. **状态行**
   - 正常：`本 pass 已处理全部可折叠项`
   - 推迟：`预算用尽，剩余 6 项推迟到下次维护`
   - 预算标记：`压缩预算已耗尽（本 pass）`
5. **空态**
   - 车道未启用 → `维护车道未启用：压缩不会发生（不是 0 次）`
   - 已启用但未收到 → `本次会话还没有收到维护报告`

---

## 4. 与现有实现的差距

| 项 | 现状 | 需要 |
|---|---|---|
| `context_compacted` | 已收，用于成本累计 + 新增的"压缩记录"一句 | 解析成**列表**（reason/items/tokens/identity/cache） |
| `context_maintained` | **未处理** | 新分支：接 trigger + report 计数/deferred/budget |
| `usage_identity` | 仅在成本行做过分类 | 每条 compaction 展示身份，未知不计入合计 |
| 维护车道配置 | 只显示预算上限 | 增加"是否启用"判定（`MAINTENANCE_TIMEOUT_SECS`）——需要宿主在运行配置里报告，**当前契约没有该字段** |

> 最后一条是本设计唯一的**契约缺口**：`WorkRunConfig` 里有维护预算三项，但没有"车道是否启用"的显式布尔。
> 建议要么用 `maintenance_timeout_secs` 是否存在来代理（可行，但不严谨），要么补一个字段（需改 crates）。

---

## 5. 实施进度

**A 已实现**：`context_maintained` 分支解析 trigger + report 聚合（promoted/cooled/archived/tombstoned、`transitions_truncated`、`deferred_folds`、`compaction_budget_exhausted`），
渲染成一行「维护报告（工具后）：晋升 3 · 冷却 5 · 归档 2 · 语义终结 1；转移记录已省略 12 行；剩余 6 项推迟；压缩预算已耗尽」。
自检 150 → **151 条**（`维护报告-触发与推迟`），`verify` 绿。

**K1 已完成（截图确认）**：模型徽标 + 上下文 chip 移入**输入框底排独立一行**（右对齐），
`ContextPercentText`（`上下文已用 52%`）+ `ContextRingGeometry`（圆弧几何，非虚线）。输入框 `MinHeight` 52 → **96**，默认多行。
自检 **152 条**（`上下文chip-环形与百分比`），探针 `context-chip` PASS。

> 踩坑记录：Avalonia 的 `StrokeDashArray` 单位是**描边宽度**不是像素，用虚线画环形会把 52% 画成整圈；
> 改用 `Path` + `ArcSegment` 几何才对。另外 `git checkout -- MainWindow.axaml` 会把同文件里其它未提交改动一起撤掉。

**K2 已完成**：`CompactionRowViewModel` + `Compactions` 集合 + `CompactionTotalText`。
真实 `context_compacted` 事件会追加一行；每行含原因徽标（滚动折叠/episode 轮换/任务完成）、
`12 项 → 1 条摘要 · 1240 → 180 token`、身份徽标（实测/估算/未知）、缓存读（None 显示「未报告」）、
`attempts/retries/cache write/miss`。**合计排除 unknown 并单独说明**。
自检 152 → **153 条**，变异 34 → **35 条**（合计含 unknown 即失败）。

**K3 已完成**：`MaintenanceLaneText` + `IsMaintenanceLaneLikelyOn`。
有 `maintenance_timeout_secs` → 「维护车道：已启用（**代理判断**：有超时配置 30s）」；
没有 → 「维护车道：未启用（**代理判断**：没有超时配置）；压缩不会发生——这不是「0 次压缩」」。
自检 153 → **154 条**，变异 35 → **36 条**。

**K4 已完成**：变异全量 **36/36** 如约失败（退化 0），`verify` 退出 0，
深色/浅色/窄窗三套截图已拍（浅色已人工确认 chip 与压缩区渲染正常）。

## 6. 剩余实施顺序

1. **A**：`context_maintained` 分支 + 报告卡（trigger/四个计数/省略数/deferred/budget）
2. **B**：`context_compacted` 解析成条目列表（含 identity 徽标与 cache 三元组）
3. **C**：空态与车道状态（依赖缺口：先用 timeout 是否存在代理，并标注"代理判断"）
4. **D**：回归（自检断言 + 变异 + 截图）

---

## 设计验证（2026-11-27 实测）

用探针 `compaction-panel` 造样例数据、打开设置页诊断分段截图，暴露并修掉了 4 个真问题：

| # | 问题 | 修法 |
|---|---|---|
| 1 | 压缩区原本放在**抽屉**诊断页，设置页根本看不到 | 搬到设置页诊断分段 |
| 2 | 设置页原有一份「运行配置/上下文用量/存储背压」，搬入后又带一份 → 重复 | 删掉设置页那份旧卡片 |
| 3 | 搬入块**嵌进「本机数据」卡片内部** | 修正层级：本机数据先闭合 |
| 4 | 搬入块落在 `IsDiagnosticsPage` 的 StackPanel **外面**，切「常用」也会显示 | 把 `</StackPanel>` 移到块之后 |

修完后探针输出：

```
PASS 压缩面板：3 条；合计="压缩合计：3 条 · 2100 → 300 token；其中 1 条身份未知，未计入合计"；
     车道="维护车道：已启用（代理判断：有超时配置 30s）；压缩只在这条车道上发生"
```

`compaction-panel` 已纳入 `verify.ps1` 探针清单（第 22 条），每次回归自动跑。

### 后续可优化（未做）

1. **压缩条目可折叠**：条目多时列表会很长，建议默认显示最近 3 条 + 「展开全部」。
2. **合计与条目视觉分离**：合计现在紧贴最后一条，容易被读成条目的一部分。
3. **空态更明确**：目前只有「还没有压缩条目」，可补「维护车道未启用 → 压缩不会发生」的分支引导。
4. **时间维度**：条目没有时间戳，无法判断是本次 pass 还是历史。
### P1–P4 已完成（2026-11-27）

| 项 | 实现 |
|---|---|
| **P1 折叠** | `VisibleCompactions` + `IsCompactionExpanded` + `CompactionToggleText`：默认只显示**最近 3 条**，超过 3 条出现「展开全部 N 条 / 收起」；**合计始终按全部条目算**（折叠只影响展示） |
| **P2 视觉分离** | 合计移到独立 `Border` 卡片，用 `TextSecondary` 而非 `TextMuted`，不再紧贴最后一条 |
| **P3 空态分支** | `CompactionEmptyText`：车道启用 → 「维护车道已启用，但本次会话还没有收到压缩事件」；车道未启用 → 「维护车道未启用，压缩不会发生——这不是「0 次压缩」」 |
| **P4 时间戳** | 每条显示 `HH:mm:ss`，悬停提示「到达时刻（**本机时钟**，不是宿主时间戳）」 |

验证：自检 **154 → 155 条**（`压缩折叠与空态`），变异 **36 → 37 条**（折叠阈值改成 5 即失败），`verify` 退出 0，探针 `compaction-panel` 纳入回归。

### 仍存在的限制

1. **折叠只影响展示，合计包含全部**——这是有意的，但如果用户以为「看到 3 条 = 合计 3 条」会误解；当前靠「展开全部 N 条」文案缓解，未做更强的视觉提示。
2. **时间戳是本机时钟**：跨时区或时钟不准时不能当权威时间。
3. **没有时间戳排序**：条目按到达顺序追加，不重排。