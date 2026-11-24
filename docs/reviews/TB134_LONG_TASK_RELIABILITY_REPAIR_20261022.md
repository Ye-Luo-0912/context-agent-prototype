# 通用长程执行、上下文与恢复修复（TB133 / TB134）

日期：2026-10-22。当前用户要求优先开发 agent 本体，减少无效重复、上下文开销并保持准确性；已授权使用现有本地中转额度。此轮为共享工作树中的定向实现与开发验证，未提交 Git、未运行原题原裁判复测，历史窗口与 unknown 账本保持。

## 已接入生产的变化

| 实际问题 | 最终行为 | 代码 |
| --- | --- | --- |
| 最近保留的多个 fs.read 回执反复携带相同正文 | 同一请求内，完整且路径、版本、范围、正文完全一致的 native 读取只保留首份正文；其他回执带源 call id。选尾后重建引用，原始回执不改。失败、未知副作用、变更、截断或身份不充分时保守保留正文。 | [消息渲染](../../crates/agent-contracts/src/model.rs)、[精确正文投影](../../crates/agent-contracts/src/model_read_projection.rs) |
| 普通工作中的重复观察没有独立的简短提示 | 最多观察最近 24 个结果；三次额外重复后给出可丢弃的 User 层提示。新证据、写入、未知结果、poll 等退役提示；不自动跳过工具、不推断 PASS、不增设任务权威。 | [近期观察](../../crates/agent-runtime/src/recent_work.rs)、[既有 1024 字符反馈槽](../../crates/agent-runtime/src/prompt.rs) |
| task.manage 的 runtime_target 公开普通字符串，执行要求 UUID | 同时接受 32 位与标准 36 位 UUID；非法值执行前拒绝并给精确字段路径。合并重复说明以保留原工具表预算。 | [task.manage](../../crates/tool-runtime/src/tools/task_manage.rs) |
| 已结束回合只因曾有审批拒绝便跳过最终快照 | 按 Runtime 终态与完整性决定保留 checkpoint；拒绝与 exit 3 继续保留。超时、中断、丢事件、恢复围栏、提交失败或 Actor 停止不冒充可保留终态。 | [宿主保留条件及回归](../../crates/agent-tui/src/cli.rs) |

整体相对 TB131 的 707 项源清单：4 项既有文件变更，703 项原文件不变，新增 4 项源码/测试，当前冻结 711 项。没有更换 ContextEngine、添加第二任务调度器或改变 Core 授权/副作用权威。

## 免费验证与实际覆盖

48 次真实 builtin/Core 工具操作、49 轮脚本模型请求覆盖长序列、修改、尾部淘汰、精确来源和原回执保留。相同保留窗口的读取正文从 **1,485,528** 字节降到 **357,704** 字节（**75.92%**），209 次引用均指向同请求中的完整正文；所有工具操作照常执行。另有 100 次读取的不同保留尾窗口、序列化恢复及未知副作用边界用例。这是确定性体积结果，不是供应商费用结果。

| 验证 | Windows | Linux |
| --- | --- | --- |
| Contracts 单元/集成/文档测试 | 232 通过 | 232 通过 |
| Runtime lib | 622 通过、1 忽略 | 624 通过、1 忽略 |
| 定向 Runtime 集成 | 29 通过 | 28 通过（少运行一个 schema-repair 用例） |
| task.manage / 工具 registry | 8 + 34 通过 | 8 + 34 复验通过；首次 registry 33 通过、1 失败保留 |
| Provider / Compose 权威通道 / Conformance | 201 / 5 / 8 通过 | 本轮未重复运行这些组 |
| 本次宿主 CLI 回归 | 36 通过 | 36 通过 |
| 实际二进制启动、在途恢复、传输失败快照 | 12 通过 | 12 通过 |

Windows 对受影响库和 agent-tui 执行 Clippy `-D warnings`；所改 Rust 文件格式检查通过。首次 schema 增加导致工具表预留不足的失败已用说明去重修正；原失败日志保留。Linux 进程树清理测试首次超时，单独运行及带 init 的 registry 全组通过；没有初次存活 PID 的状态，根因仍未确定，不能抹去该失败或宣称全仓 CI 完全绿色。

真实新 ELF 的 localhost 合成验证：UUID 错误后同 Native 修正共 3 请求；审批拒绝后的完整快照、相同 Task 跨 Native 恢复、原拒绝继续有效及不重放旧操作共 7 请求。供应商调用均为 0。正常保留与硬超时/取消/Actor 失败分别检查。

审查覆盖：完整读取两个新增生产投影模块、本次新增回归与 task.manage 生产实现；局部读取消息渲染、反馈预算、Core 配置、宿主 Drain/保留/退出调用链、相关契约及既有测试。没有完成全仓逐文件审查。

## 现有 8317 中转的真实开发验证

固定 gpt-6-luna、Responses、max、priority 请求，沿用现有中转配置。每个开发窗口有独立 identity、有限轮数/转发/token/时间额度、持久准入/结算账本，unknown 不退款。模型仅见合成项目；独立评测与账本在工作区外，运行中无人工补丁或评测反馈注入。

**TB133：从不完整的 ledger.py 完成开发。** 24 决策、35 工具，独立功能 **34/34**、CLI 输出、报告、输入保留及错误不覆盖输出均通过。出现 7 个工具失败：参数/工具使用错误、范围外 README 写入拒绝及候选测试失败；有跨编辑工具重复尝试拒绝路径。README 未授写入，初始“完成 README 要求”的表述也有歧义，因此不能把所有拒绝成本归为单一 Runtime 缺陷。最终 Native exit 3、Task awaiting_operator_review、checkpoint_saved=false；第二阶段未启动。此结果暴露并复现了随后修复的宿主保留缺口，旧结果未改写。

TB133 已知输入 **576,004**（含 cached **11,520**），输出 **36,181**；24 准入/24 终态，重试 0、unknown 0。精确额外重复 1，同版本同范围读取额外重复 0；新正文引用和近期重复提示均 0 命中。

**TB134：在修复后的新 ELF 上验证真实接续。** 新 Task 以 TB133 已验证的 v1 交付为起点，未恢复 TB133 旧状态。第一阶段只读审阅，基线文件 SHA 不变，34/34 复核通过；第二阶段从同一 Task 的 checkpoint 冷恢复，读取新 v2 需求/数据，扩展 signed adjust/void 并保住 v1 行为，**39/39** 独立检查及 CLI/报告/输入保护通过。Task 为 `0c0819e7-f25b-4e9c-8284-79290389ad15`；两阶段均实际退出、事件 drain 完整且有有效最终 checkpoint，普通 final 仍为 awaiting_operator_review，未虚称持久任务已完成。

TB134 两阶段决策 **6 + 24**，工具 **12 + 33**；gateway **30**，relay 重试 **0**；已知输入 **673,120**（cached **19,712**），输出 **42,753**；unknown **0**，其保留输入/输出 **0/0**。新正文引用实际命中 **0**，近期重复提示命中 **0**。详见请求与阶段原件，未把模型决策、relay 重试、CLI 内部尝试或供应商发票混算。

两个窗口的 gateway EXE/config/GUI 配置 SHA 与进程起止一致：TB133=True，TB134=True。这些开发任务没有原版本对照臂；不能据此计算真实 token/费用净节省或声称缓存因果。relay 默认价格只是未验证诊断值，不是发票。没有触发真实供应商 quota 暂停恢复；本次是分钟级任务和冷 checkpoint 接续，不是多小时任意任务成功证明。

## 剩余问题与证据

模型仍会偶发选错工具、超出已公布列表限制，并可能在权限拒绝后换工具再次尝试。当前投影/提示与恢复修复提高了信息与生命周期的可靠性，尚未证明消除了语义停滞。权限拒绝继续由 Core 处理。下一步应以这些实际失败的等价意图为对象评估反馈精度，避免仅靠更长预算掩盖重复。

TB132 的原评测宿主 frozen import 与 Windows 启动封存凭据两项问题未在本切片修复；本次独立开发 harness 显式加载冻结 relay 并验证实际 import 路径/字节，不能替代对原启动器的修复。旧 TB131 及更早成绩、unknown、原件和历史缺口保持。

- [完整机器审计](../../experiment-evidence/tb134-settled-refusal-checkpoint-20261022/FINAL_DEVELOPMENT_AUDIT.json)
- [TB133 真实验证](../../experiment-evidence/tb133-long-task-efficiency-20261022/live-validation-summary.json)
- [TB134 真实接续](../../experiment-evidence/tb134-settled-refusal-checkpoint-20261022/live-validation-summary.json)
- [新 Native 拒绝/恢复证明](../../experiment-evidence/tb134-settled-refusal-checkpoint-20261022/native-proof/summary.json)
- [TB133 177 项封存](../../experiment-evidence/tb133-long-task-efficiency-20261022/closed-evidence-manifest.json)
- [最终源清单](../../experiment-evidence/tb134-settled-refusal-checkpoint-20261022/source-after.json)

所有新证据、ELF、源码 ZIP 与捕获均在 target 外。target 只作为可重建编译缓存。本轮结束后不创建付费后继或自动监督。
