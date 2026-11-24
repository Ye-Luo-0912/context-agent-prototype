# TB158：复杂修订、撤销与恢复可靠性

本轮修复三条已复现的主路径，并补齐相关提交并发与停止错误处理。两组各十二阶段的真实任务均通过，输入 135,647→129,173 token（-4.77%），48 次转发全部结算，无重试或新增 unknown。没有将小样本、缓存计量或免费机制测试当作通用长程质量和账单收益证明。

## 已确认故障及修复

### 首条聊天要求经 Task origin 重新进入 System

首次普通聊天隐式创建 Task 时，整条正文还会被规范化为 `original_goal`；原 Prompt 再把它置于 System 的 TASK ORIGIN。显式撤销/替换只改变来源集合，因此旧要求仍可从原始目标投影出现。既有测试先设置中性 Focus，未覆盖此入口。实际红回归确认初始正文出现两份。

[Prompt](../../crates/agent-runtime/src/prompt.rs) 现在将目的原文作为独立 User 目的投影，说明旧对话是历史证据，不重新发布已撤销要求。原目的仍有作用，直到用户在适用范围内修订；TaskManager 的目标、修订和审批权威没有被模型或投影器改写。当前或实际保留的 prior User 来源与目的逐字节相等时共享正文；不按前缀或语义相似猜同源。选择前预算和最终分层计量均计入实际 User 目的投影。

显式编辑后，选中 Context 中的旧 UserMessage 和派生摘要保留原文、引用、pinned/PromptRequired 边界，并标明“历史证据，本身不是当前指令；不能恢复已撤销要求，也不默认撤销未知 legacy 要求”。没有通过删审计证据来减少输入。静态系统基础断点仍固定在前导 System 策略，User 目的属于准确绑定的扩展前缀。

### 显式撤销后不能直接继续，替换缺少默认持久化收口

原 forget 只增加 `DirectiveApplied` checkpoint 债务后返回成功，紧接 `continue_active_task()` 会报未捕获债务。旧测试先手动 checkpoint，掩盖了这一触发。真实 Context 测试同时发现默认 API 模式下 replace 没有自动落盘确认。

[命令接线](../../crates/agent-runtime/src/actor/commands.rs)、[维护通道](../../crates/agent-runtime/src/actor/maintenance.rs) 与原安全点共同完成收口：有 store 的管理变更在实际 atomic-write/CheckpointDurable 后回复；默认模式的显式 replace 也沿既有 DirectiveAdmission 路径先持久化再启动模型。已有 idle GC/capture owner 会先完成，后续管理变更不覆盖它。

无 store 的内存管理不创建无法履行的债务，也不制造 durable 事实。维护或写入失败时，修改可能已应用于内存；保留真实债务、错误及继续栅栏，不假装回滚或允许自动重放。

复审又实际复现并修复两个边界：idle 管理 checkpoint 提交期间，普通聊天和 steer 现在会在接纳/ingest 前明确拒绝并记录 Rejected；有活动 turn 的原排队行为保留。shutdown 超时对直接管理 owner、附着在既有 GC owner 上的等待方均返回 typed RecoveryRequired，代替丢失 reply 造成的 Internal，且不清债。

### 恢复后管理 CAS 版本号重复使用

原管理视图使用 execution directive revision。A→B 保存 r2，再 C 得旧视图 r3；恢复 r2 后 D 又变 r3，旧视图可错误替换不同分支。原行为红测试已获得实际接受旧编辑的失败证据。

[TaskDirectiveHistory](../../crates/agent-runtime/src/directive_history.rs) 现在单独持久化管理 revision；Actor 在 live restore 保留其高水位，拒绝旧视图的 replace/forget。验证事实所用 `ExecutionState.directive_revision` 及对应事件语义不改。旧 checkpoint 缺字段时默认 0；管理计数耗尽时拒绝，不饱和复用。恢复 ACK 债务安装移到版本预检及 Core generation 栅栏成功之后，避免预检失败先改恢复债务。

## 免费验证与覆盖

完整读取本轮修改的 Prompt、显式管理、恢复及安全点路径、新增回归；大型 RuntimeActor/Task/Context 与缓存测试按直接调用关系定向读取。这不是全仓逐行审查或远端全量 CI。

| 已执行范围 | 结果 |
| --- | --- |
| 原行为红 | 隐式目的双份；forget 后继续被 debt 拦截；旧 CAS 被恢复分支接受；提交期间新聊天获准；shutdown 丢回复，均有原始失败日志 |
| Runtime 库 | 分阶段 Windows 663 / 最终 Linux 665 通过，各 1 项既有忽略 |
| Windows Actor / Instance / Turn | 102 / 31 / 196 通过，Turn 1 项既有忽略；包含既有千轮 GC/恢复序列 |
| 最新定向切片 | 12 项通过：真实 Context、目的来源、自动管理落盘、失败与并发边界；CAS 独立 3 项通过 |
| 管理持久化 | 正例覆盖 durable admission 关闭/开启及无 store；真实自动 artifact 冷恢复；维护失败、真实 atomic-store 写失败、慢维护查询响应、旧 GC owner 顺序、停止超时 |
| Context 编辑组合 | 实际 scripted distill 产生含旧原文的 Summary；PromptRequired 保留原文与摘要；forget→直接继续→GC→两次冷恢复及 replace 均通过，不使用手动 checkpoint 遮蔽债务 |
| Compose / 缓存恢复 | 分阶段库 57、adaptive 1、routing 3、生产序列 6、恢复 2 通过 |
| Conformance / 静态 | 35 项；最终 Runtime/Compose/TUI 全目标 Clippy `-D warnings`、全工作区 all-targets check、fmt、文档检查通过 |

变更 User 目的前缀后，缓存测试对“空 evidence 只有 System B0”的旧固定假设需要更新。最终仍逐项验证 System 基础断点、User 目的端点、完整 evidence 和协议之外不缓存，以及工具/正文/费用结算不变量；没有放宽正式预算或移除完整性检查。每条执行命令保留退出码、独立 stdout/stderr 和源码摘要；中间编译、断言与预检错误均单独保留。

## 十二阶段真实对照

两个新 Task 从首次普通聊天隐式创建，分别运行精确原源码和候选二进制。模型/端点沿用 `gpt-6.1-sol`、high、default、`http://127.0.0.1:8317/v1`；四十八个实际出向正文逐次断言，无倍速、warmup、人工修文件或裁判反馈注入。

轨迹包括：复合来源同时更改全局 retry、east canary 与 locale；west 的局部例外；只撤销复合来源的一条子句；保留局部例外的同义全局修订；epoch A 的临时 debug 许可在 B 自动到期；拒绝草稿引文；局部撤销并修改 locale；第 9 阶段完整重发第 1 阶段同一原文；之后再次只撤销其中 canary 子句。每阶段只允许一次指定文件写入，独立固定预期不从提示做 NLP 推导。

每组十一条普通输入后，最后阶段使用真正的 `--resume --continue`，没有新 prompt/Dialogue。独立审计确认 current 来源沿用阶段 10，prior、管理与执行 revision 都不变。第 9 阶段的原文重申正确移除阶段 1 的旧身份，在阶段 10/11 保留阶段 9 的新身份。每组十一轮跨进程恢复，共二十二轮。

| 指标 | 修复前 | 候选 |
| --- | ---: | ---: |
| 严格业务后像通过 | 12/12 | 12/12 |
| 模型成功响应 / 转发 | 24 / 24 | 24 / 24 |
| 输入 token | 135,647 | 129,173 |
| cached input token | 19,584 | 26,112 |
| 初始目的正文总副本 | 48 | 24 |
| 其中 System 副本 | 24 | 0 |
| 工具调用 / 额外调用 | 12 / 0 | 12 / 0 |
| 重试 / unknown | 0 / 0 | 0 / 0 |

原始 User 来源持续保留；消除的是额外的 Task origin 副本。已知输入减少 **6,474 token（4.77%）**，缓存输入多 6,528 是观测值，不能用一个轨迹证明稳定缓存因果或账单收益。两组均业务通过；本次真实任务提供回归与输入开销证据，不把免费复现的机制故障冒充原任务质量失败。

全窗上限 56 转发 / 1M 输入 / 262,144 输出，单请求重试 10、总重试 20。实际 48 次全部结算，输入 264,820 / 输出 5,285 / cached 45,696，0 新未知预留；账本关闭、active=0。旧 unknown 和全部旧封存保留，无自动付费后继。

独立离线审计最终 [3,411 项检查全部通过](../../experiment-evidence/tb158-complex-revisions-20261025/paid-audit-final-v2.json)：HTTP SHA、配置、角色、原文/ID/顺序、密封正文 SHA、类型、字节后像、继续依据和 98 条账本链均对齐。每组阶段 0 原始 checkpoint envelope 已按保留策略正常清理，其余各十一份仍可重新验证；24 阶段的记录 basis 和所有密封用户正文都核对，未声称二十四份原始 envelope 全部留存。初版审计对“durable 结算时刻”和 relay finally 时刻错误要求相等，已改为分别核对身份和先后关系；旧失败报告保留，原账本未改。

冻结 [计划](../../experiment-evidence/tb158-complex-revisions-20261025/paid-live/plan.json)、[账本审计](../../experiment-evidence/tb158-complex-revisions-20261025/paid-live/ledger-audit.json) 与全部原件均在本轮 evidence 目录。付费只覆盖复杂普通聊天和跨进程继续；显式管理 API、checkpoint 失败、并发和停止则由免费真实 Runtime 行为回归覆盖。

## 交付与限制

源码基线 743，最终 747 文件；15 个已有文件改变、4 个新增测试、728 个原字节保持。最终/付费源清单相同：`b16b863bb7a08ca721ebc257ffd28ab70577f00441c84f1e8c75968edd3a044c`。候选 ELF：`fe7e6c5b4978e6c6ea0b807b863aa2c102ce2558acaa47be94bc65be70a44156`。共享改动保留，没有暂存、提交或 tag。

管理高水位保护的是同进程 live restore 的旧视图；主动恢复旧 checkpoint 仍按既有快照语义恢复来源内容，不能被描述成全局撤销墓碑。冷启动需读取新视图。保留容量仍为 32 条 prior / 1 MiB；语义歧义、任意跨供应商迁移和超容量没有被本次小样本证明。历史证据的可读性与当前有效要求继续区分，不能为了输入减少丢掉必要证据或将旧终态复活。
