# TB201 Agent自主执行的阻塞依据修复

用户明确当前目标是完成仓库agent主体。本轮将工作范围收回Runtime、Core和正式Native执行链，修复一个会让agent提前停工的生产问题。模型在成功读取后声称缺权限，原实现只检查引用调用是否存在，随后接受blocked并停止。修复后会拒绝缺少依据的报告，agent可以继续已有授权内的工作。

## 生产实现

Runtime处理task.manage的execution_disposition时，现逐项查找当前回合中的真实工具结果。blocked至少要引用一个失败的工作观察。task.manage控制反馈本身不会成为下一份blocked报告的外部故障依据。permission还须匹配ApprovalDenied和Core盖章的原生approval_refusal事实。

这项校验位于既有RuntimeActor回合编排中，输入来自Core提交后的工具结果。错误反馈给出继续可行工作、观察既有运行和修复调用的方向。执行协议说明同步进入实际模型工具schema。Core负责审批与effect权威，ContextEngine通过既有接口提供上下文。[Runtime实现](../../crates/agent-runtime/src/actor/autonomy.rs) [协议说明](../../crates/agent-contracts/src/autonomy.rs)

外部依赖及不确定效果分类仍属于模型声明，本轮为它们核对失败观察。权限分类额外核对Core的原生拒绝事实。持久Task通过既有OperatorClosureOnly流程交给操作员复核。

## 复现和必要验证

先在真实RuntimeInstance、Core、Workspace和SimpleContext链上复现了三个问题。成功观察被当作阻塞依据，普通缺失路径被当作权限拒绝，以及被拒绝的控制报告又被用作新的外部故障依据。三次失败日志保留，原停止原因均为ModelBlocked。

新的回归让模型提交这些报告后给出普通final，Runtime使用既有复核额度继续执行，实际完成授权文件写入并到达ModelReadyForReview。另保留真实失败的外部依赖报告和真实Core拒绝的合法停止路径。[自治回归](../../crates/agent-runtime/tests/autonomous_execution.rs)

| 检查 | 最终结果 |
| --- | --- |
| Windows自治集成 | 34项通过 |
| Linux自治集成 | 34项通过 |
| Windows正式headless Native | 1项通过，8次本地模型请求 |
| Linux正式headless Native | 1项通过，8次本地模型请求 |
| task.manage协议 | 9项通过 |
| Core真实拒绝与事实通道 | 2项通过 |
| 非可信文本的审批伪造防护 | 1项通过 |
| 4096工具预算及64-token余量 | 1项通过 |
| 受影响库及自治集成严格Clippy | 通过 |
| 选定Rust格式及文档 | 完成记录保存实际结果 |

Native检查通过正式CLI启动，使用有界本地HTTP对端、真实Core和一条max_runs=1进程授权。它先拒绝两次缺少依据的blocked，再使用一次既有复核，执行一次授权进程写入，读取产物并提交ready。模型实际请求中的协议说明、工具反馈、系统角色边界和最终持久Task状态都被检查。[正式入口回归](../../crates/agent-tui/tests/native_fact_channel.rs)

## 范围和后续主线

完整读取了本次处置校验，围绕工具提交调用方、Core审批拒绝生成、原生事实信任通道及协议读取相关函数。行为验证使用脚本传输和本地HTTP对端，供应商调用为0。

当前后端下一重点是累计预算余量向Runtime传递、并列验收检查的收敛，以及中途纠正、取消和恢复后的执行闭环。源码中的AutonomousRunBudget目前记录决策、复核和截止时间，累计token余量属于后续需要明确来源和unknown边界的接口工作。上述工作以agent生产代码与headless/SDK行为为验收中心。

改动相对本轮保存的共享工作树起点，范围为Runtime处置、协议说明及两份对应回归。准确命令、源文件差异和结果保存于完成记录。[生产修复补丁](../../experiment-evidence/tb201-agent-blocker-evidence-20261104/production-fixes.patch) [完成记录](../../experiment-evidence/tb201-agent-blocker-evidence-20261104/FINAL_REPAIR.json)
