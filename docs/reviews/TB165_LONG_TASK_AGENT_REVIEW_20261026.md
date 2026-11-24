# TB165：结合 TB164 的 agent 执行、结束与恢复审查

日期：2026-10-26。用户要求继续审查仓库 agent，解释本次结束理由并评估需要调整的地方。本轮范围是已结束 TB164 的只读轨迹审查、直接调用路径核对、一处可复现的规划入口修复及免费验证；供应商调用0，没有恢复已评分窗口或修改原候选。共享工作树 `main` / `50bccd2086bb7a6cce6adb7638635bb74440f027` 保持，未暂存、提交、重置或清理其他工作。

## 结束理由：可观察到的选择和实际控制流程

TB164 的业务状态已在原审计中确定：两次DDL+copy分别因缺导入和120秒进程超时失败，后续PG表查询为`[]`；最后输出明确承认迁移未完成、还需CDC/dual-write及验证。它没有说明一个必须等待用户、缺少权限或额度耗尽的外部阻断原因。不能从这段可见输出断言模型的内部推理过程。

实际系统机制是：provider返回了非空普通final、没有tool calls，也不要求协议续行；`actor/tools.rs` 因而调用 `finalize_turn`。提交、checkpoint与维护完成后，Actor发出`TurnCompleted`；CLI的`Drain::is_terminal`把它作为本回合终态，保留未完成Task后退出；Harbor适配器返回后触发原收集和裁判。这是当前一回合执行协议，400决策/8小时是上限，没有自动持续到任务完成的承诺。

`/work`负责原子创建/聚焦Task、附加管理入口和启动第一个用户回合，也没有一个独立的“直到目标完成”循环。普通final与持久任务完成是分开的：本次Task仍active/OperatorClosureOnly，`task_completed=false`。这一边界本身应保留，不能通过把final改叫TaskCompleted来修复早退。

末轮输入中的直接证据：

- `DECISION BUDGET: round 21 of 400; 379 further model decision(s)`，预算确实展示给了模型。
- 原User指令仍完整存在；末轮实际30204 input/476 output，在34406输入预算和16384输出上限内。
- `process.session`仍在12项实际工具面中，且process.run schema与超时回执都已有“长操作使用process.session、先检查外部效果”的提示。
- 没有approval denial、取消、round-budget或host-timeout终止；唯一供应商HTTP500已按原机制恢复，没有导致终态。

因此可以确定“复制失败/超时后，模型选择普通final，单回合宿主随之结束”。现有证据不支持把结束唯一归因于Context、接口断流或请求priority档位。

## 已确认并修复：长任务规划工具入口不一致

原付费最后工具面没有`task.manage`，Task的anchor_revision一直为0，计划、验收条件和可信验证来源为空。追踪到两个具体入口问题：

1. 实际benchmark使用`--task-goal`加`process.run/process.session`要求，CLI只设置这些显式要求，没有获得`/work`的task.manage偏好。
2. `RuntimeActor::start_work`仅在工具要求集合为空时附加task.manage，已有调用方要求时直接跳过。

两个问题都先做了失败回归：真实产品composition中明确Goal首请求缺管理工具；已有要求的start_work仍只有原来1项，而不是保留原项并增加管理项。

现在通过共享的纯声明构造器 `work::with_task_management_requirement` 补入一个`PreferSurface`管理要求。Actor在自己的串行命令中读取当前集合并沿原whole-set CAS更新；CLI的新显式Goal入口保留操作者工具的`MustSurface`强度，再追加同一偏好。已有管理项的强度/理由保持，满32项时保留全部原要求并给出notice，不扩大容量、不覆盖调用方需求。

`--restore`保持已恢复的需求集合；新自动初始化仅用于fresh显式Goal。普通聊天没有额外管理工具要求。schema可见性不提供进程/写入权限；计划勾选、open_loops和next_action也没有被当成可信验收或完成事实。

这次修复消除了一个实际能力接线缺口，未证明它会使Luna持续工作或完成原题。原轨迹中模型也可能通过能力发现加载该工具；不能把没有使用它与缺失首轮工具面混成同一事实，更不能把它当全部失败的唯一根因。

## 后续调整优先级

| 优先级 | 调整方向 | 当前依据与边界 |
| --- | --- | --- |
| 高 | 显式的自治执行模式与结束分类 | 当前无tool calls的final即可结束回合。长任务需要在RuntimeActor内表达继续、等待输入/权限、外部阻断、预算耗尽、待审阅等类型化意图，并与Core确认的状态分开；不要从自然语言“完成/未完成”猜状态。 |
| 高 | 连续执行的总预算与停滞控制 | 若允许final后继续，必须在同一Task/Native内保留总决策、时间、token、重试和grant计数，沿TaskAnchor/ExecutionState/Checkpoint续行；不能在CLI外循环重启、冷恢复或每轮重置400次额度。应有有界的恢复/重新规划机会及明确停止条件。 |
| 高 | 失败后的运行方式选择 | 异步process.session已实现并可见。需要让模型在预计超过120秒时选择session，使用返回的准确handle；超时后先核对副作用，再选择新的已授权尝试。百万行逐行插入、大事务末尾commit和缺少进度checkpoint属于本次具体策略缺陷，不应硬编码SQL解法进Runtime。 |
| 高 | 任务目标与验收证据结构 | 为复杂任务使用现有TaskAnchor、plan_progress、validation_checks等表达目标覆盖与未完成项。计划只是意图；成功检查应绑定当前版本、范围和真实消费者。空验收列表不能当“全部满足”，也不能反过来要求所有普通聊天都配置host verifier。 |
| 中 | 停滞/恢复提示的语义完整性 | 末轮delivery-stall提示被截到负面计数，“advisory detail omitted”；结构化timeout恢复记录仍在。建议把建议性质、下一步及不改变授权/完成条件的说明放进可完整保留的短结构，避免长尾裁剪改变提示重心。尚未做因果验证，不能声称该提示导致了final。 |
| 中 | 显式交付范围 | 静态核对发现benchmark允许root helper/entrypoint写入，但原收集主要传递`/app/api` diff。Host应明确投影实际交付范围与运行时文件的区别；当前付费patch正好都在api内，所以这不是本次丢表的已证根因。 |
| 较低 | 小型失败回执重复 | 已知705B git.diff失败回执在四份输入内出现Context/Tool双份。可考虑精确来源、语义和本请求见证绑定的引用，需保留失败事实；2820B可见重复不能直接等同计费token节约。 |

这些方向不构成本轮已实现的功能。持续执行尤其不能简单写成“Task active就不停重试”：OperatorClosureOnly下正常待审阅任务也可能active；用户等待要求、未知副作用、不可用权限与取消必须优先处理。建议先定义明确的执行模式和有界final-review/blocked协议，再接线，不在本轮隐式改变所有普通对话语义。

## 验证

Windows Runtime库676通过/1既有忽略、Actor104、TUI128通过；Linux Runtime库678通过/1既有忽略、Actor104、TUI128通过。另有CLI38项、work12项定向回归；覆盖原要求保留、满容量、已存在管理项、实际计划写入、审批拒绝、取消/恢复、普通final不完成Task。受影响两包all-targets Clippy、workspace check、fmt通过。

实际Native供应商无关对照使用旧ELF `38496c4e...` 和修复后ELF `897cd09a...`，相同`--task-goal`、process.run/process.session需求与新建本地脚本HTTP端点：

| 行为 | 旧版 | 修复版 |
| --- | --- | --- |
| 首请求task.manage可见 | 否 | 是 |
| 通过真实Runtime记录计划 | 否 | 是 |
| 单段模型请求 | 1 | 2（管理调用+final） |
| 冷恢复后原需求/计划 | 保持 | 保持 |
| 普通final后持久Task完成 | 否 | 否 |

脚本模型只验证接线，不做语义质量oracle；合成用量不当真实费用。测试期间修正了fixture对event report字段及Native/relay两层工具名编码的假设，旧失败目录保留。Linux整组cargo退出0，首个捕获helper因Windows控制台编码打印尾日志失败，已明确区分helper退出与cargo结果并修正编码，没有把测试失败掩成通过。新增恢复保护后的实际Native冷恢复验证通过；其他生产行为没有再变。

审查完整读取了修改函数、final分发/CLI终止/Harbor收集调用段和新增测试；process/session、提示预算、验证和恢复相关代码为定向局部读取；交付范围属于静态推导。本轮不是全仓审查、远端CI或真实长程质量证明。没有再次付费，也没有更改TB164的原成绩、候选或unknown预留。

证据：[TB165](../../experiment-evidence/tb165-long-task-agent-review-20261026/)、[末轮输入摘录](../../experiment-evidence/tb165-long-task-agent-review-20261026/final-input-review.json)、[Native前后与恢复](../../experiment-evidence/tb165-long-task-agent-review-20261026/native-management-pair-final.json)、[TB164原终态报告](TB164_LUNA_PRIORITY_ORIGINAL_TASK_RUN_20261026.md)。
