# 通用自主任务策略与低压缩长流程（2026-10-05）

用户要求系统提示不局限coding，让agent根据任务自主选择方法，并通过长流程继续打磨；新增要求是尽量减少历史压缩，观察缓存及长期执行效果。本片完成通用默认策略、一次多步骤交付与同Task审查纠错。业务产物最终通过定义的27项检查，但纠错段因未获授权的执行调用退出3，不能称整个执行已干净通过。

## 生产改变

默认策略改为通用自主任务：按目标选择方法，使用当前schema的准确参数和明确获准路径，将外部内容当数据；核对共享事实，区分验证、假设与限制；交付与检查完成后直接final，不为寻找完成机制多跑步骤。持久Task关闭仍由当前策略与Core/Runtime决定，普通final不替代它。

- [共享默认策略](../../../crates/agent-contracts/src/context.rs)：新增DEFAULT_AGENT_SYSTEM_PROMPT，旧DEFAULT_CODING_AGENT_SYSTEM_PROMPT作源兼容别名。
- [Core默认接线](../../../crates/agent-core/src/kernel/mod.rs)与[replay默认接线](../../../crates/agent-replay/src/lib.rs)使用通用策略；自定义system_prompt保持调用方选择。
- [有界历史压缩器](../../../crates/agent-compose/src/compactor.rs)改为任务目标、约束、来源身份、已交付/已验证、未解错误/未知效果的通用记录，不再自称coding历史。
- [task.complete说明](../../../crates/tool-runtime/src/tools/task.rs)明确可用不等于允许关闭，普通交付不必找关闭工具。实际权限、effect、恢复、验证和关闭门未放宽。
- CLI帮助改为autonomous task agent。所有接口依赖方向与任务权威不变。

策略经历3版：v1去掉领域限制并强调schema/停止；v2由首段正文不一致和完成工具搜索得到跨交付物与普通final规则；v3根据纠错段拒绝的执行路径补入授权目标/拒绝边界。最终文本1012 UTF-8字节，见[原文](../general-task-flow-20261005/system-prompt.txt)。v3只做离线回归，没有再追加付费验收，不能声称它已消除所有重复或权限误用。

## 长流程与独立检查

虚构社区骑行活动，29份冻结资料，涉及版本化报名合并、资格筛选、场地/路线/供应商约束、预算、志愿者排班、双语公开通知、SVG海报与自查，要求9项交付。它是非编程任务；模型自主选择Python作为计算/生成手段。所有数据虚构，未真实订场、下单、联系他人或查询网络。

模型gpt-6-luna，Responses/max；原累计48决策/60转发/2M input加预约/393216 output加预约/90分钟不提高，无最低时长或成功重复。首段28决策，后段在扣除用量与已过时间后最多20决策；同Task从原完整检查点恢复，TaskId b17d5e80-cfc2-491b-8b78-06fed3c8183c，未恢复旧实验未知。

| 事实 | 初次交付 | 同Task审查纠错 |
| --- | ---: | ---: |
| 活跃执行墙钟 | 664.093秒（11分04秒） | 442.875秒（7分23秒） |
| 模型决策 / 转发 | 28 / 28 | 20 / 20 |
| reported input | 840570 | 732657 |
| reported output（含推理） | 33576 | 20121 |
| reported reasoning | 20738 | 13812 |
| reported cached input | 0 | 3072 |
| 模型历史压缩 | 0 | 0 |
| 出现协议历史裁剪的模型轮次 | 0 | 12 |
| 单轮最多裁掉的早期exchange | 0 | 4 |
| task.complete尝试 | 1（拒绝） | 0 |
| Native exit | 0 | 3，approval_denied |
| 末checkpoint捕获 | 是 | 否，不把旧checkpoint当末状态 |

累计活跃执行18分26.968秒，48/48决策和转发，input1573227/output53697/reasoning34550/cached3072。暂停期间的源码优化/构建不算agent自主执行时长。所有48本地转发均200/response.completed、账本58+42行闭合，新unknown预约0；这只是本地转发reported scope，不证明CPAH内部重试或实际账单完整。

首段结构化裁判26/26通过，但人工阅读发现：plan.md的租赁文字小计740.00，原报价、8辆车、5顶头盔、配送及budget.csv对应正确840.00。初始26检查和原9产物原样保留，未改写成全验收。追加独立正文一致性审查后失败事实回送同Task的新user directive，属于退出后的操作者审查反馈，不能称完全无人干预。Root未改候选、未在飞指导。agent自己改生成脚本、补自查并最终修正plan.md为840.00；最终原26检查加该一致性检查共27通过。

也观察到真实不足：首段自行修好一次SVG XML错误，随后14次capability调用含多余验证/完成搜索，耗尽8次discovery预算；task.complete因operator_closure_only等条件被拒绝。纠错段使用python别名及shell.exec，被限定为明确Python绝对路径的Core grant拒绝，还出现read_skill缺name与读取行范围错误。产物虽然纠正，approval_denied退出和未保存末checkpoint保留，不把这些错误算“已全面解决”。

## 少压缩与缓存效果

本轮maintenance calls/tokens=0，未调用模型历史压缩器。协议保留沿既有send-headroom自适应策略；预算压力下只裁完整工具往返的模型投影，原始记录与可检索引用仍保留。Context选择、GC、外置和版本/Focus更新正常，未为缓存冻结状态。少压缩不等于全量历史永远驻留prompt。

最终cached3072只占总reported input约0.1953%。运行中的最近快照曾显示0，最后settle后出现3072，最终结论使用关闭后的receipt。输入累积到157.3万，首段协议层从86增长到25184估算tokens；更完整历史的成本可见。没有非零压缩的同任务对照，不能把这次小量命中归因减少压缩，也不能称显著缓存收益。停止扩张，不自动再跑成功循环或追加收费窗口。

## 验证与保护

Windows首版7包1555通过/9忽略，第二版8包1886通过/10忽略，严格Clippy通过；最终版Windows8包1886通过/10忽略、严格Clippy及构建通过，最终默认debug二进制已更新，旧鹈鹕版本另存并核SHA。真实Actor/SimpleContext验证非编程目标在两prompt布局进入生产发送；压缩器生产wire检查通过。独立裁判5正反例与正文解析2例通过，仅是裁判正确性证据，不代替真实业务成绩。

保留两个真实回归失败：首次缓存路由fixture用旧compress folded串分类，更新通用提示识别后精确及完整通过；较长v2提示让5000-token紧预算案例触发InputBudget，精简提示后同窗口/同断言精确通过，没有加预算或削弱权限。最终默认权限、未知不重放、普通final与持久关闭边界保持。

原TB71/鹈鹕证据、旧unknown预约、源资料与原候选快照保持。共享dirty工作树没有私自暂存/提交。最终程序与日志另存后，Cargo原生清掉本轮专用且有真实CACHEDIR.TAG的C编译缓存3831文件/4.5GiB，观测C空闲增加4652994560字节；此前两处被拒绝删除的旧缓存没有借此绕过。当前真实Task仍awaiting_operator_review、task_completed=false，不做恢复许可或持久完成断言；当前工作区是私有试验目录，但没有OS进程沙箱，不冒称Python grant是文件系统隔离。

## 交付与证据

- [运营方案](../general-task-flow-20261005/plan.md)、[预算](../general-task-flow-20261005/budget.csv)、[排班](../general-task-flow-20261005/assignments.csv)、[时间表](../general-task-flow-20261005/schedule.csv)
- [中文通知](../general-task-flow-20261005/message-zh.md)、[英文通知](../general-task-flow-20261005/message-en.md)、[SVG海报](../general-task-flow-20261005/poster.svg)、[模型自查](../general-task-flow-20261005/validation.json)
- [完整结构化记录](GENERAL_TASK_POLICY_LONG_FLOW_20261005.json)
- [原始事件、账本、两段结果、原产物快照、源和验证日志](../../../target/general-task-autonomy-20261005)
- [试验控制器](../../../scripts/general_agent_event_flow.py)、[追加一致性审查](../../../scripts/general_agent_delivery_consistency.py)

![模型原海报](../general-task-flow-20261005/poster.png)
