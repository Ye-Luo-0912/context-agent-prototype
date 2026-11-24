# TB185：减少空转决策与反复自验的免费切片

用户要求继续优化，重点减少不必要的串行决策和重复自验，并保持GLM-5.3-Flash最高思考强度。本轮实现通用的无工作continue收敛和验收缺口反馈；供应商调用0，模型/max、原预算、Core权限和旧封存保持。没有启动新的真实长流程。

## 轨迹依据与解释范围

只读分析TB183的原始事件：9次execution_disposition调用；ready_for_review在304轮收到五项pending、326轮收到五项unresolved，反馈没有列出被主标签掩盖的报告、运行实例或消费者证据缺口。后续仍多次报告continue，再输出普通final，Runtime按原机制继续下一轮。

337轮之后仍有22次带检查ID的调用：fresh 5、perf 4、parity 4、search-oracle 4、zeroswitch 5。不能把这22次全部认定为多余：同一脚本可以读取不同数据块，外界状态也会变化。检查原最终checkpoint可见缺失delivery报告、已终止/不明确的runtime关联、旧未解决观察和不透明状态变化。单纯重复exit0不能补齐这些结构性缺口。[轨迹摘录](../../experiment-evidence/tb185-bounded-validation-followup-20261029/trace-findings.json)。

## 生产行为

RuntimeActor沿用当前Task、TurnFrame和全程AutonomousRunBudget，新增仅在当前活跃回合内有效的continue游标：记录上次continue终稿时的步骤位置、锚版本和指令版本。

- 第一次显式continue保留原来的继续机会。
- 此后有新的非task.manage工具观察，或任务锚/指令版本变化，可以继续而不消耗终稿复核额度。明确未执行的拒绝结果不能提供免费继续机会。
- 再次continue后输出final，但中间没有这些新工作，则消耗既有终稿复核额度；额度用尽时沿用FinalReviewLimit停止，Task继续保持未完成。不会重置总决策、截止时间或复核计数。
- 游标只约束当前回合的空转，不是PASS、任务完成、effect重放或冷恢复权威。真正执行的重复工具观察仍按既有执行和证据机制处理；没有根据相同argv自动跳过检查。

接受continue时，tool数据中明确返回`continue_uses_review_budget`及继续规则；公共参数描述提示优先执行具体工具工作，减少continue/final往返。普通工具批次、审批、未知副作用和持久任务完成权保持在既有Runtime/Core路径。

ready_for_review仍使用原`delivery_followup()`验收条件。拒绝时额外返回有界事实：当前/未解决call ID、runtime_gap、consumer_gap、report_missing、source_basis_current、失效原因及required_coverage，并给出对应动作：

| 已观察的缺口 | 反馈动作 |
| --- | --- |
| 仍在运行或输出待收集 | 观察已有调用，不新开重复检查 |
| 实例终止、恢复或归属不明确 | 解决运行实例关联 |
| 缺少关联观察 | 关联或取得缺失观察 |
| 工具失败或负面报告 | 检查实际失败 |
| 仅exit0、无结构化报告 | 修复报告证据 |
| 来源/状态变化 | 重新建立变化后的依据 |
| 缺最终消费者、清理顺序或覆盖证据 | 修复消费者证据 |

原gap与历史失败仍保留；这些诊断不会清除未解决观察、把unknown变PASS或放宽ready门槛。诊断正文保持tool数据，模型reason不升级为system指令。

代码在`crates/agent-runtime/src/actor/autonomy.rs`及ActiveTurn初始化接线；参数说明在`crates/agent-contracts/src/autonomy.rs`。没有按GLM、题目或旧运行ID特判。

## 验证

新增真实Actor/Core路径、脚本模型驱动的无工作回归，旧代码先红：原固定脚本需要23次模拟模型决策，预期8；修复后8次、2次既有复核、FinalReviewLimit停止，Task未完成。这是免费机制证明，不是GLM真实推理减少65%的结论。

同时覆盖被拒绝写入不能换取免费继续（文件未落地）、四阶段真实读取后继续仍保留复核额度、修订任务计划后继续、全程决策上限、原冷恢复/取消/持久停止事件及代答边界。TB172四阶段旧fixture此前只有空continue/final往返；本轮按新语义加入每阶段实际读取，原四阶段继续/末段真实写入/任务未关闭断言保留。

| 实际验证 | 结果 |
| --- | --- |
| Windows/Linux自治集成回归 | 各21通过 |
| Windows/Linux contracts单元 | 各255通过 |
| Windows/Linux Runtime单元 | 679/681通过，各1项既有忽略 |
| Windows/Linux TUI单元 | 各136通过 |
| Windows builtin conformance | 5通过 |
| Windows三包all-targets严格Clippy | 最终通过；首轮指出测试模块放置位置，调整顺序后通过 |
| 选定Rust格式、文档/链接与diff检查 | 通过 |

两项反馈单元回归证明unresolved不会掩盖consumer/report缺口、pending与terminated被区分；已有ready拒绝集成测试证明新action进入实际tool反馈，拒绝条件保持。真实Actor集成验证不要求付费provider，也不拼接成原题通过率。

命令、红绿日志、源文件差异与旧封存校验见`experiment-evidence/tb185-bounded-validation-followup-20261029`。未运行远端CI或新付费长流程，未暂存/提交；本次代码检查限于相关编排、观察与反馈函数及调用方。

## 剩余限制

这轮能确定限制无工作往返，并给结构性验收缺口提供明确反馈；GLM是否据此减少真实重复自验、整轮节省多少时间，尚未进行新的真实测量。含新工具观察的重复工作、纯文本计划反复更新、供应商每次约一分钟的等待仍可能耗时，不能把这次局部机制证明写成已解决全部循环。

GLM-5.3-Flash/max配置保持，未降低思考强度。TB183原16/18、reward0、输入准入停止、旧unknown和候选全部保留，TB184免费证据保持封存，无自动付费后继。
