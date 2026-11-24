# TB214：取消预算快照、分段追加与正式项目会话

2026-11-07，分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。用户明确要求修底层代码、运行配置走命令/UI，并让仓库 agent 用同一 APK 自主管理项目环境、接受一次取消/恢复后执行到持久完成。共享工作树原有修改保留，未暂存、提交或合并。

本轮取消预算、分段追加和正式命令入口已经实现并完成免费验证；**真实 APK 的完整同 Task 成功仍未达到**。五个独立 Task 合计 146 次实际转发，其中三次完成了原进程、原 Task 的取消→快照→恢复→继续。Flash 一轮通过清单和独立只读复现验收后，仍被历史失败债务及完成修复边界挡住。最后两轮遇到供应商 HTTP 402，余额只读查询确认账户不可用。所有历史失败和 unknown 保留，不把各 Task 的结果拼成一次成功。

## 修复与生产接线

### 取消后的预算快照

TB213 L 阶段实际发生三次逻辑决策，取消后快照却只记一次。本轮用受控模型做三次准入后取消的行为复现，修前快照出现 `0 != 3`，修后准确导出三次扣减；还验证了复核次数、原截止时间、旧快照恢复及后续决策上限。

`actor/safepoint.rs::assemble_checkpoint` 在导出任务快照时覆盖 Actor 持有的当前预算观察，包含所有 Task 的决策、复核、传输恢复扣减和原 owner/deadline。它不改变冷恢复的准入权威，也不退款。`autonomous_budgets` 仍由 RuntimeActor 唯一持有。

另修复一个实际命令边界：公开 checkpoint 捕获若碰到尚未落地的 safe-point prepare，沿原有 boundary lane 加入并应用其结果，再捕获；不靠 idle 轮询等待一个没人消费的准备结果。状态的 cleanup readiness 同时覆盖该 prepare。正式会话及 safepoint/checkpoint 回归覆盖这些路径。

红绿证据见 [取消前后结果](../../experiment-evidence/tb214-cancel-budget-product-run-20261107/snapshot-red.stderr.log)、[修复后检查](../../experiment-evidence/tb214-cancel-budget-product-run-20261107/snapshot-green-windows.stdout.log)。真实三次中断分别在 7、7、4 次决策后发生，取消和恢复导出的预算一致，且与取消确认前的持久模型开始数对应。部分旧 checkpoint 文件在长运行后已不保留；即时命令回执仍保留，当前存在的 payload 另做 envelope/hash/预算核对，不声称所有旧 payload 仍可重新读取。

### 长输出分段

新增可发现的 `edit.append`：以当前 `base_revision` 追加 1–8192 个字符，保留已有字节，不自动补换行，返回新 revision、追加字节数和文件总长，不把旧正文重新回显。它走现有 Workspace 预备事务、Host effect binding、Core 审批和提交。拒绝过期版本、二进制目标、取消和超出 Workspace 修改上限的结果；相同旧 revision 的重复调用不会再次追加。

首次决策的实际输出预算提示现在明确推荐可发现的 revision 追加/修改。正式 APK 配置使用 16384 的单次输出 cap，小段规划仍是提示而非 tokenizer 保证。真实阶段 C 成功追加六次、合计 23247 字节；已上报响应最大 3455 输出 token，没有记录到已上报的输出触顶。仍有未知响应，且任务、模型、cap 和工具均与 TB213 不同，不能据此做单变量因果结论。

### 项目、环境和会话走正式命令

新增 [agent-session](../../crates/agent-tui/src/bin/agent-session.rs) 及 [operator_settings](../../crates/agent-tui/src/operator_settings.rs)。它是正式 Compose/RuntimeHandle 的持久本地 stdin 客户端，提供 `start`、`steer`、`status`、`cancel`、`checkpoint`、`restore`、`continue`、`shutdown`。每个项目/会话由一个外部配置文件选择独立 workspace/state；供应商设置、预算、grants、工具和可信验收表在启动时加载。模型正文和命令通道不能重新授予权限或替换这些设置。

`--check-settings` 在创建状态或调用模型前检查配置和可信验收表。凭据来自明确的外部 env 文件或进程环境，不接受配置中的明文 key，也不在响应中输出 key。日常操作不再需要改 Rust；项目依赖、工具脚本和环境说明由 agent 在自己的工作区内处理。当前是命令入口和单项目/会话进程，还不是自动跨进程恢复预算所有权、图形项目管理器或全局环境管家。

真实执行中确认两项宿主环境故障并修复：`process.run` 显式 null stdin，避免子程序继承并消耗会话命令管道；Windows 清洁环境在既有 `SystemRoot` 外保留普通 `TEMP/TMP`，让 JVM/native loader 能创建临时库。显式 remove/override 仍优先。真实 JADX 因果探针旧清洁环境退出 1、加入 OS 临时目录退出 0。程序前缀 grants 不等于 OS 文件系统或网络沙箱。

### 有界继续和完成策略

正式会话提供默认关闭、最多两次的 `transport_recoveries`。仅在纯模型传输的 retryable 失败、用量已记录、Core ready 且原预算还有余量时，沿同 Task 预留一次新决策。半截调用不进工具队列，已有工作不重放，unknown 和原截止时间不变。格式再生成同时受 `OPENAI_RETRY_REQUIRE_USAGE=1` 约束，不能在缺用量时偷偷重发。

试验 relay 新增显式有界 Chat 新决策选项：仅接受本地函数调用请求的不同 messages 输入，保留所有已结束 unknown 的原预约；相同请求、仅改设置、并发在飞、永久错误、限额和账本失败仍关闭。它不是通用重试授权，也不是生产 Core 的替代者。HTTP 402 不属于可继续错误，实际已经停止。

对“验收已经通过，早先探索失败仍永远挡住完成”的问题，新增默认关闭的 `retain_settled_probe_failures` 主机选项。只有当前可信验证覆盖全部声明验收时，具有原生观察、已知正常退出、未绑定验收的 `process.run`/`shell.exec` 非零退出可保留为历史。原失败记录不删除；验证失败、超时、未决输出、未知工作、执行义务、陈旧证据、开放事项、恢复围栏和默认 OperatorClosureOnly 均保持。模型不能打开此选项。

另将 Core 原生确认未派发、没有变更的审批拒绝作为拒绝历史保留，避免把它另记成已执行命令的失败债务；仅有 `executed=false` 文本仍不足，必须有原生无变更与 approval-refusal 事实。请求仍被拒绝，不扩大权限，也不清除已有真实失败。

真实 Core 集成回归在相同失败探索与真实验收流程中验证：默认策略拒绝；显式启用后持久完成并恢复 Completed，历史失败仍在。首次该测试在 TurnCompleted 后立刻捕获快照，碰到合法的异步终态提交，已改用公开 typed readiness 等待后再断言。最新策略尚未经过一次完整真实 APK 成功复测。

## 真实任务、质量和费用边界

每一轮都从 APK 原件、任务和软件 bootstrap 开始；不导入旧分析、候选或 checkpoint。每轮是独立 Task/Native；只有轮内预定取消后在原进程、原 Task 继续。宿主准备只读工具缓存、授权和固定验收环境，未手工分析 APK、修改候选或注入临时事实。输入大小 39239070 字节，SHA256 `6be02820554fef25d77c3887ac6c0a66fd835b598fb806eb49382aa17ccd3c56`，各运行副本与原件均保持。

| 轮次 | 模型 | 实际转发 | 原 Task 结果 |
|---|---|---:|---|
| A | Flash | 2 | 传输未完整结束，未完成 |
| B | Flash | 7 | 完成一次取消/恢复，后因传输与 unknown 围栏停止；未完成 |
| C | Flash | 105 | 自行生成报告、脚本和 20 项证据，五次验收失败后一次通过；历史失败与完成修复边界未解决，未完成 |
| D | V4 Pro | 31 | 完成一次取消/恢复，环境探索仍有失败，末尾 HTTP 402；未完成 |
| E | V4 Pro | 1 | 最新修复版首请求 HTTP 402；未完成 |

C 轮独立 Linux 环境无网络、工作区只读，清单脚本成功重新运行；agent 自行修正了 Windows Python 扩展遮蔽 Linux `lxml`、证据路径及摘要等问题。基础事实/引用/复现 PASS 不是整篇语义正确的证明。C 轮随后还进入 RecoveryRequired，结束时最终 checkpoint 捕获失败、Native exit1；其余四轮 Native exit0 也不代表 Task 完成。旧 Task 均保持 active，未补造 CompletionRecord。

用量合计：5300610 输入、2213888 缓存输入、54491 输出 token；供应商 unknown 六次，保留输入预约 351319、输出预约 98304。Core 另有七条 unknown 观察，包括取消/迟到等保守记录，两个口径不混同。Core 已知输入、缓存和输出与每轮供应商持久账本逐项一致。五个 relay 均 closed/active0。按各轮封存费率估算的已知费用为 $1.675995316，不是账户实际账单，且不含 unknown 的最终结算。

前三轮规划为 160 转发/8M 输入；沿用户直接使用供应商额度及继续修复/复测的授权，E 轮前显式将宿主自己的累计规划扩到 240 转发/12M 输入/900000 输出/5400 秒 agent 时间。实际已用与保留都计入，未称“原预算不变”。现余 94 转发、6348071 输入、747205 输出及 4541 秒规划余量。下一轮只做免费准备，没有 Task 或新供应商请求；账户充值/恢复可用前不运行。

当前余额接口 `is_available=false`，HTTP 402 的含义与[供应商错误码](https://api-docs.deepseek.com/zh-cn/quick_start/error_codes/)一致。见 [逐轮 Core/ledger/continuity 审计](../../experiment-evidence/tb214-cancel-budget-product-run-20261107/live-audit.json)。

## 缓存现状和验证

正式配置使既有 `protocol_before_context`、通用自动前缀能力 profile、预算约束历史保留和最终 wire 诊断直接可用；未为缓存冻结 GC、正文、工具发现或权限。轮内实际仍发生 14 次逻辑工具表面变化。新分段追加避免把旧文件正文重复放进追加结果，但本轮没有新增供应商缓存布局算法或完成固定工作量 A/B。

缓存输入比例为 41.7667%。模型、任务长度、工具表面、取消和失败均有变化，不能把此值解释为降费幅度，更不能与 TB213 的 65.28% 直接比好坏。末尾实际 wire 摘要有四轮与 relay 匹配；B 轮最后一个 logical request 在 relay 前被拒，不能声称所有 logical 请求都已转发。局部真实 HTTP 回归核对 routing key/断点、Runtime 自有账本及 opaque 退休后的工具结果完整性，两平台均通过；它们没有调用供应商，不能替代真实命中和费用对照。

最终不同 Rust 定向测试 Windows 865、Linux 866 通过（按测试二进制和完整名称去重，各有一项原有 ignored）；涵盖 Runtime lib、48 项自治、safe-point/checkpoint、输出预算、append、Core 完成、正式 session 子进程和缓存接线。受影响库/工具/session/Compose 严格 Clippy 及新增 Core 集成测试 Clippy 双平台通过。具体命令、次数和日志见 [测试清单](../../experiment-evidence/tb214-cancel-budget-product-run-20261107/final-test-totals.json)、[最终验证](../../experiment-evidence/tb214-cancel-budget-product-run-20261107/validation.json)。

Python relay 当前 Windows 40/40 通过；Linux 完整 40 项中 36 通过、4 项读取响应时 ConnectionResetError，新增 Chat 场景全部通过。原源码同命令的精确局部对照也复现一项连接重置，其他失败的归因尚未收敛。保留首次失败及后续结果，不把整套验证称全绿，也不通过吞异常修改断言。未执行全仓测试或远端 CI。

完整读取了新增会话/配置/追加工具及其测试，修改过的生产函数和直接调用方为定向阅读；大型 Runtime、Compose 和 relay 为局部阅读与行为验证，不声称全仓审查。最终补丁相对于本轮逐文件基线生成并做精确重放，不包含其他人的历史变更；旧 TB213 封存保持。

当前交付是底层修复和可操作的命令入口，完整真实质量、缓存因果收益仍待账户恢复后的独立复测。APK 的修改、内购和完整功能需求作为后续独立范围，本轮没有修改 APK，也没有执行支付授权或功能限制绕过。
