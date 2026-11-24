# TB275 通用 Agent 的伪全双工可行性与设计

2026-11-20，Windows，共享工作树 `codex/tb194-bounded-continuation`，HEAD `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。本次交付为代码审查与设计。下文把实测行为、源码判断和待实施方案分别标明。

**建议在 Runtime 实现。** 目标是让用户在 Agent 输出、执行工具或等待审批时继续发消息。主模型每次基于一份确定的输入做决定，同一任务在任一时刻只有一个可以推进工作的决策。用户应当能按收据找回发给原任务的纠正，看见从哪一个动作起采用了它，也能查到工具已经造成的效果。这条路径可覆盖一次请求接收固定消息的模型接口。语音领域已有能并行建模双方音频流的专用模型。通用编码 Agent 仍要在 Runtime 解决权限、文件修改和进程恢复。[模型传输接口](../../crates/agent-contracts/src/model.rs#L1386) · [Moshi 原始论文](https://arxiv.org/abs/2410.00037)

## 五个决定设计的观测

| 场景 | 本轮实际观测 | 对使用者的含义 |
| --- | --- | --- |
| 流式回复中纠正写入 | 真实 `agent-host` 的订阅端收到首段文字时，回环 HTTP 响应仍未结束。另一个控制连接发“只解释，别改文件”，约 7.7 ms 收到 `Queued`。第二条收到 `QueueFull`。释放旧请求后，原方案的工具被派发，测试客户端按正常审批通道放行，文件实际写入。前三个模型请求携带纠正的情况分别为无、无、有 | 此样本中，快速回执早于实际生效整整一个工具动作和一次模型决定。没有绕过审批。 |
| 排队后强杀 | 另一独立命名会话先收到流式文字和 `Queued` 回执，在响应仍被挂起时强杀宿主。重开后仍是原 Task，`work.continue` 成功，恢复请求没有纠正文。原运行已读到的排队回执未恢复为待处理输入 | 目前只可承诺内存排队。密封正文或审计痕迹单独存在，都不足以恢复待处理意图。 |
| 已绑定的纠正投到另一任务 | 在显式配置 `EvidenceRequired` 的真实 Runtime 组合中，先给任务 A 入队纠正，再放行 A 已具备验收证据的完成提议。同一个 `input_id` 在 A 上记为 `Queued`，在新任务 B 上记为 `Applied`、`Consumed`、`Archived` | 这是现有定向纠正契约的缺陷。普通消息原本允许在旧任务闭环后开始后续工作，定向纠正必须保留自己的目标。默认 `OperatorClosureOnly` 下普通 final 不会触发这一自动关闭场景。 |
| 效果正在提交 | 受控工具已进入 Core 提交，在夹具中停住 308 ms。期间发出的状态查询和纠正均未返回，释放后提交恰好一次，两条命令才返回 | 即使模型调用已经移出 Actor，慢提交仍能占住命令循环。这个时间是夹具主动持有的时长。 |
| 同一连接的旧文本迟到 | 向实际桌面 ViewModel 的事件入口投递 A 的取消、B 的开始及首段文字，然后投递仍标注 A 代际的迟到片段。断言在 B 的 `AssistantMessageRow.Text` 中发现了 `LATE_OLD_FRAGMENT`。这是客户端事件夹具，未启动图形窗口 | TUI 已有按轮次、操作和代际过滤的实现，桌面在合并字符串前丢失了这些标识。频繁打断会直接影响用户读到的回复。 |

第一场的同一运行中，日志序号为 `18 Queued → 26 旧工具开始 → 28 旧工具成功 → 49 旧回合完成 → 51 Applied`。跨任务场景的同一输入在序号 29 入队、序号 53 换任务应用。时间样本只说明有无因果先后，不代表 P95 或供应商服务时延。[排队与排空](../../crates/agent-runtime/src/actor/lifecycle.rs#L806) · [重绑任务的位置](../../crates/agent-runtime/src/actor/turn.rs#L547) · [效果提交](../../crates/agent-runtime/src/actor/tools.rs#L1526) · [桌面事件入口](../../apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs#L1170)

## 代码覆盖与现有边界

从工作树中 20 个 crate 的 `src`、桌面和 .NET 客户端源码目录检索 469 个 Rust、C#、AXAML 文件，按输入、事件流、取消与效果、恢复与重试四组符号找到 50 个不同文件。再沿调用方检查存储、回放、进程、Context、会话和测试。完整核对了实时输出 sink、输入排队与排空函数、定向准入、迟到结果身份比较和桌面文字合并器。大型 Actor、Core、宿主及客户端文件按相关函数核对。检索范围包含测试辅助实现，逐段阅读集中于上表所述行为及下列入口。

| 链路 | 现有实现及边界 |
| --- | --- |
| 宿主、协议及客户端 | `work.subscribe` 与请求响应共享串行写帧，后台转发可以和新的命令交错。单连接请求循环仍逐条等待路由，慢消费者会被断开。一旦重订阅游标不同于当前水位，现有路由要求快照重同步。快照包含任务、活动回合等事实，缺少逐条待办纠正及其结果。桌面忙时发送框走 `steer`，空闲时走 `submit`，界面上的同一会话可以容纳多个 Task。[宿主写帧与分发](../../crates/agent-host/src/lib.rs#L1214) · [订阅](../../crates/agent-runtime/src/platform/work.rs#L1124) · [桌面输入路由](../../apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs#L2132) |
| 输入、控制与身份 | `WorkSteerRequest` 有可选的 `expected_task_id`。Actor 在接收时校验目标。公共回复给任务和状态，缺稳定的客户端纠正 ID、服务端输入 ID 和按 ID 查收据的入口。消息投递超时可能是结果未知。.NET 连接层保留这一语义，桌面纠正的通用异常提示却显示“指令没有送达”。`work.submit_result` 的精确查询可作接口参照，其现有提交去重记录有自己的生命周期。[协议](../../crates/agent-platform-protocol/src/work.rs#L604) · [Actor 准入](../../crates/agent-runtime/src/actor/turn.rs#L173) · [客户端重连](../../clients/dotnet/Agent.Client/ResumableSession.cs#L431) · [错误提示](../../apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs#L2256) |
| 调度与 Context | Actor 的命令和操作结果通过不同通道进入同一个循环。`advance_turn` 会优先派发已有工具队列，再准备下一次模型决定。`drain_queued_user_input` 在 `turn.is_some()` 时返回，因此多轮工具链可以一直占用同一回合。应用新指令时另有 Context ingest、维护、回滚及命名会话持久化屏障。普通对话、续跑同一指令、显式替换要求有不同语义。[Actor 循环](../../crates/agent-runtime/src/actor/mod.rs#L1849) · [推进下一步](../../crates/agent-runtime/src/actor/turn.rs#L756) · [指令应用及检查点](../../crates/agent-runtime/src/actor/maintenance.rs#L628) · [来源历史](../../crates/agent-runtime/src/directive_history.rs) |
| 模型与输出 | 每次 `complete_stream` 接收已组装的请求、取消标记和输出 sink。非流式后端可在完成时桥接为一个片段。实时 `ModelDelta` 带轮次、操作及代际，复用日志水位，工具参数增量留在适配器内。最终工具调用由完整模型结果进入 Actor。公开输出后的同流重试已有阻挡，缓冲重试会延后可见输出。[请求与传输](../../crates/agent-runtime/src/actor/model.rs#L2419) · [实时 sink](../../crates/agent-runtime/src/sink.rs) · [重试](../../crates/provider-openai/src/retry.rs#L855) · [TUI 的代际检查](../../crates/agent-tui/src/state.rs#L1400) |
| Core、审批与外部效果 | 每个工具取得确定的身份、参数摘要及授权。Actor 比较回合、操作及代际，Core 独立核验 epoch、lease 和提交资格。取消已有耐久确认，预备效果仍须回滚，已发生的效果须保留，结果不明须对账。交互审批按请求 ID 与取消令牌处理。子进程终止有单独的回收结果。[过期结果](../../crates/agent-runtime/src/actor/tools.rs#L1109) · [Core 提交](../../crates/agent-core/src/port.rs#L721) · [审批](../../crates/agent-core/src/approval.rs#L137) · [进程回收](../../crates/agent-process/src/supervisor.rs#L407) |
| 日志、命名恢复与费用 | 排队发普通 append 事件，存储另有独立的 flush 屏障。当前 checkpoint 不含待办槽，回放只把 `Applied` 的用户输入重新送入 Context。命名会话按检查点和 Core 权威恢复。模型旧响应即使失去业务效力，已知用量仍单独结算，未知用量继续保留。[事件持久化](../../crates/agent-core/src/authority.rs#L79) · [检查点](../../crates/agent-runtime/src/checkpoint.rs#L775) · [命名会话](../../crates/agent-compose/src/sessions.rs#L344) · [回放](../../crates/agent-replay/src/lib.rs#L296) · [请求账务](../../crates/agent-runtime/src/actor/model_attempt.rs) |

## 建议的产品行为

| 用户动作 | Runtime 接收后的行为 | 何时可对用户说已经生效 |
| --- | --- | --- |
| 问“做到哪了” | 从最近已确认的任务、步骤、待批和验证状态生成进度答复，展示修订或时点。仅需事实的查询可直接返回。确需语义解释时可另外使用只读上下文和单独预算 | 返回快照即可回答当前已知状态。普通查询不推进指令修订、不触发验证或共享记忆写入 |
| 补充材料或纠正下一步 | 收到用户正式发送的整条输入后持久入队。允许正在生成的请求自然返回。在接纳它的工具提议、派发下一项工具、交付最终答复或关闭任务之前检查待办。已过时的未派发调用如实结算为未派发，重新组装新决定 | 先给“已收下”。任务上的新指令和应用水位一起落盘时给“已应用”。如要展示“已进入模型请求”，还须将该输入 ID 和修订绑定到实际发送的最终请求 |
| 明确要求立即打断、暂停或取消 | 优先建立针对原任务及活动操作的停止边界。等待审批可撤回，已在提交的动作按原身份结算，运行中的进程按原操作监督回收。建议暂停时冻结该任务的待办，恢复时按原顺序处理，撤销单条待办按输入 ID 操作。现有 `cancel_turn` 成功后会尝试排空待办 | 建立围栏前显示“正在请求停止”。围栏成立、在途动作和清理状态已确认后给相应结果。已提交的文件或外部请求列为已发生 |

例如 Agent 正在解释准备如何修改配置，用户补充“只分析，别写”。理想轨迹应当允许先收到这条消息，再在任何尚未派发的旧写入前采用新要求。如果写入已经越过 Core 的提交边界，则先告诉用户哪一项已生效，然后停止后续写入。竞态按服务端接收记录、派发和提交的先后裁决。界面按键时间用于测量体验。首版用明确的用户动作区分查进度、改方向与暂停，正文作为用户输入传给模型。键入中的草稿不参与调度。进度答复可以并行，一个具有执行权的主决策仍由 RuntimeActor 驱动。

## Runtime 设计与实施次序

1. **先修目标绑定与收据。** 在队列里保留输入来源路径和不可变目标。定向纠正在排空时重新核对原 Task，把检查放在推进 epoch 和隐式建任务之前。任务已经结束就以原 `input_id` 终结为“目标已关闭”。原来的普通下一条对话保留其跨回合语义。为定向输入增加客户端稳定 ID、正文摘要、服务端输入 ID 和可查询处置。去重按命名会话、任务和客户端 ID，跨宿主重启保持。相同 ID 相同正文返回原收据，正文不同返回冲突。可选的预期回合、指令修订让多个客户端能够发现过时编辑。
2. **用现有任务和检查点实现可恢复收件箱。** 建议按命名会话保存小型、可顺序读取的输入记录，每条带目标 Task、接收序号、完整正文的密封引用和摘要。复用现有存储与同步原语。正文和接收记录均通过持久化屏障才回复可恢复的 `Queued`。检查点把已应用的输入前缀与 `TaskDirective`、原有任务状态一起提交。重启先恢复并核对 Core，再从检查点记录的应用水位接续，跳过已经应用的输入。收据事件用于观察，投递记录只管理输入生命周期。保留仍被待办与检查点引用的正文及去重证据。读不到来源或目录不完整时维持待核对。容量同时按条数和字节限流，并返回具体状态。
3. **在决策边界采用纠正，保留单一执行权。** 将待办检查集中在 Actor 的模型结果接纳、下一项工具准入和终态提交入口，沿用 `TurnFrame`、`ExecutionState`、`TurnActionBatch` 和 Core 代际。使用同一 Task 的新决策，保留已完成工具的真实结果、原约束、证据和剩余预算。不能虚构旧工具的结果来凑协议配对。旧的、未派发的提议明确作废。部分已派发的批次逐项结算。用户明确要求打断时优先取消旧生成并冻结后续派发。撤回旧审批或回滚预备效果失败时保持恢复围栏。一次边界可处理多条有序补充，逐条保留来源、替代及处置记录。
4. **分开显示进度、旧草稿和新答复。** 命名会话的快照或查询应能补回待办与处置。桌面在合并文本前按 `run_id + turn_id + operation_id + generation` 分桶，丢弃失效片段，终态只关闭对应草稿。现有 `AssistantMessage` 只带正文，`TurnCompleted` 没有回合字段。若支持同连接交错答复，新协议还应让正式答复和终态明确关联到对应消息或回合。队列压力允许合并实时显示，关键收据要能重建。将“回执未知”“目标已关闭”“已收下”“正在停止”映射到明确的协议状态。保留普通 `UserMessage` 的后续任务语义，定向 `steer` 始终绑定原任务。新字段或新操作通过协议协商接入，Rust 和 .NET 共同验证。[事件契约](../../crates/agent-contracts/src/event.rs#L365)
5. **消除控制通道可见的阻塞，再决定是否增加并行解释。** 慢提交可放在现有 Actor 操作通道的后台工作中，最终结果仍由同一个 Actor 和 Core 按原操作身份结算。提交中收到纠正可以持久排队，不能提前宣布中止成功。接收、查询与控制不应被慢订阅者或同连接的长请求长期挡住。若需要工作中即时长篇问答，另设受限的只读解释请求，标注它读取的版本并独立记账。首版用状态快照就能覆盖“还在跑吗、做到了哪一步、等谁确认”。

## 收益、代价和验收

- **收益。** 普通文本推理后端也能支持途中交互。在落笔前改方向可省掉无效工具操作和验证。输入 ID、指令修订和动作身份共同说明故障发生时系统采用了哪条要求。状态查询走快照还可减少纯进度问答的模型调用。
- **代价。** 可靠回执增加写盘和恢复复杂度。每条短消息都打断模型会重复预填、增加账单、减少稳定前缀命中，连续输入还可能使任务一直无法推进。默认在决策边界集中处理，紧急打断显式触发。供应商在取消时仍可能产生费用，原任务的截止时间和已花预算继续生效。
- **作用域。** 工具输出、检索结果、项目记忆和协作者建议仍是证据。用户改变范围也须遵守实际工具授权。当前查询不应被误存成项目约定。只有已经应用的指令进入任务上下文。多个会话可同时改同一文件，原 Task 的围栏只管本会话操作，仍要核对源码修订。
- **首批验收。** 同一个有回复的请求在持久化前后、应用前后及工具提交前后分别强杀。同输入只应用一次，错任务投递为零。并发补充、更正及旧版本重发逐条可查询。将已获准但未执行、已在执行、已经提交、效果未知分别测试。新围栏之后的旧代际新增派发数应为零，不确定的外部效果自动重试数应为零。
- **产品验收。** Windows、Linux 与断线重连客户端均跑“流式输出时投递、第二条补充、明确暂停、再次续跑”。注入晚到旧文本并要求新消息串入数为零。用持有提交的夹具验证能在释放前返回诚实的接收或进度状态。分别记录从提交到耐久收据、到应用、到新版首段输出的 P50/P95/P99，同时记录无效模型请求、额外 tokens、缓存读写、重复工具执行及独立任务验收。一次回环延迟无法证明线上收益。

## 执行证据

Windows 本地的既有 Rust 目标通过 382 项。其中 Runtime 纠正、流式和组合取消分别为 7、9、7 项，宿主两个旅程目标和两个单项合计 12 项，Core 179 项，供应商重试 50 项，平台协议 54 项，回放 63 项，TUI 旧代际过滤 1 项。外部推理调用为 0。

```text
cargo test --locked --offline -j 2 -p agent-runtime --test actor steering::
cargo test --locked --offline -j 2 -p agent-runtime --test turn stream::
cargo test --locked --offline -j 2 -p agent-runtime --test turn combined_cancel::
cargo test --locked --offline -j 2 -p agent-host --test host_process_variant --test host_t7_journey
cargo test --locked --offline -j 2 -p agent-host --test host_e2e subscriber
cargo test --locked --offline -j 2 -p agent-host --test host_e2e subscribe_delivers_runtime_events
cargo test --locked --offline -j 2 -p agent-core --lib
cargo test --locked --offline -j 2 -p provider-openai --lib retry::tests::
cargo test --locked --offline -j 2 -p agent-platform-protocol -p agent-replay --lib
cargo test --locked --offline -j 2 -p agent-tui --bin agent-tui superseded_generation
dotnet test clients/dotnet/Agent.Client.Tests/Agent.Client.Tests.csproj --no-restore --filter "FullyQualifiedName~EventStreamTests|FullyQualifiedName~LongFlowControlContractTests|FullyQualifiedName~WorkbenchContinueCancelTests|FullyQualifiedName~WorkbenchBackpressureAndIdempotencyTests"
python -B scripts/doc_consistency.py
```

自编探针在工作区外保存，临时 Cargo 和 .NET 测试入口执行完即移除。原生探针由 `python -B C:/Users/Ye_Luo/.cache/codex-tb275/run_probes.py` 从仓库根目录运行。记录 `native-probes-28c53cf3.log` 内有实际运行、操作、输入 ID 和序号。显示层探针为同目录的 `run_view_probe.py` 与 `view-probe.log`。上述在途消息和旧草稿均用确定性输入构造，模型服从能力、真实费用及 Linux 原生表现留待产品验收。

原有 .NET 事件、控制、背压和幂等四组选测 34 项，33 项通过，`Typed_not_applied_releases_a_rejected_submission_identity` 单独重跑仍失败。已知拒绝处理会清空输入框，测试的第二次空输入没有提交，却索引第二个提交 ID。这与新增旧片段探针失败是两个独立观测。[提交状态清理](../../apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs#L1446) · [原测试](../../clients/dotnet/Agent.Client.Tests/WorkbenchBackpressureAndIdempotencyTests.cs#L347)
