# Agent执行与恢复代码审查（TB109）

2026-10-19。审查完成于当前共享工作树，HEAD 50bccd2086bb7a6cce6adb7638635bb74440f027。确认4类实现问题、1项高优先级实验重试策略风险，并附1项低优先级字节上限问题。未修改生产源码、未修复这些发现、供应商调用0。当前700源文件SHA和TB108的361个冻结运行原件/链接保持；主工作树既有改动未暂存、提交或重置。

## 发现

### R1 / P1 策略风险：单请求可占用整个实验重试与输入额度

`scripts/terminal_bench_pilot/run_autonomous_e2e.py:78` 同时将整窗和每请求重试设为459；`harbor_agent.py:916`把460传给provider，`agent-compose/src/lib.rs:737`据此构造重试器。relay每次都按wire字节+4096预留输入（credential_relay.py:1498），未知用量不释放；1872行只比较请求/整窗次数，缺少较小的请求配额或故障熔断。TB108完整账本已证明15请求组产生96转发/81重试/82未知，最后仅余137614输入额度，小于下一请求212810预留而停止。它是当前实验显式策略的风险，不是所有交互调用都默认重试460次，也未证明上游超时的具体根因。

建议把每请求、整个运行和连续未知故障的控制分别建模，按预算压力停止/等待恢复；未知预留和旧冻结配置必须保留。这个改动影响实验策略，需要在未来新配置中明确记录，不能修改旧窗口或冲销未知用量。

### R2 / P2：只读poll覆盖最后一次delivery观察

位置：`crates/agent-runtime/src/execution/validation.rs:499`、`:735`；生产接线在actor/tools.rs的pinned_instance关联路径。服务启动与独立consumer使用同一check ID时，成功consumer已有完整native调用/先后顺序/覆盖记录，delivery_followup为空。随后一次没有新结果的Running poll又以同ID构造CheckObservation，retain删除原行并push poll行，最新观察变成poll，followup变成pending。实例生命周期没有变化，但模型失去刚完成的consumer观察，可能再次验证或继续轮询。

隔离源码复现：`tb109_read_only_poll_should_preserve_successful_consumer_observation`，前置成功断言通过；之后call从delivery-client变成read-only-poll，pending复现。这里丢失的是建议性检查观察，不能称Core已经接受的业务PASS被撤销。建议在既有ExecutionState内区分实例生命周期和最后语义consumer观察，实际退出/源码变化只失效其依据，普通poll不覆盖业务观察。

### R3 / P2：节点移除时遗漏proposal，未测覆盖项消失

位置：`crates/agent-runtime/src/execution/validation.rs:247`。validation_row_needs_retention虽从原proposal提取路径，却构造默认ValidationCheckView，未传proposal本身。required_coverage因此变成空集合；contracts中的consumer_followup不再看到原要求的Latency等维度。活跃投影仍显示coverage_unobserved，节点移除后的保留判定却认为不需保留，产生自相矛盾。

复现：要求Latency、实际仅报告Content的成功delivery，移除前gap=coverage_unobserved；project_validation_checks([])返回0条detached记录。建议活跃/保留路径使用相同的原定义和follow-up谓词，带上原coverage/runtime_target等条件。检查图仍不是Core权限或Task验收权威，本项没有证明绕过持久完成门。

### R4 / P2：恢复历史running记录占满实例索引

位置：`crates/agent-runtime/src/execution/instances.rs:590`、`:694`、`:710`；恢复接线见actor/restore.rs:146、task.rs:2227。恢复只设restored/continuity_lost；完整空宿主清单只把history设为Complete，旧process.state仍是Running。索引达到16条后，替换条件只接受非Running行，因此新原生start即使已经执行成功也无法进入实例索引，overflow变true；源码/实例关联随后保持unknown/ambiguous。

复现经过实际serde往返、恢复失效方法、完整空inventory及新RunId的启动收据：history=Complete、overflow=true、new_recorded=false。另一个完整Exited清单变体也复现同一机制。未运行16个真实子进程或完整Core恢复；恢复链可达性来自当前调用方。普通SessionRegistry也有16槽上限，所以不能仅凭状态单测把所有自然退出序列都认作生产必现。建议将历史不可续接记录与活槽占用分开，只有完整可信清单确认后才回收无引用历史槽；不完整清单保持unknown，不复活或重放进程。

### R5 / P2：多个observer写同一retry JSONL会交错

位置：`crates/provider-openai/src/retry.rs:364`、`:397`、`:410`；agent-compose主/maintenance transport分别调用from_env。gate是每个observer独立的Mutex，无法保护同路径的另一个observer。writeln的JSON正文与换行可能分开写，形成拼接JSON和空行，逐行解析失败。

Windows隔离复现：8个独立observer共写8000条，5611行无法解析，文件1.2MB，尚未触及4MiB上限。这是放大并发的复现结果，不是生产损坏比例。建议同输出路径共享写锁/单写入器，同时保留每transport独立身份，完整行与容量检查在同一临界区。该通道是retry诊断日志，**不是Python provider-attempt-ledger**；不能据本项宣称TB108账本坏了。

附P3：407行容量检查未含换行。边界复现写出4194305字节，超过4194304上限1字节。建议统一使用含换行完整缓冲区长度检查。

## 范围与验证

完整阅读的是上述实例索引、检查关联/保留/投影、contracts follow-up、observer append/retry-credit和Core schema拒绝等相关函数；actor编排、工具session注册表、restore调用方、provider取消、relay准入/预算/重试、协议正文缓存等为定向局部阅读。没有系统审完全部Core审批/恢复、ContextEngine内部GC、所有工具/存储/平台或客户端。隔离复制700源文件仅用于复现，不等于审查700文件。

全部探针位于 `experiment-evidence/tb109-agent-code-review-20261019/`。用当前源复制构造isolated-source，生产函数字节不改，仅注入测试；Rust离线locked运行，复用精简Windows缓存。最终3个Runtime问题探针、1个恢复变体、2个observer探针共6项期望不变量断言失败，证明当前实现的上述行为；不是主工作树CI结果，更不是已修复。最初provider编译因隔离副本缺少include_str JSON fixture失败，随后复制原fixture再成功编译执行；两份日志均保留。精确命令、SHA、覆盖矩阵见同名JSON。

已排除：snapshot capture在inventory协调前的疑点，下游runtime_prompt_focus会重新投影validation_checks；旧预取消请求仍发HTTP、read_tail吞IO异常在当前源已有修复；OperatorClosureOnly下普通final不持久完成是显式策略。TB108只有15轮、空补丁，无法证明本轮新发现实际触发或解释全部历史重复问题。

建议顺序：先约束新实验的重试故障放大，再修R2/R3检查证据生命周期，随后补R4恢复槽位与R5日志串行化。全部建议都针对执行算法、状态和预算边界，不追加业务提示词。此次仅交付审查，未改生产逻辑、未跑新付费实验、未执行全工作区CI。
