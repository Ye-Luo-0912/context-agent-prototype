# E3：验证观察、实际调用与最终状态生命周期

2026-10-15，用户“继续”推进既有工程化 E3。本片完成生产接线和本地supplier0验收；14个Rust文件变化。main / HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027` 和继承的未提交改动保持，没有新付费窗或远端CI/提交证明。

## 具体修复

旧检查可以在后续导入/重启等不透明操作后仍无待复核缺口；session poll保留原源码，却没有稳定保留中途状态变化对验证的影响。新代码把调用身份和观察有效期分开保存。

Native process.run/session 从已有Core effect上下文复制不可变的 ToolOperationIdentity，包括Task/Run/operation/call、generation与完整参数SHA，并记录宿主解析的程序/cwd及截断状态。session poll/stop继承原启动身份，不用PID、标签或当前源码重新识别。字段有界、旧格式缺失unknown；不受信producer清洗会剥离整个native事实。解析的启动程序是宿主观察，不证明shell后代真正加载的文件、远端服务身份、外部DB或部署用户。

每个检查的basis记录出生world与首次失效原因。既有受信资源足迹中匹配该检查关联路径/已观察版本的写入标为source_changed，无关已知文件写入不失效该检查；不透明可能变更标为opaque_state_change，不推断具体改坏了什么。原session自身poll/stop依据原启动关联处理，其他操作造成的失效会持续保留。只有新调用的自然结束、有效正向delivery自报及原失败/target关联条件都满足，才可更新原未解决观察；中途失效的旧session成功不清原失败。它仍只是子断言，不能产生Host/Core PASS。

显式 Runtime restore 无法倒退外部文件/进程/DB状态，所以保留原件、启动身份和计数，给可恢复任务的观察标restored_runtime；已完成任务不被复活或改为待运行。通用TaskManager事务回滚本身不增加这条恢复规则。旧checkpoint缺basis保持basis_unknown；新字段及world/字符串边界照常校验。

这些状态只改变模型看到的待复核关系和有界观察保留，不新增任务调度器、自动执行或Core完成阻塞项。外部未被观察的变更仍unknown；不透明变更保守待复核不等于已观测业务失败。

## 实际生产位置

| 位置 | 职责 |
| --- | --- |
| [execution_facts.rs](../../../crates/agent-contracts/src/execution_facts.rs:65) | 有界宿主启动身份，native事实传递与清洗边界 |
| [validation.rs契约](../../../crates/agent-contracts/src/validation.rs)／[公共观察](../../../crates/agent-contracts/src/context.rs) | 观察basis/失效类型、旧格式unknown |
| [process.rs](../../../crates/tool-runtime/src/tools/process.rs:1421)／[session.rs](../../../crates/tool-runtime/src/tools/session.rs) | 真实启动身份与session原身份继承 |
| [观察关联](../../../crates/agent-runtime/src/execution/validation.rs:37)／[freshness.rs](../../../crates/agent-runtime/src/execution/freshness.rs) | 状态足迹失效、原失败和原session关联 |
| [恢复](../../../crates/agent-runtime/src/actor/restore.rs)／[task.rs](../../../crates/agent-runtime/src/task.rs)／[state.rs](../../../crates/agent-runtime/src/execution/state.rs) | 恢复失效及有界checkpoint校验 |
| [prompt.rs](../../../crates/agent-runtime/src/prompt.rs:2568) | state_changed/basis_unknown和已计价宿主详情 |
| [Native行为回归](../../../crates/agent-tui/tests/native_fact_channel.rs:1117) | 最终消费者、窗口压力、身份/参数SHA及公共恢复 |

节点摘要保留state_changed/basis_unknown等状态；CHECK LIFETIME / HOST INVOCATION详情共用原1536字符检查块，空间不够标lifetime_details_omitted。显示操作ID及有范围的程序/cwd导航，完整Task/Run/operation/参数SHA在类型化状态/原事实保留；显示缩略不能用作授权身份。原2048字符进展、Core参数修复、真实session_id/原启动操作区分和原生时间窗保持。实际打包前计价，未扩大任何prompt或工具schema额度。

## 本地真实消费者链

新增Native用例23份种子HTTP、2份恢复HTTP，全部本地模拟供应商：

1. 初始stage文件为pre，真实进程核旧状态后报告正向结果；随后启动一个旧session。
2. 另一个真实进程完成stage导入到final。旧session随后自然exit0并报告正向，实际后继HTTP仍将它显示为invalidated/opaque_state_change。
3. 新进程经最终文件消费者入口检查final，写result.txt、读回核对后才输出正向报告；另由fs.read和宿主读取核对实际delivery-write内容。原stage关联文件也重读，后续无关读取不清除或伪造结果。
4. 实际checkpoint核Task、原始call、完整参数SHA、解析程序/cwd及新basis；普通final没有提交Task完成。
5. 公共--resume保持同Task，新运行将旧观察标restored_runtime/state_changed，原证据仍在。启动对象与声明target分开，external_target继续unmeasured。

本片还有后续不透明操作使旧正向结果待复核、相关/无关已知写入、跨checkpoint/旧basis_unknown、失效旧session不能清原失败，以及native身份边界/不受信producer剥离的回归。这里证明真实文件入口和本地接线，不是付费模型自主完成DB迁移或原裁判业务通过。

| 最终检查 | Windows | Linux |
| --- | --- | --- |
| Contracts / Core | 215 / 163通过 | 215 / 163通过 |
| Runtime库 | 541通过，1既有忽略 | 543通过，1既有忽略 |
| tool-runtime库 | 357通过，1既有忽略 | 359通过，1既有忽略 |
| Runtime回合 | 178通过，1既有忽略 | 178通过，1既有忽略 |
| Native | 14通过 | 14通过 |
| conformance | 16 / 11 / 5 / 3通过 | 16 / 11 / 5 / 3通过 |
| Clippy | contracts/runtime/tool-runtime/tui all-targets，拒绝warnings，通过 | 相同严格范围通过 |
| 格式 | workspace fmt --check通过 | 同一源格式 |

实际命令/退出码/日志SHA、524份开工源码/锁文件副本与14文件差异、最终ELF及原题镜像networknone/read-only --help ABI收据保存在本报告JSON和 [本片收据](../../../target/validation-lifecycle-engineering-20261015/delivery-receipt.json)。ABI检查没有执行新原题裁判。402旧报告/证据逐SHA保持，旧未知预约、旧FINAL、旧监督和Docker资源不改写/重放/复活/清理。

## 首轮失败和修正

红用例实际显示后续变更后delivery_followup仍None；首次恢复代码变量与资源touch测试构造器错误均保留日志。已知足迹用例揭露旧通道与native足迹入口区别，本片失效使用受信native足迹、缺失时沿用既有fallback，未改Core授权。

Windows首次消费者夹具的cmd/findstr组合exit1，原输出失败保留；独立夹具改用PowerShell真实检查/写入/读回后通过，没有手修任何旧付费候选。新增生命周期身份初放进展头部，完整Native13通过1失败，挤掉Core参数修复提示；尝试压缩后又碰到原时间窗/句柄措辞回归。最终将生命周期移入原检查图详情，保留原修复提示、时间窗、session_id规则和API/进程成功边界，原断言保持，最终双平台各14通过。所有首次日志原样保存。

## 可观察范围

本片实现的是通用调用/证据生命周期及文件消费者证明。它不会从声明target、源码SHA、解析程序、exit0或子计数推出外部DB、服务实际加载版本和连续coverage。没有受信对象测量时仍unmeasured；不透明操作可能使多个旧观察都待复核，具体对象是否真的改变需要模型/适用的受信验证器检验，不能把保守失效当实测失败。

原六节点、两来源、512字符原文观察、1536字符检查/证据块、2048字符进展和4096估算token工具面保持。Core审批/权限/effect/提交/恢复权威、默认OperatorClosureOnly和未知副作用不重放保持；无Native外部取消ACK修复、无新付费模型采用/业务/CI或因果降本结论。

下一片E4应评估生产接线/兼容/权限与恢复边界、模型实际输入和真实质量；付费复测沿用户当次明确授权的题目/裁判/环境/一窗额度另行准入，不从工程化继续自动新开。方向见 [工程化设计](../../plans/agent-task-evidence-context-20261014.md)。
