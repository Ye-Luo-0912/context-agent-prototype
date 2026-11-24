# 当前任务需要哪些证据

2026-11-23，审查 `codex/tb194-bounded-continuation` 的共享工作树，基线 HEAD 为 `ca9a83af`。**建议先改 Runtime 用验证回执引导下一次决策的方式，再用跨阶段任务检验工作集选择。** 同一份合格源码、同一组验证事实，只交换配方顺序，就会改变宿主给模型的收尾建议。[本次逐项证据](agent-design-20261123/evidence.json)

## 设计上值得保留的部分

仓库的核心假设是，长任务可以靠一个持续更新、有界、能查回原文的工作集推进。模型决定下一步查什么、试什么。RuntimeActor 维护用户当前方向、任务修订和回合边界，Core 处理权限、副作用及提交恢复，ContextEngine 负责选择和取回证据。这套分工使模型可以推翻自己的设想，也使宿主可以独立确认到底运行了什么、哪份答复已经提交。普通答复与持久任务关闭已经有各自的契约。[架构](../ARCHITECTURE.md) · [执行模型](../EXECUTION_MODEL.md) · [工作集契约](../../crates/agent-contracts/src/context.rs#L3815) · [模型策略](../../crates/agent-contracts/src/default-agent-policy.md)

## 一个会改变模型下一步的顺序效应

四个独立的原生 `agent-session` 工作区均从相同的计费缺陷开始。本机回环提供脚本化模型动作，真实文件工具完成同一处修复，两个真实验证子进程分别检查当前公开 CLI 和额外的撤回规则。两条配方同时可见，两次验证之间没有写入。四份交付文件的 SHA-256 相同，进程外 CLI 裁判分别通过 46/46。[裁判](progress-guidance-20261122/grade_meter.py) · [四组结果](agent-design-20261123/evidence.json)

| 配方执行顺序 | Dynamic 的状态 | Rolling 的状态 | 两个引擎送到模型的指引 |
|---|---|---|---|
| 当前要求通过，再运行扩展失败 | `failed` | `failed` | 评估对用户要求的覆盖 |
| 扩展失败，再运行当前要求通过 | `current` | `current` | 若覆盖用户要求，现在提交最终答复 |

两组都有当前配方的通过回执和扩展配方的失败回执。紧接验证的请求还能看到两条配方及其用途。再普通读取一次 `review.txt`，并列的配方提示消失，表中状态及指引仍在。四组都报告 `exact_host_pass=false`，均无宿主验收条目或模型声明的检查项。这一实验测到了发给模型的信息和建议发生变化，对模型是否采纳建议及持久任务是否获准关闭均未作推断。[最近配方的呈现条件](../../crates/agent-runtime/src/recent_work.rs#L16) · [最终答复提示的条件](../../crates/agent-runtime/src/prompt.rs#L3826)

执行状态会在成功的验证后清除 `failed_open`，失败会再次置位，`validity()` 还检查最近一次验证是否成功。仓库已有按验收条目、覆盖域、声明版本和工作区版本绑定的回执。`acceptance_receipt_fact` 也先检查总体状态为 `Current`。有正式必需条目时，额外配方失败会怎样影响条目和关闭判定，值得单独做行为测试。[成功与失败的记录](../../crates/agent-runtime/src/execution/freshness.rs#L402) · [总体状态](../../crates/agent-runtime/src/execution/state.rs#L1061) · [条目回执解析](../../crates/agent-runtime/src/task.rs#L1355)

这里还有一处直接关系到模型自主性的设计选择。`open_loops` 表示确实未完的工作，非空会阻塞持久关闭。`next_action` 是可替换的建议，带来源的任务笔记也以模型主张呈现。对“撤回是否也值得支持”这样的想法，可以记录已有观察、保留下一步探查的自由，等用户将它列为当前要求再纳入验收。现有回归已核实开放事项和建议对关闭有不同影响。可以直接利用这一区别来鼓励探索。[锚点字段](../../crates/agent-runtime/src/task.rs#L392) · [任务笔记投影](../../crates/agent-runtime/src/prompt.rs#L819) · [关闭判定回归](../../crates/agent-runtime/src/task.rs#L4847)

## 工作集节省了什么，又漏了什么

当前版本离线重跑了 `agent-replay --facts` 的七个场景。在 24 轮跨文件重构中，动态策略的输入估算为 87,783，追加和滚动策略分别为 634,632 和 485,270。动态策略满足了 4 次规定可见机会中的 3 次，另两者均为 4/4。在切换任务、替换设计决定、完成后转入无关任务三个场景，动态策略都排除了规定不应带入的旧内容，另两种策略各有一次违规。`high_volume_irrelevant_output` 没有声明关键事实。以上输入量仅由固定系统提示和工作集估算构成。[事实定义与计分](../../crates/agent-replay/src/facts.rs#L88) · [估算口径](../EXPERIMENTS.md) · [各场景数据](agent-design-20261123/evidence.json)

第一处漏项出现在第 24 轮。当前消息指向 `src/auth/token.rs`，夹具另外要求此前从 `src/auth/login.rs` 读到的 `fn handle_21()` 仍然可见。我分别重建该轮三次决策前的状态。三次的工作集正文和前景正文都没有函数，三次都保留了文件路径和对应的目录引用。通过公共 `search_external_report` 按路径查询，再 `fetch_external`，三次都取回了含该函数的正文，状态均为 `Resident / Live`。已测到的是选入正文与能够查回之间的差别。模型能否自行判断这次需要跨文件查证、能否从多个候选里选对记录，仍须用实际决策检验。[重构事件](../../crates/agent-replay/src/scenarios.rs#L325) · [公共搜索与读取](../../crates/agent-contracts/src/context.rs#L4059) · [三次决策的观察](agent-design-20261123/evidence.json)

不同入口已有明确的选择。TUI 和 `agent-session` 设置省略策略时使用 Dynamic，`agent-host` 省略参数时使用 Rolling。下一次跨入口对照应记录实际生效的策略。仓库既有的 A/C 供应商实验覆盖 12 个样本，隐藏交付检查全过，按运行终态统计是 11/12。工作集更小并未在每个样本上降低模型总输入。[TUI 默认值](../../crates/agent-tui/src/args.rs#L57) · [会话设置](../../crates/agent-tui/src/operator_settings.rs#L38) · [宿主选择](../../crates/agent-host/src/main.rs#L282) · [既有跨策略实验](../../crates/agent-eval/evidence/context-mech/REPORT.md)

## 缓存应怎样参与优化决策

本次四个会话共生成 28 份回环请求。规范化后，系统消息和工具数组各只有一种摘要，变化发生在任务和工具消息中。上次 Magpie 实际转发了 14 次，我将每份用量回执与原生事件逐条核对。其中 12 份 WorkBuddy 额度回执的嵌套缓存读数与 `prompt_cache_hit_tokens` 相同且为正，而 `cached_tokens` 与 `cache_read_input_tokens` 均为零。原生事件保留了正数，12 次都未标为无效。当前 SSE 解析能标记它支持的两个字段互相冲突的情况，对应回归已通过。这批原始字段代表的实际结算语义仍待供应商口径确认。比较时可以保留同一路由的输入、输出、请求数及其额度单位，将有歧义的缓存比例标为未知。调整工作集时优先核对能否交付，再比较每次合格交付花了多少请求和额度。[本次逐条核对](agent-design-20261123/evidence.json) · [适配器处理](../../crates/provider-openai/src/sse.rs#L314) · [既有额度与最终答复证据](ONE_DECISION_FINAL_REPLY_20261123.md)

## 下一步的验收顺序

1. **先让收尾建议能说明它依据哪项当前要求。** 沿用 `TaskAnchor`、现有验收条目与 `VerificationFact` 的配方身份、修订、指令及工作区版本。对有可信绑定的要求计算覆盖情况，同时列出探索结果。缺少绑定时展示两项观察，将它们与当前要求的关系保留为未知。保留最近一次调用的真实成败。模型仍可任意选择允许的工具、提出替代解释或检查扩展，硬性要求只能按已有权威更新。验收覆盖两种顺序、必需配方失败后另一个配方成功、修改源码使旧回执失效，以及冷恢复。相同版本及相同事实集合下，当前要求的覆盖判定和收尾建议应一致。
2. **用同一 Task 的两阶段任务检验工作集是否帮助判断。** 第一阶段要求交付当前 CLI，第二阶段由用户明确加入撤回规则，并在进程重启后提供一条能区分两个解释的新观察。先前的扩展失败可以提示调查，新要求应按当前源码重新验证。让模型自行选工具与验证方法。分别记录它能否找到有区分力的证据、是否因此改变判断、是否越界修改、独立验收和最终答复是否成功。A/B/C 使用相同题目、预算和裁判，Magpie 保持自动路由，记录实际上游。只有当模型确实因证据难以发现或读取而反复失败时，再针对选择、目录提示或召回排序做局部优化。假设条数不能说明模型用过反证。
3. **把可比的成本纳入同一验收。** 保持系统与工具稳定前缀，在可变的任务进展部分呈现简短证据。记录实际请求前缀、同路由的供应商用量与分单位的额度，并区分全新在线采样、历史响应回放和本地脚本。上次终版在第 14 次真实决策的离线回放中交付了完整答复，仍缺该终版的独立在线成功率。[上次交付记录](ONE_DECISION_FINAL_REPLY_20261123.md)

## 审查范围与复验

完整阅读了仓库约定、后端路线、执行模型及默认模型策略。对总架构、当前任务入口、Runtime、Core、Context、replay、Provider 和相关测试按上文链路局部阅读。运行了以下定向检查，新增外部供应商请求为 0。全工作区 CI 和跨模型成功率不在本次测量内。

```text
cargo build --locked --offline -p agent-tui --bin agent-session
cargo run --locked --offline -p agent-replay -- --facts
cargo test --locked --offline -p agent-conformance --test dependency_boundaries
cargo test --locked --offline -p agent-runtime --lib completion_readiness_requires_a_live_claim_for_every_criterion
cargo test --locked --offline -p agent-runtime --lib completion_readiness_rejects_open_loops_but_not_advisory_next_action
cargo test --locked --offline -p provider-openai --lib conflicting_chat_cache_aliases_are_retained_and_excluded_from_statistics
```

依赖边界 3 项、条目验收和开放事项的回归各 1 项、缓存字段冲突回归 1 项均通过。两组顺序在两个引擎上各跑一次。复现顺序效应可在全新会话依次读取并修复 `meter.py`、按表中顺序运行两条配方、读取 `review.txt`，分别截取第二条配方执行后、再读完文件后的下一次模型请求。工作集诊断逐一在第 24 轮每个 `ContextPrepared` 之前截断同一轨迹，以原输入和 12,000 token 预算调用 `materialize`，再按路径查询并读取候选。该机的驱动脚本、原始请求和复现实例在 `target/prompt-behavior/design-review-20261123-013320-444`，审查摘录保存在仓库内。[证据与源码摘要](agent-design-20261123/evidence.json)
