# TB72 测评后问题诊断与恢复反馈优化

2026-10-05，用户选定“看一下遇到的问题，并优化”。本片只对已结束的 TB72 原证据做诊断，并改进 agent 通用恢复反馈；没有新供应商调用、原任务恢复或裁判/候选修改。开始核对 main/HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`、既有 dirty 工作树与 CURRENT/NEXT；原有未提交改动保持，未暂存或提交。

原 TB72 仍为 reward0，18项13通过5失败。这里的离线改动不改写原成绩，也不能建立真实模型质量或降本验收。

## 实际诊断

| 问题 | 原证据与判断 | 本片处理 |
| --- | --- | --- |
| Stage B 多项 API 写入500 | PostgreSQL verifier日志直接记录users_pkey63次、products_pkey60次、orders_pkey1次冲突；对应生成ID从1到63、1到60及1。候选INSERT采用默认生成ID，支持“默认ID生成状态与迁移数据未对齐”的判断 | 记录共同失败原因；末迁移会话仍running、agent未报告完成即被上游错误停止，不把中途结果误称终态漏验；未人工补序列或改候选 |
| 上游流失败停止 | 第238次HTTP200 SSE error/EOF，无completed/usage，code/message分类other_or_absent、已保留hash。237次已报告，末次unknown预约142094 input/24576 output | 继续保持non-retryable unknown围栏，不能从hash猜错误正文或扩大重试资格 |
| 重复无仓库检查 | 同Task git.status共9次、参数相同，每次实际发现repository_unavailable；最终checkpoint累计attempts9，说明计数没有被交错读/GC丢失 | 工具已建议替代文件工具；发现Runtime停滞文字仍要求修复未解决条件再重跑同一检查，恢复JSON还把它列作优先unresolved condition。本片消除该反馈矛盾 |
| 长任务空输出poll | 前片已按71次空输出running观察将可选等待30→120秒 | 保留该改动，并纳入本片重建的日常CLI；不重复算成本节省或付费模型成绩 |

读取范围：完整读取本片直接改动的delivery/stall/recovery投影、相关执行状态测试和Git真实集成夹具；Git叶工具、provider诊断/重试与原候选config/db/main INSERT为局部读取。原pg日志按ERROR/DETAIL分类读取，API日志已读；未完整审阅整个候选程序，未运行原应用或原裁判。主键生成状态未对齐的判断是日志与候选SQL的静态推导；不是通过恢复数据库独立复现。恢复提示可能促使重复，但单窗不能证明它是9次重复的唯一原因。

## 实现与权威边界

`crates/agent-runtime/src/execution/state.rs` 的恢复JSON把可信Git缺仓库观察投影为 `unavailable_prerequisites`，与需处理的普通失败条件分开；仍共用原两行预算、按重复次数与近期顺序选择，携带有界operation identity、attempts、环境改变后才重查及文件工具替代建议。该前提不自动增加任务要求。停滞文字改为选择与当前任务相关的条件，对缺失前提采用对应处理，避免仅为了清理advisory重查未改变的缺失条件。

这只是由现有ExecutionState派生的提示数据，没有新增状态或Checkpoint格式。failed_commands、attempt计数、精确成功才算恢复、Core完成阻塞、审批和恢复权威均保持；不会缓存无仓库结果或禁用Git。若用户确实要求Git历史，仍需报告或修复环境，再显式重查。改用fs.read不会删除Git失败，也不授权git init。普通final仍与持久Task完成分开，未知副作用不得重放。

默认通用system仍为741 UTF-8 bytes。本片不写原题解法、数据库修复或特定题目提示，通用Runtime反馈适用于任意工作区。

## 验证

先将期望的独立前提投影写成回归，旧实现定向1项失败，证明旧JSON仍把该前提混入unresolved_conditions。修改后执行状态模块115项通过，包括两前提共用预算/小于1800bytes、纯投影不改state、交错读取仍保留attempts、序列化后保留和精确成功恢复、未知效果围栏。

Windows与Linux均执行真实Git→Core→Runtime→SimpleContext的两条集成路径：无仓库时3次失败与3次明确文件读取后可普通final，失败证据保留且不创建仓库；操作者修复环境后，只有模型明确提出同一Git检查并成功才清除该失败。另各1项OperatorClosureOnly回归通过，允许明确operator关闭Unverified但不虚构已验证。集成夹具是零供应商的确定模型，不能当付费模型自主质量证明。

| 已执行命令/范围 | 结果 |
| --- | --- |
| Linux `cargo test -p agent-runtime --lib execution::tests`，offline/locked/-j2/debug0/incremental=false | 115通过，0失败 |
| Windows `cargo test -p agent-runtime --test git_recovery_feedback --test git_optional_operator_closure -- --test-threads=1` | 3通过 |
| Linux同两集成target，offline/locked/-j2/debug0/incremental=false | 3通过 |
| Windows / Linux `cargo clippy -p agent-runtime --all-targets -- -D warnings` | 两平台exit0 |
| `cargo fmt --all --check`、`git diff --check` | 通过 |

中间修复记录保留：第一次执行模块114项中，旧“updated feedback”文字断言1项失败，恢复对应语义文字后通过；新边界测试第一次调用private helper编译失败，改用实际delivery投影入口后通过。没有放宽原安全断言或把初始失败隐藏。

日常Windows CLI已offline/locked重建成功，`target/debug/agent-tui.exe` SHA256为 `85366212a113e8ef21db6cba40748cbb8f74a3c5d9b8f2c77448e05fcec78f59`，357,852,505bytes；`--help` exit0、stdout2110bytes、stderr0。它包含本片反馈与前片120秒等待，默认system保持741bytes。旧Windows程序SHA46d355…的保留副本已再次核对；TB72原Linux ELF、manifest、grade/provider/private capture保持。编译与help检查没有模型生成，不等于新付费质量窗。

原取证hash复核、完整验证命令、诊断数据和CLI构建记录在[配套JSON](TB72_POSTRUN_AGENT_OPTIMIZATION_20261005.json)及 `target/tb72-postrun-agent-optimization-20261005/`。TB72监督保持PAUSED，不自动新开收费窗口；剩余限制是上游未知用量无法补齐，以及本改动尚无真实模型质量对照。
