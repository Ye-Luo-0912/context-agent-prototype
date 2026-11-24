# TB273 Runtime 上下文与记忆审查

2026-11-20，Windows，共享工作树 `codex/tb194-bounded-continuation`，HEAD `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。本轮追查同一任务重启后能从哪里继续，以及另一个会话接手时能相信上一会话的哪些发现。

## 本轮修复

Runtime 在发送模型请求前合并执行状态与笔记的来源检查。过去，模型思考期间另一会话编辑了文件，随后调用 `task.notes list` 并指定 ID，详情会复制上轮摘要的检查表。已有路径被跳过，工具会告诉模型源码仍匹配。用真实临时文件复现，旧代码实际返回 `SourcesUnchanged`，预期为 `SourceChanged`。

现在只有显式按 ID 读取的详情从空检查表开始，按该笔记去重后的来源和当前截止时间查询。回归覆盖改写、删除和截止时间已到，分别得到 `SourceChanged`、`SourceMissing`、`NeedsRevalidation`。起始回合与前两个详情请求各查询一次文件修订，到期的请求直接返回待复核。全量列表继续使用本轮可用检查做摘要，工具参数说明注明两种查询的代价和时点。[Runtime 快照](../../crates/agent-runtime/src/execution/task_notes.rs#L89) · [详情入口](../../crates/agent-runtime/src/actor/task_notes.rs#L359) · [真实文件回归](../../crates/agent-runtime/src/actor/revalidation/tests.rs#L132)

## 从用户任务到下一次模型决策

| 部分 | 核实的行为 | 执行者实际会遇到的事 |
| --- | --- | --- |
| 宿主和 ContextEngine | `agent-host` 未指定策略时选择 Rolling。Rolling 对每个要求进入提示的正文锚点报告缺失。Dynamic 可按资源身份物化正文、区段或具体缺项。命名共享工作区才绑定项目目录。 | 两种策略都可使用 Runtime 笔记，但“拿到一条笔记”和“下一次请求含有必需源码”要分别验证。隔离工作区也不能凭目录名继承跨会话发现。[宿主](../../crates/agent-host/src/main.rs#L252) · [Rolling](../../crates/context-baselines/src/shared.rs#L258) · [Dynamic](../../crates/context-simple/src/materializer.rs#L177) · [会话绑定](../../crates/agent-compose/src/sessions.rs#L67) |
| Runtime 最终请求 | 当前指令、任务锚点和验证状态由 Runtime 组装。窄窗口下可选笔记让位于必需证据。消费回执根据最终保留的项目和精确文件区段生成。 | 应按实际发给模型的内容统计重读。发现了文件名、计划读它或索引命中，都没有给模型呈现对应的源码区段。[笔记投影](../../crates/agent-runtime/src/prompt.rs#L712) · [最终裁剪](../../crates/agent-runtime/src/actor/model.rs#L1727) · [消费回执](../../crates/agent-runtime/src/actor/model.rs#L2231) |
| 任务笔记和恢复 | 每个任务最多 16 条，每条可绑 1 至 4 次观察。摘要最近优先，最多 4 条、序列化后最多 4096 字节。正文和来源随任务检查点恢复。写笔记的审计事件只含任务、笔记 ID、修订号。 | 较早但仍有效的失败原因可能排在模型看不到的位置。已确认落盘的检查点可恢复正文。审计刷写与下一个检查点之间强杀，仍需专测恢复端究竟能向用户承诺什么。[绑定与修订](../../crates/agent-runtime/src/execution/task_notes.rs#L274) · [审计与检查点债务](../../crates/agent-runtime/src/actor/task_notes.rs#L250) |
| 项目记忆和代码导航 | 同项目内显式发布的记录可跨会话检索。目录使用关键词、路径、符号片段与汉字二元组排名，再对本页候选核对源码和证据制品。游标绑定项目、目录内容和查询。外部会话的原任务要求有独立的适用范围。 | 记忆可推荐先看哪个文件、哪段代码、哪次失败。目录先排名再核对，旧记录仍可能占满首页。详情和语义导航可用于定位原证据。[目录与游标](../../crates/agent-workspace/src/project_memory.rs#L202) · [排名](../../crates/agent-workspace/src/project_memory/ranking.rs#L40) · [适用性和证据](../../crates/agent-runtime/src/actor/project_memory.rs#L324) |
| Core、验证和供应商 | 发布、撤回走 Core 的准入与提交。配方结果的可信复用另查输入、配方、执行程序和环境身份。供应商缓存由适配层处理最终请求前缀。 | 笔记可以帮模型选中最小验证范围。跳过一次真实执行须有验证系统认可的依据。权限与恢复中效果的结算仍取自 Core。供应商命中、输入用量和账单要分别记账。[Core](../../crates/agent-core/src/kernel/mod.rs#L1322) · [验证身份](../../crates/tool-runtime/src/verification.rs#L703) · [最终前缀](../../crates/provider-openai/src/adaptive_cache.rs#L293) |

## 我建议的记忆设计

记忆的目的是让下一位执行者能从已证实的位置继续，用最少的新观察回答“现在该做什么、哪些判断还能用、哪里必须重查”。任务关闭、审批和执行事实继续由既有权威给出。可按四个问题决定一条信息的去处。

| 问题 | 归属 | 读写规则 |
| --- | --- | --- |
| 用户现在要什么，哪些操作尚未结算？ | Runtime 的 TaskAnchor、当前指令、ExecutionState 及 Core | 冷恢复优先呈现最新适用要求与未决操作。新指令的替代关系沿原任务记录处理。 |
| 我试过什么，为什么失败，什么条件下值得重试？ | 任务笔记 | 从真实调用绑定来源，保留当时的失败原因与已完成范围。优先投影与当前步骤有关的约束、发现或失败，在详情中展开路径、修订、区段、配方或制品。 |
| 哪些发现能让下一个同项目任务少走弯路？ | 显式发布的项目记忆 | 适合发布跨文件依赖、已验证的仓库约定、可复现的故障条件。每条带原任务、来源、适用范围和修订。新会话先取短摘要，按需查证。两条独立发现冲突时并列来源和条件，由当前证据消解，不能按发布时间覆盖结论。 |
| 哪些材料可以证明它？ | 版本化源码、制品、Core 执行回执或独立验收 | 长正文留在原有存储，只把当前决策需要的区段送入窗口。来源变化只失效相关结论，历史失败仍可解释当时发生了什么。引用保护或恢复枚举不完整时保留原证据。 |

例如上一会话发现解析器吞掉重复事件，报告层因而少算，可以共享这条跨文件关系和失败配方。新会话先看两个来源修订；只有解析器改了，就先重读解析器，再按当前配方决定验证。上一会话“这次只改 CLI”的要求留在原任务。在 Anthropic 的长期任务实践中，跨窗口交接也使用简短进度记录与实际测试；按需打开轻量引用则减少常驻正文。这里可沿用仓库已有结构来做交接。[长期任务实践](https://www.anthropic.com/research/effective-harnesses-for-long-running-agents) · [按需检索](https://www.anthropic.com/research/effective-context-engineering-for-ai-agents)

## 差距与实施顺序

1. **先确定成功写入笔记的崩溃语义。** 在审计刷写后、任务检查点替换前后分别结束宿主，用正常命名会话入口重开。逐项核对修订、正文、证据和调用方是否已见成功。若可丢失已向调用方确认的内容，使成功回执绑定可恢复的笔记版本，或让调用方明确看到待检查点状态。旧检查点必须可读，恢复不能重复执行外部操作。这是待验证的窗口，本轮复现的错误是详情复核过时。
2. **让首屏服务当前决定。** 为原约束、关键失败、当前步骤各构造有竞争的候选，加入四条更新但过期的笔记。比较“最近四条”与结合任务相关性、适用性和来源状态的选择。只有需要展开时才查详情。项目检索可试在一次已准入的查询内，有界多看一页找出当前适用候选，同时保留原命中、游标和未查范围。限定源码核对次数与截止时间。验收首屏有效目标召回、过期记录被采信次数、额外决策数及 P95。加入没有相关记忆、多个任务同名文件和中英文改述三种负例。
3. **补默认宿主端到端验收。** 同题经正常 `agent-host` 默认入口跑到压缩、检查点恢复、两会话改动源文件和必需正文受压。直接检查最终模型请求，逐条记录原约束是否可见、必需证据是否完整或标明缺失、重复读了哪些区段，以及独立裁判成绩。与显式 Dynamic 同预算比较，再决定是否调整宿主默认。普通用户不提“项目记忆”的任务也要纳入；当前额外发现提示依赖有限的中英文表达，普通目录发现仍可用。[发现条件](../../crates/agent-runtime/src/actor/project_memory.rs#L185)
4. **为长期项目区分在线容量和保留承诺。** 当前在线正文上限 128 条，满后移走最早的在线记录；目录保留最多 8192 个修订头，达到上限时拒绝新身份。热查复用了解码和倒排索引，仍逐次读取并计算目录摘要。建议先量 129 条以上、跨会话高频写入和重复查询的字节数、延迟及旧发现的可恢复率。若有长期保留需求，再用可验证的冷记录与小目录拆开正文和索引。替换、撤回与恢复围栏要在迁移前后成立。[在线容量](../../crates/agent-workspace/src/project_memory/mutation.rs#L460) · [热查路径](../../crates/agent-workspace/src/project_memory.rs#L307)

## 实测与限度

| 场景 | 本轮或既有结果 | 能回答的问题 |
| --- | --- | --- |
| 同任务冷恢复，本轮 Windows、脚本模型、Dynamic | 有无笔记都通过三文件任务裁判的 8 项。笔记开启后，恢复段读取 3→0，验证请求 1→0，实际验证 0→0，决策 5→3。主动改动解析器后用了 1 次读取、1 次修复和 1 次验证。 | 原约束、失败原因、已做工作能走过压缩和两次冷恢复。这里省掉的是验证请求。 |
| 同项目跨会话，本轮 Windows、脚本模型 | 同题在 Dynamic 及改用生产工厂 Rolling 的组合夹具上分别通过，两种策略均为读取 3→0，实际验证 2→1，决策 5→6；异项目及未发布记录的隔离断言通过。 | 两种引擎都能复用 Runtime 的发现。多花的一轮决策应计入总体收益。夹具走 Compose，用本地传输；Rolling 探针未接供应商压缩器。 |
| 既有 Magpie OpenCode Go 真实对照 | 两组裁判均为 8/8，请求 12→7，源码读取 10→6。读取发布者已读源码的次数 3→3，实际验证 2→2。Go 额度扣减少 33.84%，缓存命中率 64.79%→62.79%。另一场首批全失效，模型续页 0 次，目标召回 0/1，仍靠源码通过 8/8。 | 一对真实样本证明模型能用首页有效记录。后来工具增加了具体续页参数；新版本的真实采纳率和费用尚待测量。本轮外部模型推理请求为 0。[真实回执](TB266_PROJECT_MEMORY_MAGPIE_PAIR_20261118.md) · [后续离线预检](TB270_WINDOWS_VERIFICATION_AND_TASK_NOTE_LIVENESS_20261119.md) |

后续评估将“有效目标是否召回”“是否真正被模型用进正确决策”“省去多少重复工作”分别计数。重复读取按路径、修订和区段，重复验证按配方、源码及启动身份。保留独立裁判、漏验数、误采信数、不相关场景的多余调用，并列报告每个通过任务的实际请求、输入、缓存读写、费用与缺失回执。用同预算多题对照后再决定供应商缓存或检索算法的取舍。

本轮完整阅读项目检索排名实现，逐段核对任务笔记绑定、快照与复核、最终请求裁剪和消费回执、目录查找与发布、宿主策略选择及对应夹具。Core、进程恢复、供应商缓存和 GC 仅检查与这些路径相邻的入口。实跑限 Windows 的下列目标，整仓 CI、其他系统和真实供应商未在本轮执行。

```text
cargo test --locked --offline -j 2 -p agent-runtime --lib focused_note_lookup_rechecks_sources_after_the_model_request
cargo test --locked --offline -j 2 -p agent-runtime -p context-simple -p agent-workspace --lib -- --test-threads=3 --quiet
cargo test --locked --offline -j 2 -p context-baselines --lib baselines_report_unsatisfied_required_claims
cargo test --locked --offline -j 2 -p tool-runtime --lib tools::task_notes
cargo test --locked --offline -j 2 -p agent-compose -p agent-runtime --test coding_revision_completion --test input_budget_repacking --test task_note_write_liveness --test cache_routing_wire_acceptance -- --test-threads=2 --nocapture
cargo clippy --locked --offline -j 2 -p tool-runtime -p agent-runtime --lib -- -D warnings
python -B scripts/doc_consistency.py
```

新回归在修复前失败、修复后通过。Runtime、Workspace、Dynamic 三个库目标合计通过 1434 项，忽略 2 项。四个集成目标分别通过 13、13、2、3 项，编码旅程另有 2 个忽略项。Baseline 必需证据及工具契约的定向测试各通过 1 项。两个受影响库的严格 Clippy、改动 Rust 文件的格式检查和文档一致性检查通过。

Rolling 对照使用当前 `coding_revision_completion` 的临时副本，只把夹具 `open_with_model` 中的 `SimpleContextEngine::new` 改为 `agent_compose::build_context_engine(ContextPolicy::Rolling, setup.workspace.state_dir(), None, None, &Default::default(), None).await`。运行 `project_memory_named_sessions_reuse_real_cross_file_findings_and_report_invalidation` 原断言，1 项通过。临时目标已移除。[原夹具](../../crates/agent-compose/tests/coding_revision/task_notes.rs#L224) · [三文件验收](../../crates/agent-compose/tests/coding_revision/project_memory.rs#L645)
