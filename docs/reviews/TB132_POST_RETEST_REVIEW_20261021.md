# TB132：TB131 后续定向审查

本轮确认3项实现/准入问题，并记录2项仍未解决的执行行为问题。生产代码未修改，真实供应商调用0；本报告不是全仓代码审查，也没有新开付费窗口。审查的是当前共享工作树（main，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`），不能据此声称main提交中已经包含这些未提交实现。

## 确认问题

### R1 / P1：验证冻结控制器，却从可变工作区导入宿主模块

位置：[runner入口](../../scripts/terminal_bench_pilot/run_autonomous_e2e.py#L25)、[冻结控制器校验](../../scripts/terminal_bench_pilot/run_autonomous_e2e.py#L656)、[运行时导入](../../scripts/terminal_bench_pilot/run_autonomous_e2e.py#L678)。

入口先把工作区`scripts`加到`sys.path`并导入`terminal_bench_pilot.evidence_paths`，因此包及其`__path__`已绑定工作区。`run()`随后只把冻结`controller`插入`sys.path`，不会重新绑定已经加载的包，`credential_relay`、`passive_observer`、`quota_suspension`等宿主模块仍从工作区加载。`preflight()`只检查冻结副本的controller hash，无法发现这个实际加载来源差异。

已用隔离文件系统复现：复制当前runner/evidence_paths/relay，冻结relay后只在隔离工作区副本追加标记；实际`preflight()`无blocker且冻结hash保持，执行生产相同import步骤后，标记来自可变副本。没有调用`run()`、Docker或模型。另在当前真实工作区仅执行导入，三个宿主模块路径均指向`scripts/terminal_bench_pilot`。Harbor子进程另有独立`PYTHONPATH=controller`；本问题首先影响宿主侧relay/观察/控制模块，不能笼统说全部子进程都加载错。

影响：prepare后共享工作区修改或并行工作，可能让实际宿主代码脱离已验收的冻结控制器版本，而准入仍通过。TB131起止生产字节与冻结副本相同，当前没有证据证明该窗因此发生了代码漂移；这里确认的是加载/校验机制缺口，不重写旧成绩。

建议：在任何包导入前确定唯一冻结包来源，或让独立宿主以冻结runner/包启动；准入检查实际模块来源和字节。仅追加`sys.path`不够。复现：[frozen-import-result.json](../../experiment-evidence/tb132-post-retest-review-20261021/frozen-import-result.json)。

### R2 / P1：封存验收没有成为启动器的强制输入

位置：[Windows启动检查](../../scripts/terminal_bench_pilot/launch_independent_e2e.ps1#L61)、[登记/启动](../../scripts/terminal_bench_pilot/launch_independent_e2e.ps1#L81)、[Linux preflight](../../scripts/terminal_bench_pilot/run_autonomous_e2e.py#L614)。

Windows入口只要求plan存在，并比较identity/evidence_relative/launcher hash，随后就登记并启动。Linux preflight校验原题、ELF、grants、runner与冻结controller等，但两层都不消费外部`validation-gate`/封存验收凭据。因此外层Python验收失败，在调用者未检查退出码时，并不能阻止进入托管启动。TB131的监督辅助脚本封存偏差已经实际经过这条路径。

已用当前生产启动器的精确副本复现：隔离fixture完全没有validation gate或sealed manifest，仍调用了登记和启动；两项系统调用均被mock截获，实际计划任务0、实际被测宿主启动0、供应商0。这个复现证明Windows启动边界未要求封存凭据；它没有证明一个其余字段缺失的plan可以越过后续Linux/ELF/额度校验，更没有绕过Core权限。

建议：把硬性验收结果绑定到identity、plan与实际执行代码摘要，由启动器/托管宿主统一消费，失败立即拒绝。明确静态硬门与可变监督生命周期的范围；外层调用同时要检查原生命令退出码。不能只依靠人工先执行helper，也不应把无关可变文档一并设为永久硬门。复现：[launch-gate-result.json](../../experiment-evidence/tb132-post-retest-review-20261021/launch-gate-result.json)；历史事实：[sealed-observer-deviation.json](../../experiment-evidence/tb131-stream-compat-retry-retest-20261021/sealed-observer-deviation.json)。

### R3 / P2：runtime_target公开为普通字符串，执行时却要求真实会话UUID

位置：[task.manage schema](../../crates/tool-runtime/src/tools/task_manage.rs#L109)、[反序列化](../../crates/tool-runtime/src/tools/task_manage.rs#L137)、[契约类型](../../crates/agent-contracts/src/validation.rs#L355)。

schema只有`type=[string,null]`和`maxLength=36`，没有UUID约束或“现有原生会话句柄”的说明；实际类型为`Option<ContextItemId>`。例如`main:8080`满足公布的类型/长度，却在serde解析时被拒绝，只返回`invalid character: found m at 0`，没有`/validation_checks/0/runtime_target`的结构化修复位置。

已用精确生产Native ELF与回环合成Responses服务复现：模型实际收到上述schema，提交`main:8080`后工具失败；省略runtime_target的对照成功记录进度。共4次本地合成请求、真实供应商0。TB131的50次task.manage中25次失败，其中6次是同类UUID解析错误；其余18次schema边界错误及1次缺父节点不是这一个缺陷造成。

建议：在schema/说明中明确UUID与真实session句柄来源，未知时允许省略；语义解析错误应保留字段路径与期望类型。保持Runtime对会话归属、版本和effect依据的权威校验。复现：[native-schema-result.json](../../experiment-evidence/tb132-post-retest-review-20261021/native-schema-result.json)。

## 已观察到的执行行为问题，不冒充已复现代码错误

1. **准备阶段完成后，未形成发布/切换的执行闭环。** 第213轮已成功记录prepare-only完成、published=false，随后还有187轮；第392轮仍记录暂存数据变旧、等待外部writer fence/routing协议。交付归档最终只有六张`_mysql_migration_stage_*`表，原裁判正式表缺失，2/18通过。当前完成修复收敛逻辑在完成被拒绝/已有episode后运行（[model.rs](../../crates/agent-runtime/src/actor/model.rs#L682)、[turn.rs](../../crates/agent-runtime/src/actor/turn.rs#L1913)）；本窗没有task.complete调用。这个机制按设计不限制普通开发步骤，因此不能把它当普通工作停滞控制器。建议单独评估基于已验证步骤/检查前沿的停滞重规划，而不是放松写栅栏、伪造PASS或把完成修复的有限步数直接套到普通开发。
2. **重复读取和无效工具选择仍消耗决策。** 400轮/686工具中精确额外重复226；298次成功fs.read里60次被Runtime标为`body-visible-current`。Git status/diff共19次、全部失败，已有不存在仓库的前置条件证据仍继续调用。现有页面memo主要复用渲染，当前暴露反馈也只是建议，不能等同于减少模型工具决策。`checked-fresh`、正文被移出或明确重查可能有合理需求，不能把181次同版本范围重复全部判为无意义。建议复用现有revision/range及暴露事实来改进下一步选择，并保留必要重查与失效边界。

这两项是当前行为/规划能力缺口；本轮未证明某个单一Runtime缺陷导致16项Stage B失败，也没有证明“加更多传输重试”能改善它们。轨迹汇总：[trace-review.json](../../experiment-evidence/tb132-post-retest-review-20261021/trace-review.json)。

## 未误报为缺陷的事实与仍未验证范围

- OperatorClosureOnly下普通final/exit0而Task仍active是现有契约，不是本轮新发现的完成状态错误；原裁判失败与持久Task未完成仍独立保留。
- 本窗最大传输重试链2次，未触发新10次上限、quota等待或新终态别名分支；真实供应商恢复/加速效果仍没有本窗证据。
- 上游物理断流原因仍缺CLI内部原始读错误，新增relay边界诊断不能替代它。供应商发票与完整CLI内部尝试未审计。
- 没有重新seed、恢复旧trial、执行候选应用探针、修改原裁判或新增付费请求；旧unknown与冻结原件保持。

## 覆盖与实际验证

| 范围 | 本轮覆盖 |
| --- | --- |
| Windows启动器 | 完整读取；精确副本mock系统登记/启动复现 |
| runner/independent_host | 局部细读导入、prepare/preflight、worker/run及子进程环境；实际preflight/import隔离复现 |
| task.manage/ValidationCheckProposal | 局部细读schema、serde、proposal校验与执行；真实Native无供应商A/B复现 |
| Runtime/Context读取反馈和收敛 | 局部细读read motive、frame反馈、memo、completion repair触发与预算收口；未做全算法正确性证明 |
| TB131轨迹 | 脚本完整机械解析事件；针对失败/进度记录细读，非逐字复核全部模型思考/正文 |
| 源码完整性 | 707文件前后SHA核验；字节核验不等于707文件逐行审查 |
| 验证限制 | 定向免费复现与文档检查，未执行全仓CI；生产修复尚未实施 |

实际运行的复现helper和结果都在`experiment-evidence/tb132-post-retest-review-20261021`。初次PowerShell fixture的跨脚本计数作用域断言失败，后续明确验证没有真实任务登记，再用独立fixture修正；初次Native fixture使用15秒请求超时，被30秒最小值预检拒绝、0请求，修正版30秒后两案例通过。原失败helper/log保留，不将这些测试夹具问题计为生产或候选失败。

建议修复顺序：先将冻结执行来源与启动验收门做成真实生产边界，随后修正runtime_target接口及精确错误反馈，再单独处理普通工作停滞/重复决策。后续付费实验需要新的明确授权，当前审查不创建后继窗口。
