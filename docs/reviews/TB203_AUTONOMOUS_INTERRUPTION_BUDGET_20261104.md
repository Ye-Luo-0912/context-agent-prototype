# TB203 自治纠正、取消、恢复与预算闭环

2026-11-04，本轮沿仓库agent主线复现并修复两处故障，补充组合行为验证。生产改动位于Runtime取消路径及TaskProgress提示组装，外部供应商调用为0。

## 已修复故障

维护期间取消回合时，Context回滚失败会提前返回RecoveryRequired。原代码随后才记录中断调用的unknown用量，因此该路径遗漏记录。既有回滚失败用例增加用量断言后实际失败，unknown记录为0、期望为1。当前实现沿用原有记账和去重函数，在Core generation围栏及取消信号安装后、进入可失败的清理边界前记录。普通取消入口与Core取消后的收尾入口采用相同顺序，回滚失败持续进入恢复围栏。

组合测试还发现累计预算、最终复核和决策预算同时投影时，控制头可能占满2048字符预算。Windows及Linux调试构建均实际触发`bounded control header must leave room for decision budget`，Actor未完成本轮。静态路径显示release构建会忽略push失败而遗漏决策预算行。本轮压缩重复提示，并按决策行的实际字符数预留位置。超长控制头只选择完整行，显式输出`lines_omitted=true`，累计unknown、收口原因与决策预算有专项回归。

超过头部容量时按原顺序保留可容纳的完整记录，这是本轮的容量选择。完整类型化状态保留在ExecutionState与checkpoint中。

## 组合行为验证

两个新增集成用例执行四种场景，使用真实RuntimeInstance、Core、BuiltinToolDispatcher和持久operation journal，Context维护由可取消fixture门控。

| 场景 | 核对行为 |
| --- | --- |
| 维护取消、排队纠正、已确认累计耗尽 | 纠正只应用一次，Task身份保留，主模型0次，决策扣减1次。恢复旧checkpoint后继续停止，保留原截止时间及300输入unknown预留 |
| 相同交叠下Context回滚失败 | 返回RecoveryRequired，纠正继续等待，后续输入被围栏拒绝。维护unknown恰好1条，主模型0次 |
| 维护取消、排队纠正、剩余输入150 | 新请求消费纠正文本及最新预算，执行3次模型决策。恢复旧checkpoint后仅余最后一次决策，总扣减5次，复核扣减2次 |
| 相同交叠下账本不可用 | 提示余量为unknown，保留历史unknown预留，继续受同一决策及时间上限约束。旧checkpoint恢复后总决策仍止于5次 |

已有post-effect维护取消用例继续验证Applied effect保留且回滚次数为0。两项晚到成功/失败模型结果用例检查取消unknown占位后的known用量只结算一次。Task继续使用OperatorClosureOnly语义。

提示边界单测同时覆盖current和unavailable账本、较大合法整数、过期disposition、最终复核、闭合范围和长验证标识。结果受2048字符上限约束，决策行、累计unknown和收口原因保留，原始TaskProgress值不变。

## 执行记录

| 定向检查 | Windows | Linux |
| --- | --- | --- |
| Prompt组装 | 71通过 | 71通过 |
| 维护、取消及组合场景 | 10通过 | 10通过 |
| 自治集成 | 40通过 | 40通过 |
| 晚到用量去重 | 2通过 | 2通过 |
| 正式Native预算场景 | 2通过 | 2通过 |

Windows严格Clippy覆盖Runtime库、turn和autonomous_execution集成目标。两种平台使用同一生产源码，Linux构建复用隔离目录`target/tb202-linux`。

```text
cargo test --offline -p agent-runtime --lib prompt::tests -- --nocapture
cargo test --offline -p agent-runtime --test turn maintenance:: -- --nocapture
cargo test --offline -p agent-runtime --test autonomous_execution -- --nocapture
cargo test --offline -p agent-compose --test cancel_late_result_usage -- --nocapture
cargo test --offline -p agent-tui --test native_fact_channel cumulative -- --nocapture
cargo clippy --offline -p agent-runtime --lib --test turn --test autonomous_execution -- -D warnings
python -B scripts/doc_consistency.py
```

生产故障的原始失败、fixture准备错误、最终通过日志及精确命令分别保留在[本轮证据](../../experiment-evidence/tb203-autonomous-interruption-budget-20261104/)。fixture初版缺少工具能力及focus对账支持，其准备失败单独标识。最终组合场景使用完整的工具及checkpoint入口。

## 验收与后续范围

本轮完整审阅新增差异，局部读取取消入口、维护回滚、用量去重、checkpoint对账、提示组装和直接测试调用方。执行验证属于定向回归及本地Native链路，未测量真实模型的收口质量或账单变化。

本轮覆盖四种组合场景。下一重点是多项验收合并后的证据完整性，以及deadline到期、材料化和慢I/O与纠正交叠的行为。元数据长期延迟及收敛阈值效果需要另行测量。命令、当前源文件摘要、基线补丁和回放结果由`FINAL_REPAIR.json`与`manifest.json`记录。
