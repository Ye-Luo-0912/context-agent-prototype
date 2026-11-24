# TB267 Runtime 主链复查与记忆设计

2026-11-18。审查对象为 `codex/tb194-bounded-continuation` 的本地工作树，HEAD 为 `00952e93bd330dc4234594643e0f7445116fdf1c`。

建议先做两个可以独立验收的改动。查询端在全失效页的开头给出覆盖情况和可直接调用的续查参数。记忆端把来源当前性、证据覆盖和任务适用条件分别表达。这两项直接对应实跑中的放弃续查，以及本轮复现的旧要求被带入新会话。扩大共享写入和引入新的检索后端各有独立的验收条件。

## 主链审到哪里

| 部分 | 已核对的生产行为 | 对后续工作的约束 |
| --- | --- | --- |
| 会话、任务与恢复 | 命名共享会话通过规范项目路径与会话状态目录绑定项目记忆。隔离工作区有独立的任务绑定。RuntimeActor 接收指令、推进回合和安全点，恢复按原 Task、检查点及 Core 对账结果继续。默认任务关闭策略由操作者掌握 | 恢复入口取当前指令、原约束、已确认工作、未决操作和失败原因。跨会话发现只作参考材料。未来若开放隔离工作区读取，需要显式的项目绑定和针对当前源码的复核。[会话绑定](../../crates/agent-compose/src/sessions.rs#L67) [回合入口](../../crates/agent-runtime/src/actor/turn.rs) [恢复对账](../../crates/agent-runtime/src/actor/restore.rs#L517) |
| Core、工具与验证 | Core 校验调用参数摘要、任务代际和操作身份。固定修订的代码索引可复用解析结果，查询仍校验相关索引输入。验证配方的精确复用依赖输入、配方、环境及可执行文件身份。原生 Web 和图片由外部请求策略接入 | 笔记可以指出文件、符号、失败原因和验证配方。源码定位、实际执行权限、可信 PASS 和持久任务完成分别沿原有入口判定。[Core 准入](../../crates/agent-core/src/kernel/mod.rs#L1009) [语义索引校验](../../crates/tool-runtime/src/tools/code/semantic/basis.rs) [配方身份](../../crates/tool-runtime/src/verification.rs#L713) [外部工具策略](../../crates/tool-runtime/src/native_tools.rs#L61) |
| Context 与模型请求 | Context 按预算物化必需证据和工作集，消费确认绑定实际预览。冷检索有覆盖状态和续查。Runtime 按最终请求裁剪可选笔记与提示。项目查询回执进入当前工具协议和运行日志 | 当前查询结果的呈现应改在 Runtime 的工具响应边界。热上下文放最少的决定依据，原证据通过受作用域约束的读取获得。恢复根枚举不完整时继续保护可能被引用的正文。[Context 物化与确认](../../crates/context-simple/src/engine.rs#L3790) [冷搜索覆盖](../../crates/context-simple/src/engine.rs#L2078) [最终装包](../../crates/agent-runtime/src/actor/model.rs#L1911) [回执归属](../../crates/agent-runtime/src/actor/mod.rs#L101) |
| 供应商与宿主 | 缓存配置区分端点默认、路由键和显式断点。重试层累加已报告用量，组合层的 `OPENAI_RETRY_REQUIRE_USAGE` 默认关闭。Windows 验证可用宿主模式，离线读取隔离模式面向 Linux | 未知传输尝试的持久对账、Windows 验证进程的文件与网络隔离各自排期。应以每个通过独立验收的任务的总用量、费用及失败尝试评估降本。[缓存模式](../../crates/provider-openai/src/prompt_cache.rs) [已知尝试用量](../../crates/provider-openai/src/retry.rs#L234) [默认重试配置](../../crates/agent-compose/src/lib.rs#L723) [验证沙箱](../../crates/tool-runtime/src/verification_sandbox.rs#L89) |

## 新复现的记忆问题

| 检查 | 当前工作树的观察 | 设计含义 |
| --- | --- | --- |
| 原指令被替换 | 同一 Task 先记录“按服务汇总”，随后要求改为“按地区汇总”，源码保持原修订。`task.notes list` 给旧笔记标出 `instruction_changed`。原会话仍能显式发布该修订。第二个命名会话读到旧主张、`sources_unchanged` 和 `advisory_only=true`，项目结果缺少原指令修订及适用状态 | 文件哈希和要求可以分别变化。记录来源 Task、原指令引用或摘要、修订和适用范围。发布时已知要求被替换，应保留这个事实。两个 Task 的修订计数只在各自的 Task 内有意义。[任务有效性](../../crates/agent-runtime/src/execution/task_notes.rs#L124) [发布与项目结果](../../crates/agent-runtime/src/actor/project_memory.rs#L54) |
| 一条结论依赖两种来源 | 同一回合实读解析器，并收到另一个测试文件的 `path_not_found`。把两次调用绑定成失败笔记，再通过 `fs.write` 创建缺少的文件。任务笔记仍给出 `sources_unchanged`、变化路径为空。失败调用的身份与失败类别还在，绑定的资源列表为空。同一条笔记发布后，项目查询给出 `historical` | 将“曾确认路径不存在”绑定为可复核的来源。区分当时不存在、读不到、尚未核验以及有版本的文件内容。只核验了部分来源时报告部分覆盖。任务和项目可以共用来源评估，再各自判断适用范围。[证据绑定](../../crates/agent-runtime/src/execution/task_notes.rs#L202) [项目评估](../../crates/agent-runtime/src/actor/project_memory.rs#L222) |
| 共享写入的权限粒度 | 宿主策略把 `project.memory` 整体注册为 `ReadOnly`。用真实工具规格调用只读 gate，`search` 和 `publish` 均获 `Allow`。在上述命名会话中发布确实写入了共享目录。Core 的调用身份检查仍生效 | 应让宿主能选择同项目只查或可发布。由 Core 按解析后的操作和项目作用域判定，授权可以覆盖一个项目内的持续工作。任务私有笔记保留独立的内部状态语义。[宿主策略](../../crates/tool-runtime/src/host_policies.rs#L30) [Core 只读分支](../../crates/agent-core/src/approval.rs#L648) |
| 淘汰和更新的关系 | 在同一个 Workspace 发布修订 1，再发布修订 2。修订 2 在目录内时重发修订 1 被拒绝。连续发布 128 个其他条目后，精确 ID 查询为零，再由原发布者在存储 API 提交修订 1，得到相同 ID 和修订 1。这是存储层复现。Runtime 正常发布还会核对当前任务持有的笔记修订 | 当前 128 条目录适合近期已发布发现。长期项目知识要规定撤回、替代和原修订重发的语义。可在保留期内保存最高修订或撤回记录，正文及证据按各自的引用保护和保留策略回收。[目录更新和淘汰](../../crates/agent-workspace/src/project_memory.rs#L171) |

共享发布还有一个静态时序问题。普通返回值的 Core 结算位于 Runtime 应用发布指令之前。Actor 随后等待制品校验和目录落盘，目录替换后的同步错误会返回给调用方。扩展共享写入时，应把慢读取移入已准入且可取消的工作操作，在提交处复核任务、修订和代际，按操作和发布身份对账。验收需要覆盖两会话并发、写入可见但确认丢失、重启后的查询以及等待期间的状态查询和取消。本轮未做发布中途强杀。[结算次序](../../crates/agent-runtime/src/actor/tools.rs#L1662) [制品核验](../../crates/agent-runtime/src/actor/task_notes.rs#L231) [替换与同步](../../crates/agent-workspace/src/project_memory.rs#L427)

## 下一次读取应该交给模型什么

重新读取 TB266 的两份已封存请求，用 Chat 工具消息的 SHA-256 复核正文确实进入后续请求。补跑查到 5 条，首批 3 条全过期。12 条来源明细的 JSON 数组占 5,997 字节，`next_cursor` 的键从字节偏移 7,483 开始。完整结果出现在第 3 至第 8 次请求中，模型续查 0 次。该观察能定位决策发生的位置，单次样本不足以判断模型忽略续查的原因。[真实对照与补跑](TB266_PROJECT_MEMORY_MAGPIE_PAIR_20261118.md)

| 回放的模型正文 | 原始字节 | 前置覆盖摘要，全失效时附具体续查参数，保留原字段 | 另将逐条证据改成按 ID 取详情的描述符 |
| --- | ---: | ---: | ---: |
| 首批含有效诊断 | 4,570 | 4,648 | 1,829 |
| 首批全失效 | 7,602 | 7,891 | 1,990 |

建议先实现保留原字段的方案。在结果首部给出本页已展示数、文字匹配总数、本页来源状态和是否有下一页。在已确认全失效且存在下一页时，附上 `project.memory` 的原查询、原分页参数和实际 `next_cursor`。模型可以直接组成下一次既有工具调用，也可以选择读取源码。游标按最终字节裁剪后实际交付的行数推进。若要报告剩余条数，还需计入前面各页已交付的位置。无候选、已结束、读取失败、证据待核对和确定过期各自保留含义。前置摘要的样例用当前 Rust 契约解码后保留了原结果的全部字段值。[搜索响应契约](../../crates/agent-contracts/src/project_memory.rs#L119) [实际交付和游标](../../crates/agent-runtime/src/actor/project_memory.rs#L149)

描述符样例将全失效页缩短 73.8%，原 Rust 结构会因缺少必需的 `evidence` 字段拒绝解码。可在后续引入显式的摘要视图，保留每条的身份、修订、解释、状态、变化路径和证据数。按完整 ID 查详情时核对返回的 `note_revision`，遇到版本变化重新评估。上表是两种本地序列化试算，真实模型采用率、账单和裁判成绩还需实跑。

## 写什么、存在哪里、何时失效

| 内容 | 归属及写入时机 | 下次如何使用 |
| --- | --- | --- |
| 当前要求、进度、未决效果和验收 | 用户指令链、TaskAnchor、ExecutionState、Core 操作与检查点。经已有状态转换提交 | 恢复时先取原约束、已确认工作、失败或未结算操作。读取历史笔记不能结算这些操作 |
| 诊断、决策依据、已经试过的办法 | 任务内沿用 `task.notes`。出现值得复用的发现、失败原因或用户纠正时显式保存。每条描述一项可独立失效的主张，更新沿用稳定 ID、预期修订和原来源 | 热请求沿用至多四条、预算可裁剪的摘要。需要细节时按 ID 读。已读修订、行范围和正文可用性分别判断，确实需要当前源码的编辑可以补读。[任务契约](../../crates/agent-contracts/src/task_notes.rs) [任务笔记投影](../../crates/agent-runtime/src/prompt.rs#L712) |
| 跨任务可复用的项目发现 | 宿主绑定的项目目录。笔记从原 Task 显式发布，保存项目、发布者、原任务与指令依据、笔记 ID/修订、主张、适用条件和来源。重复发布相同修订应幂等。对冲突或替代保留关系和来源 | 检索先限定授权项目，再按词、路径、符号或配方找候选。来源按文件字节、目录快照、路径存在性、封存制品或验证回执分别核对。把完整性、当前性、对当前任务的适用性分别传给模型。旧数据缺少条件时标为历史或待核对 |
| 检索索引、摘要和供应商前缀 | 索引和紧凑视图可从带修订的记录重建。若做后台整理，从已结算的观察提出合并或更正，记录输入修订、预算和新旧关联 | 查询缓存键包括项目、已核验目录代际、索引策略及规范化查询。源码与制品的复核按实际身份处理。供应商层继续观测最终请求、读写缓存用量、总费用与任务质量 |

在写入策略上，模型负责提出值得记住的解释，Runtime 绑定它真正观察到的调用、资源或制品。用户指令只由当前任务的权威输入生效。跨项目偏好若要提供，应有独立的所有者、作用域和撤回入口。这个分工也与 LangGraph 的会话检查点／跨会话命名空间、Anthropic 的原始记录／经验笔记／按需上下文区分相符。本仓库的来源复核及 Core 提交语义由本地契约决定。[LangGraph 记忆作用域](https://docs.langchain.com/oss/python/concepts/memory) [Anthropic 的记忆组件](https://www.anthropic.com/research/components-of-agent-memory)

建议在现有 `TaskNoteEvidence` 上表达观察对象、当时状态和覆盖范围。例如“当时未找到文件”应保存宿主确认的相对路径和预期不存在，稍后出现就是条件变化。权限拒绝和超时保留未知。项目命中另带原指令依据和适用范围，同一条结果可以同时表示“文件相同、原始日志完好、要求已替换”。单纯依赖文件内容的诊断，遇到无关的新指令仍可复核使用。当前目录会对解码后重新序列化的条目计算摘要，迁移时应先验证 v1 编码，再原子写入新版本，或证明缺省字段的编码完全兼容。旧检查点缺少范围的记录须保留未知状态。[现有证据契约](../../crates/agent-contracts/src/task_notes.rs#L93) [目录完整性](../../crates/agent-workspace/src/project_memory.rs#L340)

改排序时还要给游标绑定排序版本和候选快照。跨页间源码可以独立变化。即使已解析的目录可以缓存，本页返回前仍要按当前作用域核对所依赖的源码或制品。多条同文笔记可以折叠展示，保留各自的身份、修订和证据，互相矛盾的观察仍可展开查看。

## 建议的验收顺序

1. **先验证失效页的续查反馈。** 沿用既有按需工具发现。用相同语料、模型、预算和裁判，固定排序与证据明细，只改变覆盖摘要和可直接调用的续查参数。以确实收到全失效首批且有游标的次数作分母，记正确续查、找到有效修订、实际使用、合理回退和错误引用。混合页、末页、无有效记录、游标失效和窄输出窗口都是对照条件。
2. **补齐来源覆盖与适用性，再扩大复用。** 任务笔记和项目记忆共用逐来源的复核结果。用本轮的“缺失文件随后出现”“原要求被替换而文件未动”作为反例，同时覆盖纯源码事实遇到无关新指令、来源读取超时、制品消失和旧检查点缺字段。验收依据是对当前任务给出正确的可用范围，以及原验收和恢复围栏仍由原所有者判定。
3. **补齐项目发布、撤回和恢复。** 为共享写入绑定项目、笔记身份、修订及已准入操作。验证只查策略、既有项目授权、幂等、冲突、容量淘汰后迟到的低修订，以及发布确认中断后的对账。正文退出热目录、撤回语义和物理清理分别处理。供应商逐尝试对账与 Windows 宿主隔离可并行推进。
4. **用真实查询选择索引。** 目前排序依据完整短语、命中词数和发布时间，复核在选页后发生。本地一条中文笔记用“重复订单”命中 1 条，用“收到重复订单时应该怎么办”命中 0 条。优先扩大中英混合、路径、符号、错误信息及同义问法的标注集，再评估分词、倒排或混合检索。Windows 未优化构建、无制品的存储层热查询，1 条／128 条目录的中位数为 0.267／7.955 毫秒，P95 为 0.435／8.481 毫秒，每组预热 5 次后顺序测 40 次。该样本只覆盖目录读取、完整性校验和候选排序。选择向量或持久索引前，应复测有效证据召回、失效误用、延迟和总任务成本。[检索实现](../../crates/agent-workspace/src/project_memory.rs#L232)

评估还要区分索引是否包含目标、Runtime 是否返回目标、模型实际看到了哪一修订，以及模型是否据此采取合适行动。用跨会话更新、时间顺序、信息不足时放弃、真实跨文件任务的独立验收覆盖这些阶段。真实模型只自报使用某个 ID 时，应同时检查它在编辑前收到的内容。[LongMemEval 论文](https://arxiv.org/abs/2410.10813) [本仓库实跑计量](../../scripts/terminal_bench_pilot/run_project_memory_pair.py)

## 审查与复验范围

完整读取任务／项目记忆契约、两个工具适配、Runtime 的任务笔记绑定与两个记忆处理模块、Workspace 项目目录实现。沿直接调用点局部阅读会话组合、回合装包、Context 物化／覆盖／消费确认、Core 准入与结算、恢复、语义索引、验证和供应商缓存／重试。上文对慢发布、未知用量和 Windows 系统隔离的判断来自这部分源码。真实模型行为取自封存的 TB266 记录。

本轮在 Windows 跑过 10 个集成目标，53 项通过，原标记付费项跳过 1 项。另有 96 项定向库测试和 4 项工作树外审查探针通过。本轮模型供应商请求为 0。探针使用当前仓库库代码、命名会话与临时项目。库测试覆盖 Core 审批、任务／项目记忆、冷检索续页、语义导航、原生外部工具接线和供应商重试。检查针对本地工作树。

```text
cargo test --locked --offline -j 2 -p agent-runtime --test input_budget_repacking --test context_retained_receipts --test runtime_preparation_liveness --test resource_revalidation_kind --test user_direction_chain --test verification_source_affinity -p agent-compose --test coding_revision_completion --test crash_resume --test cache_routing_wire_acceptance -p agent-conformance --test dependency_boundaries -- --test-threads=2
cargo test --locked --offline -j 2 -p agent-core -p agent-runtime -p agent-workspace -p context-simple -p tool-runtime -p provider-openai -p agent-compose --lib -- --test-threads=2 approval::tests execution::task_notes::tests project_memory::tests search_continuation tools::code::semantic::tests native_services::tests retry::tests
```

审查探针源码、回放脚本、原始统计及测试日志位于 `C:\Users\Ye_Luo\.cache\codex-tb267-memory-design`。其中 `verified-probes.log` 记录两个正常 Runtime 会话场景和一个存储场景，`projection-contract.log` 记录旧 Rust 契约解码，`page-bytes.json` 记录字节数。
