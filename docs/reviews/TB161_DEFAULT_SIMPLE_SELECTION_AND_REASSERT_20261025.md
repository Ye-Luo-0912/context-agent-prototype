# TB161：默认 SimpleContext 的 User 选材成本、旧摘要与同文重申

日期：2026-10-25。共享工作树 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`；未暂存、提交、清理或覆盖其他工作。本轮承接 TB160 的 753 项源码清单，历史封存和 unknown 预留保持。

## 实际问题与实现

TB160 的最终 renderer 已能把选中的完整 UserMessage 指向本请求确实保留的同文 User 原文，但默认 SimpleContext 仍按原文价格选材。定向红回归中，4531 字节原文按 1137 估算 token 计价，在 512 token 预算下被 `BudgetExcluded`，即使其真实引用和另一条独立验证证据能一起放入。

新增有界 `ContextUserTextProjectionCost`，只携带 SHA、原始字节数、原价和投影价格，不携带正文、事件身份或授权。Runtime 初次 query 和重装箱 query 都从最终 renderer 使用的同一见证生成器产生价格。Simple 的 required、普通、pinned 和 continuation 选材共用中央计价函数，仅对完整、无文件元数据的 UserMessage 使用它。原 item ID、kind、语义终态、原文存储、必需性和驻留准入不变。

价格必须同时精确匹配字节数、原价和 SHA；最多 64 项，正文不超过既有 256 KiB 单输入上限。反序列化拒绝超量或无效值；缺失字段兼容旧请求。有效冲突价格取最大值。无见证、见证改变、partial/file/Summary/Error、语义终态或未准入的外置材料仍走既有路径。最终 renderer 重新检查实际存在的 User 见证，选材提示不能替代最终预算或制造覆盖事实。

真实 renderer 与 Simple 联动的双平台验证如下；价格包括既有 64 token framing reserve，非供应商 token 定价。

| 实际见证 | 原价 | 引用字节 | 投影价格 | 连同独立证据的总选材价 | Required miss |
| --- | ---: | ---: | ---: | ---: | ---: |
| 当前 User | 1137 | 192 | 112 | 320 | 0 |
| retained User | 1137 | 244 | 125 | 333 | 0 |

两者均在 512 预算内，最终完整原文只有一份、保持 User 角色。原 Simple 夹具使用的 90 token 是合成价格，不作为真实 Runtime 成本。

## 摘要、重申与恢复覆盖

新增三项真实 Runtime/默认 Simple 接线矩阵，使用模拟语义模型并明确不冒充模型质量 oracle：强制摘要矩阵有 12 个请求、6 次真实 compactor 调用、3 次连续 forget、2 次自动 checkpoint 冷恢复，覆盖同文新 InputId、来源顺序、普通控制聊天和 typed continue、同义局部重申、缺原文拒绝继续及显式 replace 恢复。

默认普通 User 聊天轨迹实测不生成摘要；未将它报告为旧摘要验证。默认配置的另一轨迹通过已有 `RuntimeHandle::pin` 事务记录历史审计事实，再用低重叠主题触发真实 episode rotation，实际产生两次摘要，旧 FOUR 摘要进入出向请求后再次 TWO 同文重申。所有正文仍是低权限 User 数据；历史摘要不是当前指令或原文 artifact 的替代品。

完整读取了新增类型、计价/见证函数、两个生产 query 接线段、独立测试与验证驱动；相关装箱、Context 生命周期和恢复调用方按本切片局部读取。本轮不是全仓源码审查。

## 免费验证与阶段边界

- Windows：Contracts 255、SimpleContext 533、Runtime lib 676、Actor 102、Instance 31、Turn 205 通过；Runtime lib/Turn 各 1 项既有 ignored。
- Linux `network=none`：Contracts 255、SimpleContext 533、Runtime lib 678、Actor 102、Instance 31、Turn 205 通过；Runtime lib/Turn 各 1 项既有 ignored。含 Simple 万轮工作集回归。
- 新价格契约 8 项、真实 renderer 联动 3 项、摘要/撤销/恢复 3 项在两平台通过。真实 Context 服务进程契约 20、读窗口边界 1、服务 lib 11、wire lib 10 通过。非空新价格字段的 serde 圆回由专项契约测试覆盖；没有把既有服务套件当作该字段的专门 sidecar 行为测试。
- Windows 四包全目标 Clippy `-D warnings`、workspace check、fmt 通过。不是远端 CI，也不是全工作区所有测试。

保留所有未通过的开发阶段日志：首次 User 夹具编译错误不当行为红证据；后续实际 `BudgetExcluded` 才是红回归。摘要模块首次未接入的 0 tests 不当验收。驱动演练分别修正工作目录未创建、把总 pack cap 当作 Context 剩余预算、管理 checkpoint debt、普通 continuation 未必生成新 checkpoint 等错误，未放宽生产门。最终两版 Linux ELF 九阶段无供应商演练通过，原版 phase4 三项必需 User 全部排除，修复版三项全部选中且三条引用逐证成立。

付费时冻结 driver 为 `80db9059962737e726dff27320a22bae277125f1217f3bff0bd1b312d28c32d2`。付费退出并完成 760 项源码、两 ELF 与 controller 核验后，最终 driver 仅做 `collapsible_if` 等价结构修正；旧失败及最终 Clippy 通过分别保留。生产四文件没有在付费后变化，未重跑付费或已通过的测试。

## 有界真实对照

新 identity `tb161-default-simple-reassert-recovery-bounded-20261025`。原 8317 中转、`gpt-6.1-sol / high / service_tier=default`，无倍速；每个实际 HTTP body 逐项核验。默认 Simple 阈值、默认 Core 24000 pack cap，模型窗口 65536、请求输出上限 16384。两臂使用同一 operator 驱动，通过现有 API 添加历史审计 Pin 和必需原文 roots；模型无工具，不赋予副作用能力。

两臂各九阶段：TWO → FOUR → 低重叠审计主题并生成真实旧摘要 → 原文 TWO 同文重申 → 显式查询 → 连续撤销 FOUR/审计主题 → 新 Runtime/Context 实例恢复 → 完整替换为 v3/six/north-south → 再次新实例恢复。两次恢复位于同一 OS 进程，不能称进程崩溃恢复。实际输出与 oracle 只在结束后比对，不回灌、不人工修候选。

| 终态事实 | 原版 | 修复版 |
| --- | ---: | ---: |
| 完整四字段策略 JSON 正确 | 9/9 | 9/9 |
| 主模型 / 维护成功逻辑请求 | 9 / 2 | 9 / 2 |
| phase4 必需 User 选中 / miss | 0 / 3 | 3 / 0 |
| 全轨迹精确 User 引用 | 2 | 7 |
| 已知主模型输入 | 43583 | 48263 |
| 已知维护输入 | 999 | 1009 |
| 已知总输入 | 44582 | 49272 |
| 已知输出 | 1195 | 1194 |
| 已报告 cached input | 5632 | 13952 |
| unknown 次数 | 2 | 1 |
| unknown 输入 / 输出预留 | 66099 / 49152 | 34897 / 24576 |

已知总输入增加 4690（10.52%），本轮没有证明实际输入或总费用下降。更准确的选材价格使必需证据不再被误排除，实际请求也相应携带更多证据。cached 的差异没有隔离时间、路由和暖缓存因素，不作为缓存因果或账单收益。

旧摘要实际保留历史 2→4 及其余策略语义，在两臂 phase2/3 以真实原 ID/正文进入 User wire；后续实际摘要区分后来 TWO 与历史 FOUR。第一个真实维护 source 只含两条助手策略 JSON 与显式历史审计 Pin，卡保留 `covers 3 of 5` 标记；两份大型 User 原文超出本次摘要 source 预算，未由该摘要完整读取，其保留另由 Task、required ID 和 artifact 验证。全部策略元组检查通过；不是仅检查 retry 数。原文 SHA、字节、来源身份、撤销集合与两次恢复分别核验。撤销后仍被显式要求的历史 Context roots 没有活跃 User 见证时回退原文，可能继续含重复审计正文；没有为去重丢失原证据。

窗口上限预先冻结为 64 转发、1M input、262144 output、总重试 20/单请求 10、3600 秒；实际 25 转发、22 个成功逻辑请求、3 次 unknown 后恢复重试。中转 closed、active0，unknown 输入 100996/输出 73728 保留，不退款或自动重放。旧 TB160 unknown 20599/24576 及更早预留保持。普通 final/进程 exit0 不等于 OperatorClosureOnly 持久完成；两任务保持 Active。没有自动付费后继。

## 下一次长流程的具体时机

本轮默认 Simple 的验收封存后，应直接进入下一次完整复杂题的启动准备，不再等待另一轮微型优化。最早为紧接的下一个执行窗口。原 `live-database-cutover` 最近完整 TB131 仍是 reward0、2/18；本轮小 JSON 轨迹不能替代它的业务成绩或同版本读取重复率。

已实现独立 `next_long_profile.py` 和四项免费测试，生成配置及真实 relay→自建 loopback fixture 的 HTTP 捕获，锁定 6.1-sol/high/default/8317，拒绝旧模型及 Fast/priority/auto，保留原题、裁判、权限模板与预算。供应商0、paid identity0、Native 执行0。正式旧 host/preflight 仍绑定旧 runner；下一步仅收口新 profile 的入口/host hash/expected_policy 绑定、真实 Native→fixture 和原题镜像/ABI/新鲜环境免费预检。

建议下一完整窗沿原上限：400 决策、460 转发、16M 输入（含 unknown 预留）、3276800 输出、Agent 8 小时/宿主 9 小时，仅一窗、无自动后继。它是待明确启动的具体范围，本轮没有自动扩大有界付费授权。原长窗为 luna/max，模型变化必须作为比较混杂因素记录。

证据入口：[TB161](../../experiment-evidence/tb161-simple-selection-20261025/)、[独立审计](../../experiment-evidence/tb161-simple-selection-20261025/audit_probe.py)、[下一长窗配置](../../experiment-evidence/tb161-simple-selection-20261025/next-long-launch-profile.json)、[准入计划](../../experiment-evidence/tb161-simple-selection-20261025/next-long-task-readiness.md)。
