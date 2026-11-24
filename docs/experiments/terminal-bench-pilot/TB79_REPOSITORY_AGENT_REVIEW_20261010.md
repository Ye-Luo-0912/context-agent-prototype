# TB79 仓库 Agent 长任务机制审查

2026-10-10。按用户澄清，本次关注仓库 Agent 能否长期稳定、自主收敛；TB79 业务失败只作为执行机制的证据。本报告补充此前偏重候选实现的[执行轨迹审查](TB79_EXECUTION_TRAJECTORY_REVIEW_20261010.md)，不改写原成绩或[最终审计](TB79_FINAL_AUDIT_20261010.md)。没有实施生产修复、恢复旧环境或启动新付费测试。

**Agent 已具备持续执行、同 Task 自修和保守收尾能力，但当前工作集主要围绕文件及失败记录。活动操作、任务阶段、历史观察时效、需求与实际运行版本的验证覆盖尚未形成足够稳定的闭环。重复提示已有实现，TB79 表明仅靠提示还不足以收敛。**

## 证据范围与结论边界

- 读取并解析完整原 typed 日志：7,995 条连续事件和一条独立 session_end；核 SHA256 为 89939268ff0cb11a7bb990f9dd911ffe2e3a6363ddbecf2647670f228b299c4b。完整统计调用/回执，定向读取关键正文；没有内部模型思考记录。
- 核最终 checkpoint 两行封套的长度与 payload SHA256，并定向读取 TaskAnchor、ExecutionState、验证状态及收敛计数。核原 process-effects journal 的 capture SHA 和连续序号，检查重叠进程的 spawn/exit 身份。
- 完整读取 RoundExecutionSnapshot；局部读取 RuntimeActor 模型/工具/收尾调用方、ExecutionState 的投影/有效性/收敛函数、Prompt 预算、Task 验收权限、process.session 和 Context fetch 契约。不是全仓源码审查。
- 14 个相关当前源码文件与 TB79 实际冻结源码逐字节一致，避免把尚未用于该窗口的代码当成原因。共享工作树仍有大量既有未提交改动。
- TaskId db2ba09b-9cbe-4f5b-8af9-9ab0d68f30a8；RunId dc4f6e0f-d209-490a-be1d-d7d9df0489c7；trial live-database-cutover__AhqDyFL。

TB79 自主跨度 4h35m26.984s，321 次模型决策、1,052 次工具开始，原裁判 16/18、reward0。没有触及 400 决策或 8 小时上限。与 TB78 相比，完整参数额外重复占比只从 28.96% 到 28.61%；两窗任务轨迹和时长不同，不能据此证明因果降重复。少工具、Host0、普通 final 都不是长期稳定或业务验收证明。

## AGENT-1 / P1：活动操作未成为每轮持续可见的当前事实

原轨迹有 20 次 session start 请求，其中 16 次真实启动。process journal 证明复制进程 pid24069 的存活区间为 spawn325 到 exit894；pid28228 为 spawn423 到 exit895，存在真实重叠。另 cutover pid26726 从379到896，Agent只取得启动回执，未再以该 session 身份轮询。此前已经完成的切换之后，Agent还在 seq2765/3681 直接回退应用 authority 并继续复制。这些行为可能引入重复工作或竞态；本窗流量安全检查通过，没有据此声称数据丢失。

当前 [RoundExecutionSnapshot](../../../crates/agent-runtime/src/execution/snapshot.rs:28) 只投影 progress、资源、验证和 needs；[工作范围选择](../../../crates/agent-runtime/src/execution/snapshot.rs:45)来自指令与 Anchor 文本。[失败相关性](../../../crates/agent-runtime/src/execution/state.rs:2666)仅覆盖具有精确路径身份的部分失败域。process.session 的 registry 保有启动来源和子进程事实，但公开 schema 只有 start/poll/stop；每轮快照没有当前活动 session 清单。事实存在于工具侧，不等于模型每轮能稳定取得。

优化应沿既有 Core/dispatcher 公共契约，将同 Task 的 session_id、Core operation 身份、启动参数 digest、最后真实观察状态/时间、新输出及 output_pending 投影为有界当前事实。对可能重叠的启动显示既有操作与前置条件，模型先核对实际作用再选择复用、等待或新建；不同合法并发不能被程序名或标签误判为重复。不得创建第二套任务调度权威，也不得自动 kill、重启、重放未知效果或从标签推断成功。

验收建议：已有 session 的原 ToolObservation 被外置后，模型仍能取得当前身份；一个实际运行的有副作用操作不会因旧正文退出工作集而被盲目重启；自然退出、停止、未观察和输出未排空分别呈现。

## AGENT-2 / P1：需求、验证样本和实际运行版本未关联起来

Agent 能持续执行测试，但验证范围由临时脚本和叙述推动。它修改过 DDL 源码，却未核实既有数据库对象与新源码相同；多次检查搜索/新写入，但未闭合“新写入唯一词→搜索可见”这一行为链。最终 final(seq7991)报告测得的 p95 增量通过，原裁判却仍发现搜索遗漏和性能失败。这里的通用问题是：验证了某个样本/文件，不等于验证了任务要求及当前部署版本。

最终 checkpoint 的 acceptance_criteria/acceptance_coverage 均空，verification 为 pending/source_changed、required_for_completion=false。321 次决策中只有4次被接受的 Anchor 更新，全部只改 interpretation/plan/open_loops/next_action，verification_revision 始终0。普通 final 结束回合，Task仍 active、terminal_commit=false。

这不是 Core 放过了持久完成：[Task 验收契约](../../../crates/agent-runtime/src/task.rs:349)明确保留 host/operator 的 criteria 权限，[完成门](../../../crates/agent-runtime/src/task.rs:1057)拒绝无声明验收及 OperatorClosureOnly 的模型完成；[普通 final 路径](../../../crates/agent-runtime/src/actor/tools.rs:1229)本来就允许诚实汇报未完成工作。open_loops 或 next_action 也不能一概变成完成阻塞项。

应增加通用的需求到当前证据覆盖视图：明确哪些用户要求已由什么行为检查覆盖、输入/数据规模是什么、证据对应哪个源码和实际运行对象版本、哪些只是局部样本或模型计划。规划层可提出覆盖建议，只有可信 host 声明和对应证明可授权持久完成。运行对象可以是服务、数据库、容器或生成物，不把这道测试的 PostgreSQL/SQL 规则写进 Core，也不把隐藏裁判反馈导入 Agent。

验收建议：改变源码而未更新运行对象，覆盖仍为过期/未知；只检查 HTTP200、固定样本或读列表不能宣称覆盖新写入检索；收尾报告必须区分已实测、局部覆盖和待核验，而不扩大权限或强迫所有普通 final 继续无限执行。

## AGENT-3 / P2：历史观察取回缺少统一的时效封套

实际21次 Context fetch 全部成功。seq6881取回 session144b 的旧 running 观察，而该 session 已有退出事实；seq6884与6887分别取回 postgres/ready 和 mysql/ready 的历史状态。二者在正文中并列出现，取回不是重新观测世界。

[当前 fetch 渲染](../../../crates/agent-core/src/kernel/mod.rs:825)头部有 kind/scope/id/source/path，缺少统一的原观察时间、原 operation/world 身份和“历史/当前性未知”说明。现有文件资源有效性及 execution evidence currentness 并不能自动覆盖任意历史业务输出。没有思考记录，不能断言这些旧观察导致了模型忘记或倒退；能确认的是时效呈现不足。

建议给历史工具观察保留来源身份与原观察时间/版本，能判过期则标过期，不能判则标当前性未知。一次 fetch 或消费 ACK 不能刷新业务事实。已经解决或被同对象新版本证据取代的诊断，应退出热工作集；仍未解决的相关失败要保留；历史正文按引用/版本保护继续外置，物理删除另行处理。

最终 access_fetches=0 是应用访问打戳计数，不是调用次数；强 consumption_ack 下弱 Fetch 可不替换打戳。本次没有“Context从未取回”的缺陷结论。

## AGENT-4 / P2：重复错误已有提示，但缺少可靠的条件式修复收敛

Git环境不可用仍发生13次 status、10次 diff 失败。seq6994/7085/7303三次将任务进度字段传给 context.manage，缺 op 被 schema 拒绝；收到的 repair_shape 只解释当前工具参数，没有帮助模型稳定回到任务进度工具。这三次完整参数各不相同，却是同一种角色误用。字节级重复计数捕获不到这种语义重复。

现有 [恢复建议](../../../crates/agent-runtime/src/execution/state.rs:1568)已经提供重试条件、Git替代路径和有限相关性排序；[Prompt预算](../../../crates/agent-runtime/src/prompt.rs:1675)会优先保留有界建议，不能未经实际证据就说提示被截断。最终失败表29条、overflow0，旧“最早32条挤掉新问题”的原因不适用于本次。最终 actions_since_delivery_advance=202，提示确实未保证收敛，但该数字也受保守观察分类影响。

优化应记录有界的“错误类别＋目标/前置条件＋已经给过的修复方向”，把下一步从泛泛的再试变成核对条件、修正工具角色/参数、再执行对应检查。把既有 Git 不可用作为有条件的环境事实，环境未变化且任务不需历史时用已有 fs 工具。不能直接代模型执行修正后的有副作用请求，也不能仅凭重复计数拒绝所有合法读取。

诊断生命周期应分开处理：匹配成功/可信新版本证明其已解决，才终结该诊断；与当前任务无关但尚未解决的诊断退出前排，仍保留来源；任务相关的未解决诊断继续可见。时间旧、lease冷却或新的无关 exit0 都不能使其自动变成已解决。原未知供应商预约也不属于可丢弃的提示噪声。

## AGENT-5 / P2：检索契约与长用户回合的配合需要改善

TB79在一个用户回合中执行321次决策。6次 Context search 都用较长叙述查询并返回无匹配，加上2次 capability search，耗尽共享8次搜索额度；随后 seq6776-6778执行前拒绝。模型已有已知 item_id 可 fetch，但目标发现始终没有命中。search失败、inspect误用和 task/context角色混淆共同增加长任务成本。

[Discovery上限](../../../crates/agent-contracts/src/discovery.rs:27)和[重置位置](../../../crates/agent-runtime/src/actor/turn.rs:481)是刻意的用户回合预算，不是漏重置 bug。应先改善短查询、类型/来源筛选、已知描述符分页及直接取回的指导，并验证低成本目录恢复。若需要按阶段分配搜索额度，应在明确固定总预算内做行为实验，不能每次模型决策自动补额度或遇到空匹配就默认加预算。

## 重复、失效和轮询的正确解释

完整参数额外重复301次：fs.read134、fs.list44、process.run34、session67、git.status12、git.diff9、capability1。其中许多轮询、外置正文取回和版本重验证具有合理用途。

session f785 实际39次轮询，35次 wait_ms=0，38次没有新输出；相邻轮询中位间隔55.103秒，最短9.878秒，最长697.065秒。因此不能把35次一概称为忙轮询；可以优化为根据真实进展/静默/有限或持续任务选择有界等待。

535次 world_invalidated_unknown 分别紧随431次 process.run、16次 session start、88次 session poll。当前 [session事实](../../../crates/tool-runtime/src/tools/session.rs:982)保守声明 may_mutate=true，因为活着的子进程可能改变工作区；[前沿分类](../../../crates/agent-runtime/src/execution/freshness.rs:315)因此不把任意命令输出当可证明交付。不能为了减少重读把未知命令改成只读，或把 stdout/exit0直接升级为验证证明。更可行的是提供有明确契约和来源的观察/验证能力，让需要重验证的范围更精确。

## 优先实施顺序与本次交付

1. 活动操作身份/状态的有界当前投影，同时保留历史观察时效；先解决重复启动和阶段倒退风险。
2. 需求、样本、运行版本的验证覆盖；避免持续做局部检查却过早报告整体成功。
3. 同类错误的条件式修复与诊断退出热工作集；随后优化目录检索和自适应有界等待。

这些是待实施的 Agent 切片，不是已完成修复。先用隔离、确定性的行为回归验证活动 session 外置、版本失效、同类参数错用、Git环境不变及合理等待，再考虑另行授权的固定付费窗口。无需为这次审查重跑旧实验。

正面证据仍成立：同 Task 自主修复DDL引号/dict适配/bytes键；StageA 5,645,812次请求尝试 hard/transport0；供应商两次失败按原 durable 零交付许可恢复，未知263084/49152保留；SSE本窗未复发；普通 final 未伪装成持久Task完成。它们证明部分边界与修复能力，尚不足以验收长期稳定自主收敛。

[机器证据](TB79_REPOSITORY_AGENT_REVIEW_20261010.json)保存原日志/hash、14项源码一致性、最终状态、原process journal身份、检索和角色误用序号、轮询分布。派生解析器：[review_repository_agent.py](../../../target/tb79-trajectory-review-20261010/review_repository_agent.py)。本次只增加独立审查材料与CURRENT/NEXT范围说明，没有改源码、候选、原final/receipt/checkpoint、自动化或Docker资源。
