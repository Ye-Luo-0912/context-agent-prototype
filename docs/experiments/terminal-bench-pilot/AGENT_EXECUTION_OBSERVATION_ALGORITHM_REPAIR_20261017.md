# 执行观察生命周期与检索算法修复

本次沿用户“极简提示、模型自主决策，优化执行算法”的要求，修复执行事实进入 Context 时的语义和检索断点。没有增加新的行为提示、决策预算或第二个规划器；没有修改原题候选、数据库或冻结成绩。

## 已确认根因

1. `SimpleContextEngine` 仅使用 `ToolOutput.ok` 选择成功/失败观察。`process.session poll` 的 API 调用成功时，即使 Native facts 已确认子进程 exit 1，原始超时日志仍进入 `ToolObservation + Ephemeral`。成功原始工具输出的目录摘要不包含正文，非文件观察只剩 `tool_observation`，不能按错误内容找回。API 返回成功和子进程成功在 Native 边界已经分开，Context 消费者却再次把它们混为一谈。
2. 可信 Native invocation 的 call/operation 身份没有进入目录检索。正文中虽然打印了 session_origin，目录没有这些定位键。TB96 最后 100 轮 150 次 context 操作中，按两个真实失败会话 UUID 搜索均为空，随后反复 inspect/fetch 历史观察。
3. Catalog 把任何可解析为 UUID 的查询都直接当作 Context item ID，未找到就结束查询。即使补上 session/operation 导航键，裸 UUID 仍无法进入普通检索。这个类型歧义在新增回归里先失败，修正后通过。

这些缺陷可以独立复现“日志存着，却找不到关键失败”的症状。它们是比警告文字裁剪更底层的机制问题；本次不把全部 18/18→12/18 差异归因于一个局部缺陷，也不宣称 CDC 的吞吐/锁等待内部原因已隔离。

## 生产修复

- 增加统一观察分类，使用捕获的进程结果、诊断及合法子报告，区分 API 成功和执行失败。已观察的子进程失败或合法报告中的 failed 保留为 `Error + Working`，不作为成功读去加热工作集。非法报告不被解释为业务失败；未知保持未知。
- host `verify.run` 的既有同任务/同 recipe 修复生命周期增加执行结果约束：运行中、失败、输出待收取、报告 invalid/unknown 均不能据 API ok 将旧错误标为已修复。普通进程退出和子报告仍不产生 Core PASS。
- 沿现有 Context 标签/目录索引，记录有界的 Native 起始 call ID、当前观察 call ID、operation ID、tool 名与 session ID。未解析 stdout、argv 或任意生产者 metadata；显式空事实通道不从 payload 补身份，跨 Task invocation 不提供导航键。扩展标签不成为 GC 根、授权或新任务真相。
- Native session 的 start/poll/stop 都携带可选、UUID 有界的 typed `process_session_id`。旧记录缺失时为 None，不能据历史导航键推断进程仍存活。保持原 session_id 控制及 Core 审批/effect 边界。
- 显式 `context://run/<UUID>` 保持严格条目引用；目录中已有的 Context item UUID 也保持原查询语义。其他裸 UUID 可作为 session/operation 导航键进入既有索引算法，仍受 Task、kind、scope 与语义终态过滤。

模型继续决定业务算法和修复动作。Runtime 不按重复次数强迫编辑，不自动重启进程，不跳过重验证，不把迁移路由强改为 Postgres；Context GC、正文可见性和存储删除边界保持。

## 复现与验证

三条初始回归在原实现上全部失败：失败日志不可检索；运行中/失败的子进程可错误消除旧 host 错误；Native operation ID 不能定位观察。修复后通过，并扩展覆盖 session 冷存储/恢复、显式 Context ref、Task 过滤、空/外来事实、成功原始 stdout 仍不可全文检索，以及 exit0 自报告失败保留。

对 TB96 原始事件 seq6265（第297轮失败 poll）做 Context-only 离线重摄入，两臂使用相同字节，未执行其中任何命令或恢复旧任务：

| 指标 | 修前源码 | 修后源码 |
| --- | ---: | ---: |
| 按原 CDC 追赶错误查询 | 0 | 1 |
| 按 Native operation ID 查询 | 0 | 1 |
| 原始 900 秒超时正文可 fetch | 否 | 是 |
| 取回观察的分类/保留策略 | 不可定位 | Error / Working |
| 供应商调用、原题应用探针、副作用重执行 | 0 / 0 / 0 | 0 / 0 / 0 |

真实 headless Native 回归经过 Core、受批精确进程命令、真实 exit7 子进程、12次无关读取及 protocol spill，然后按真实 session 句柄搜索并 fetch 原失败正文。Windows/Linux 完整 Native 组各18项通过，`task_completed=false` 保持。

| 验证 | Windows | Linux |
| --- | --- | --- |
| contracts 库 | 221 passed | 221 passed |
| Runtime 库 | 561 passed，1 ignored | 563 passed，1 ignored |
| Context 库（最终源码整组） | 480 passed | 480 passed |
| 工具库 | 两次整组各361 passed、1 failed、1 ignored；单例对照通过 | 364 passed，1 ignored |
| Actor / Turn | 102 / 178 passed，Turn 1 ignored | 相同 |
| Native / Compose Native / conformance | 18 / 4 / 35 passed | 相同 |
| 六包 Clippy all-targets | 通过，-D warnings | 通过，-D warnings |
| workspace all-targets check | 通过 | 通过 |
| workspace fmt | 通过 | 同一工作树，未重复检查 |

Windows 初次四库组中，工具库 `session_wait_does_not_block_concurrent_stop` 触发原2秒超时（361 passed、1 failed、1 ignored）；并行检查期间的单例也超时。其余检查结束后的单例复测在原阈值内通过。工具库单独双线程整组复测中，该用例通过，但 `supervision::tests::reconcile_kills_a_recorded_leftover_and_clears_the_ledger` 的 killed 列表为空，整组仍为361 passed、1 failed、1 ignored。

随后单独编译开工前快照，在串行单例对照中两项均通过；当前源码在原工作树构建目录的串行对照也均通过。停止/回收实现和原阈值未改。此前 E4 已保存第一项失败/复测记录；本次未完全隔离整组失败原因，不能宣称 Windows 工具库或整仓 CI 全绿。旧/新快照不共享构建产物作为结论依据；第一次共享 target 的 after 结果只保留为过程记录，正式 current 对照使用原工作树 target。

初次测试辅助函数名、冷存储测试的 heap 可变接口和回放输入选择错误保留在过程记录；实际机制失败与这些测试准备错误分别记录。正式回放使用 Native exited poll，校验同一原事件 SHA。没有把源码里的超时字符串当作实际失败输出。

## 交付范围和限制

本轮改动9个Rust文件（含2个新增模块/测试文件），另513份原Rust/Cargo文件逐SHA保持；共享工作树已有改动不暂存、不提交、不覆盖。完整读取相关分类、索引分支及直接调用链，其他大模块仅局部读取；这是有定向生产接线和验证的切片，不是全仓源码审计或远端CI。

947份TB95、1,061份TB96原捕获逐SHA/字节核对，包含两轮原模型请求；两份付费ELF仍匹配原plan。旧TB95 unknown预留输入973,164、输出98,304保持。`may_restore=false`、`source_quiescence_proven=false` 不升级。

当前验收证明失败证据的分类、可达性、恢复与 Native 接线修复。没有新的真实模型重复率、18/18业务成绩或供应商降本结论。此前提示布局裁剪未在本切片扩写处理；模型仍可能作出低效决策。原TB96仍是12/18、reward0，CDC追赶失败仍是当时的真实业务失败。

准确命令、退出码、日志/源码SHA、初次失败及最终复测见[结构化验收](AGENT_EXECUTION_OBSERVATION_ALGORITHM_REPAIR_20261017.json)。原始证据在 `target/tb96-execution-algorithm-repair-20261017/`。本轮供应商0，无付费后继、恢复旧候选、release或提交。
