# TB188：验证目标错绑与旧检查引用反馈修复

**结合TB187轨迹完成两处通用Runtime修复和免费验证。** 验证会话poll/stop继承启动时显式指定的目标服务；同一模型批次修改检查定义后，旧引用仍由Core拒绝，并获得下一轮刷新定义的明确反馈。Windows/Linux定向验证通过，真实供应商调用0。TB187原17/18、reward0、3次硬失败及持久Task未完成的结论保持原样；没有恢复旧窗口或启动新付费测试。

工作分支`codex/tb188-validation-binding`，基线HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。开工931项共享工作树改动，未暂存、提交、重置或清理。当前切片只改Runtime三个生产文件及两个测试文件，入口文档和本报告另更新；同TB187最终786项源码快照比较，其他已有源码无变化。证据目录为`experiment-evidence/tb188-validation-binding-20261102`。

## P1：poll把显式目标服务改成检查进程

触发流程：声明check依赖运行中的服务S，启动一个关联该check的验证会话C，随后poll C。启动阶段使用S作为目标，但`associate_validation_check_pinned`的会话续读分支无条件写入`runtime_target=C`，覆盖启动时的显式依赖。C正常退出时，检查视图可能得到`runtime_terminated`，即使S仍在运行。

这条路径既在旧实现回归中复现，也存在于TB187冻结证据中。扫描保存的checkpoint得到6条目标不一致观察，涉及3个独立call；这不是6次独立故障。具体样本为`call_068500388c5b411b9c8bf7d7`的`perf-p95`：声明目标`0b75c885-beec-4de0-a900-3f98791cc413`仍记录running，保存的basis却指向已terminated的`8dcc9498-fa79-4747-aa47-8b5e450cda4c`。[提取的原始关联](../../experiment-evidence/tb188-validation-binding-20261102/tb187-target-drift-observations.json)。

修复位于[validation.rs](../../crates/agent-runtime/src/execution/validation.rs)：poll使用native启动记录中的原始proposal；有显式runtime_target时保留它，只有原始proposal未指定目标才沿用原有的会话自身语义。后来的计划改写不能给旧会话重新贴目标。源码版本变化、目标真实停止、恢复后的未知连续性依然产生对应缺口，检查进程exit0不生成Core PASS，也不关闭Task。

新增[instances.rs回归](../../crates/agent-runtime/src/execution/instances.rs)先红后绿，覆盖检查进程正常退出、原始显式目标保持、计划重写不重绑、源码变化、目标停止、checkpoint结构与恢复失效。它是ExecutionState/native receipt层行为验证；既有Actor/Core真实Python服务启动、源码变化及重启回归也在双平台通过。本轮未把“检查会话自然结束”扩展为最终消费者验收通过。

## P2：必要的旧引用拒绝缺少时序修复说明

TB187 `seq5455`先调用task.manage修改四个check的runtime_target，`seq5462`在同一model request产出的批次内启动`perf-p95`验证。模型选择工具时绑定的是旧definition，实际dispatch前已变更；`narrow_validation_reference`将该调用的引用收窄到null，阻止用旧调用给新定义记账。这一拒绝边界应保留。

旧反馈只展示`expected one of [null]`和通用参数纠正提示，没有说明它只针对旧模型回合。模型随后将其总结为process.session永久无法接受check id，并改用无关联daemon反复验证。轨迹支持“缺少时序说明”这一问题，不支持把所有schema拒绝都认定为工具能力缺失。

[surface.rs](../../crates/agent-runtime/src/surface.rs)现在返回一个有界的Runtime诊断；[actor/tools.rs](../../crates/agent-runtime/src/actor/tools.rs)仅在Core确实返回对应字段的未执行schema拒绝后附加`validation_reference_repair`。反馈给出check id、当前是否注册、`definition_changed_since_model_request`及`refresh_model_round`，要求下一模型回合按当前定义保留关联参数。原始schema拒绝、executed=false和正常Core审批不变，不自动重试、执行或调整预算。未知id继续使用原enum提示，不伪装成definition更新。

新增[autonomous_execution.rs回归](../../crates/agent-runtime/tests/autonomous_execution.rs)使用真实Actor/Core/builtin、脚本模型和本地进程：注册check→同批更新定义并调用旧引用→确认未执行及明确反馈→下一轮同check按新定义正常执行；实际下一次模型输入包含修复说明，Task仍未完成。测试在旧实现中因缺失诊断失败，修复后通过。既有不可重贴旧定义的Actor回归与注册/删除/未知引用边界也通过。

## 验证记录

| 检查 | Windows | Linux/WSL |
| --- | --- | --- |
| agent-runtime全部单元 | 680通过，1忽略 | 682通过，1忽略 |
| autonomous_execution | 23通过 | 23通过 |
| execution_repair_actor | 6通过 | 6通过 |
| task_manage_schema_feedback | 5通过 | 5通过 |
| agent-runtime全target严格Clippy | 通过 | 通过 |

实际命令：`python -B scripts/compact_cargo.py test -p agent-runtime --lib --test autonomous_execution --test execution_repair_actor --test task_manage_schema_feedback`；Linux在WSL仓库目录用python3执行同参数。静态检查为`python -B scripts/compact_cargo.py clippy -p agent-runtime --all-targets -- -D warnings`，Linux同参数；`cargo fmt --all -- --check`及文档检查通过。Clippy初次指出可用`?`简化的写法，修正后双平台严格检查通过；旧失败日志保留。

[旧目标错绑失败日志](../../experiment-evidence/tb188-validation-binding-20261102/runtime-target-red.log)、[旧反馈失败日志](../../experiment-evidence/tb188-validation-binding-20261102/schema-red.log)、[Windows最终回归](../../experiment-evidence/tb188-validation-binding-20261102/windows-regression-final.log)、[Linux最终回归](../../experiment-evidence/tb188-validation-binding-20261102/linux-regression-final.log)保留实际输出。测试使用本地脚本与fixture，不访问供应商、候选应用或原裁判。

## 审查范围与剩余限制

本轮是定向源码局部审查：读取工具面definition绑定/收窄、Actor dispatch/result接线、native会话与validation basis关联/投影/失效、相关公共契约和回归；并核TB187特定批次、checkpoint及最终拒绝。未声称全仓逐文件完整阅读或全仓CI通过。

修复明确的目标身份覆盖和误导性反馈，并没有证明15次ready拒绝全部由它们导致。模型对检查范围、最终消费者、生命周期和全程流量的选择仍影响结果；缺少source_paths、未知目标或真实已终止服务仍不能当作有效运行依据。TB187的3次硬请求错误及局部“零失败”无法代表全程这一业务缺口仍在；本轮未手改冻结候选或降低验收。

已核TB187终态封存41项和付费窗口1427项文件哈希全部保持：[冻结验证](../../experiment-evidence/tb188-validation-binding-20261102/tb187-preservation.json)。实际GLM任务的轮数、速度、成本或18/18改善需要另一次明确授权的原题复测；本轮没有付费后继，也没有更改旧unknown账本。
