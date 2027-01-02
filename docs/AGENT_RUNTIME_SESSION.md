# 原生 Runtime：项目会话、搜索、图片和权限

这套能力由 `agent-host` 和 `agent-session` 接入。命名会话各有独立的运行日志、权限账本、上下文、检查点和制品。普通命名会话共享项目文件，新会话可以选择独立工作区。

## 开启和续接会话

从仓库根目录执行 `bash scripts/dist.sh` 或 Windows 的
`powershell -ExecutionPolicy Bypass -File scripts/dist.ps1`，在
`dist/<version>/` 生成四个原生入口和校验清单。运行命名会话使用包根目录的
`agent-session`，IPC 使用同目录的 `agent-host`，选用 `"context": "service"` 时
会启动包内的 `agent-context-service`。有兼容 .NET SDK 时同时生成 `desktop/`，
桌面启动器可从包根目录找到 Host。可以用 `agent-session --help` 和
`agent-host --help` 离线检查入口。

### 默认项目配置与验收配方

在项目根运行 `agent-session "<指令>"` 可自动准备默认配置。也可以先运行 `agent-session --init`，再用 `agent-session --check-settings` 预览本次配方。`recipe_discovery` 列出自动发现的配方，以及相对上次打开或初始化的新增、移除、修订和发现问题。普通会话重开时检查当前项目文件，已有隔离会话按自己的工作区检查。

手写配方放在 `recipes`，同名配方优先采用手写定义。显式设置可以通过 `"discover_project_recipes": true` 加入当前项目的自动配方。对于早期默认配置，完整匹配旧生成模板的条目会参与刷新。设置 `"discover_project_recipes": false` 可固定当前手写表。配置进程常驻授权时采用固定表，使批准的命令范围保持可核对。

标准库 `unittest` 检查项目根和 `tests/` 中已发现的用例，回执区分发现、执行与跳过的用例数。CTest 记录实际选择、执行结果以及生成报告之外的构建输入摘要。Windows 受限运行暂存 CPython 解释器及标准库，第三方依赖可通过手写配方声明。

普通自主会话中，如果用户只要求运行内置 Node 测试配方并报告结果，Runtime 在拿到当前回合的完整回执后安排一次文本答复。零用例和全部跳过也能如实交付运行结果，审阅回执会保留零覆盖。对于要求报告已验证结果的内置 Python unittest，全部用例实际执行并通过后也能直接答复。答复期间若项目源码变化，Runtime 会回到常规工具流程核对新状态。附带调查或修复要求的指令继续沿常规流程执行。

使用 `agent-session --session=<name> --review --jsonl` 查看原生验证回执，或通过 `work.task_verification_v2` 查询指定 Task 的检查、验收标准和来源状态。冷恢复时保留上次的观察，同时按已记录的范围核对当前输入。

在宿主环境显式设置 `FOCUS_AGENT_EVIDENCE_REVIEW=1` 可开启独立证据复核。复核读取一份有界输入和已经封存的验证结果，使用当前 Task 的决策预算。父回合收到报告前会重新核对来源版本。报告是建议数据，工具执行和任务收尾依照现有授权。

### 上下文如何裁剪，请求如何计数

Runtime 按模型窗口、输出预留、工具定义和当前协议历史计算本轮工作集预算。Dynamic 先为必需证据留空间，再按正文大小分配当前点名文件的余量。能放下的观察窗口完整发送。确实超出时保留可容纳的 UTF-8 前缀，并标明来源范围、已显示字节和裁剪状态。原本就只读到一部分的材料继续标为部分观察。旧版 Context 服务客户端仍按原有的 2,048 token 前景协议接收。

收尾沿用本轮已选的工具调用与结果。当前验证回执按需要占用空间，长正文可按密封引用查回。只读子复核会先尝试放入完整回执，空间不足时缩短引文，保留执行计数、实际覆盖字节和原件引用。

普通项目配置的 `max_decisions` 默认是每个 Task 24 次 Runtime 决策。供应商实际收到的每笔请求可以独立计量。普通直连会话没有额外的转发次数设置。启用私有累计账本时，中继声明的请求、输入或输出额度才参与发送准入。在支持请求体字节计价的 Chat 中继上，Runtime 测量最终请求体和声明的预留开销，超出实际余额才在本地重新装包。重新装包沿用同一次决策。可选子复核使用同一账本，并给主 Agent 留一次实际答复机会。

支持请求体预留规则的透明中继会在只读累计预算接口提供准入数据。固定 Chat 适配器使用实际发送构造器量请求体，Runtime 在同一次决策中有限重装包，给收尾留出空间。必要内容仍超预算时会在转发前报告 `run_input_budget`。没有尺寸规则的中继继续使用原有准入路径。

预计有后续交接的自主会话可以在操作员配置的 `environment` 中设置 `"FOCUS_AGENT_HANDOFF_RESERVE": "1"`。该选项默认关闭。任务总决策上限至少为 6 时，初次调查为后续保留 3 次决策。总上限为 12 时，第一班的第 9 次为纯文本交班；提前交班则保留更多余额。达到本轮限额时停止原因记作 `handoff_reserve`。接班继续扣用同一任务账本，时间、输入和输出额度仍按原有准入规则核算。要求验证完成的运行和已消耗过决策的续接不再划出首轮额度。

用户在后续回合询问当前状态时，Runtime 会复验与问题相关、已进入请求的笔记和来源变化提示。来源版本变化后，仅有旧答案、笔记或版本状态不足以确认当前内容。覆盖所需范围的现行证据可以更新交付依据。纯历史追问仍可报告当时记录。

开启交班模式时，Runtime 还会保留本任务最近 32 个有原生写入回执的路径与版本。读回交班单不会抹去写入记录。同一路径更换内容后，新版本不会沿用旧标记。旧检查点缺少回执时不推测作者。在预算允许时，模型可从 `decision_sources` 看到已核对的本任务写入版本、当前请求中其他文件的完整观察、模型判断和先前用户输入的标识。未列出的文件来源仍可能未知。该信息不参与授权或完成判定。

已成功写入的文档若明确提及完整读过的路径，Runtime 可保留写入时的原件版本。转引另一份已读的任务文档时沿用它当时记录的来源。至多保留八份文档的关联，每份至多四个原件版本。独立复核模式下，`decision_sources.shared_source_versions` 表示若干记录都指向同一路径、同一版本，优先展示已变化或缺失的来源。它不判断语义相同，也不能证明各方独立取得了证据。没有历史记录时不会补猜来源。

已选文件工具观察及其动态状态用 `context_id` 标记上下文条目。任务提交的 `evidence_call_ids` 仍须匹配本轮实际工具调用。在自主交班的独立复核模式下，若本次提供 `task.manage` 或 `task.notes`，`decision_sources.call_id_by_path` 可列出最多四份本轮完整读取、版本当前、工具结果实际入包的原件及其调用 ID。历史恢复本身不产生本轮调用。已映射的路径不再重复列入 `other_whole_file_observations`。这些标签不授予权限或验证通过。

同源记录不再使用含义不明确的单一 `revision` 字段。换版时 `prior_revision` 对应历史转述，`current_revision` 对应已核实的现行版本。文件缺失或尚未确认时只展示历史版本。版本未变时只展示当前版本。是否出现完整正文仍由窗口事实决定。`written_in_this_task` 各行的 `revision` 继续指向写入版本。

`agent-session --review --jsonl` 的 `writes` 逐路径列出可见历史里最近一次写入的 `turn_id`、是否属于最近回合 `written_in_latest_turn` 和最近一次读到该完整版本的 `last_matching_read_turn`。未知回合或缺少读回时相应值为空。文件仍与上次写入一致不表示本轮有新写入。审阅时还要查看历史范围和未确认的写入范围。

交班模式下可另设 `FOCUS_AGENT_INDEPENDENT_HANDOFF=1`，默认关闭。自主接班时，如果主模型刚读到与旧判断不同版本的文件，Runtime 可把同一条相关笔记引用的两到四份完整原始材料送给只读复核模型。每份最多 2,048 字节，须已在待发送的父请求中出现，具有可核对的完整版本和封存读取记录。已知由本任务写入的路径不参与。复核请求只带材料和固定的简短问题，没有用户对话、父模型判断和工具。

独立复核与其他复核共用一次机会，计入同一任务决策预算，给主模型保留答复机会。子报告中的引文要能逐字匹配，交给主模型前还会复核来源。报告只作参考，缺少复核不表示通过。此选项由宿主触发，不要求主模型显式委派。模型主动请求检验一条主张时仍使用原来的反例复核路径。

同时开启交班预算和独立交班复核后，可以另设 `FOCUS_AGENT_HANDOFF_CHOICE=1`，默认关闭。在自主接班模式下，此选项把上述宿主自动派发改成由父模型选择。当前动作之后至少还需有三次决策，分别供子复核、父模型可能的编辑和答复使用。工具可见时，`decision_sources.handoff.tool_rounds_after_action_and_review` 可显示支付当前动作和一次复核后还可使用的工具决策数。这个估算不代表实际准入。模型可以不选复核，其他显式复核接口仍共用原有机会。

- 父模型可在完整读取已换版的引用原件时选择 `fs.read.review_handoff=true`，也可读完后，在本回合下一次完整读取其他材料时附带请求。后者要求能唯一确定一组已显示的原件，此前的换版原件有本轮完整读取、上次请求的窗口依据和封存版本，整组原件仍在当前包中且版本重新核验一致。不必重读原件。单独启用文件复核后，也可用 `review.file` 直接询问本轮已读的单一文件。交班选择模式下，仍需为主模型保留编辑及答复机会。
- 启用写后复验且没有禁止补读时，父模型可在同批两份覆盖写入中的一份设置 `fs.write.review_pair=true`。两份都须有符合要求的旧版本、成功写入和本轮完整读回。只向无工具的子请求发送每份至多两行，选首个符合长度的非标题正文行和一个另行提及对方路径的行。每行去除首尾空白后为 8 至 320 字节，带原始行号、路径和完整版本。报告须从两份文件各引用至少一条实际发送的行，拒绝猜测未提供的行。仅将父请求实际接收到的意见和相应行范围记录为 `review.document_pair`，不能由此推断整份文件已经过复核。
- 使用选择模式时，当前动作后还剩三次决策且写入符合条件，即使父模型放弃复核，也可以按同一规则自动回读。主动选择双文件复核时，余量更宽也可提前回读。只写了一份、未获核准或材料不足时不会派出双文件复核。一个后续版本改变就会使旧意见失去当前适用性。

选择模式下，已展示的文件工具保留可选复核参数，决策余量缩小或用过复核机会不会单独改写这些工具定义。`decision_sources.handoff.review_options` 可显示当轮复核余量和工具是否可选，无法代替后续对来源、用户限制、账本和权限的检查。工具本身仍可按正常规则退出，纯文本收尾不带工具。`current_full_text_in_request` 标出包中仍完整可见、版本已确认且未重复列入调用映射的原件。恢复窗口保留路径、完整版本和范围，只省略与窗口完全一致的重复身份头。

同一批写入可能同时改变先前的完整搜索和已读文件。Runtime 在排队前分别对原写入批次判断资格，可将一次搜索复验和至多两次文件回读放入同一批。每一项仍独立受原有工具准入、审批及交付时版本检查约束。命中搜索结果不能代替文件正文。

分派可选的独立交班复核前，Runtime 会先估计主模型还需要几次决策。估计对象是当前指令或任务判断中提及、且本任务有写入回执的文件。若文件尚未在本回合完整查看，预留查看机会。还要考虑写入、必要的回读和答复。单文件覆盖写入满足现有自动回读条件时，可以少预留一次决策。已接入累计预算的中继同时核算转发次数和输入输出余量。空间不足时跳过复核，记录 `parent_delivery_reserved` 或相应的中继预算原因。估算只影响可选复核，不能授权修改，也不证明实际交付。

复核者可另列尚待确认的适用条件及其他解释。它们随复核意见作为未确认信息进入父请求。历史记录只保留实际送达的内容。引文匹配表示字句在原件中出现过，无法据此确认整段解释。

启用独立交班复核时，`decision_sources` 可在原有字节上限内附带 `handoff`。其中的文件计数仅限本次请求实际展示的判断所引用的完整读文件记录。当前版本的完整正文须在本次请求中可见才计入覆盖。写入、当轮读取和正文可见性分别标记。剩余工具决策数含本次机会，供应商余额和实际工具准入仍会限制执行。即使原件都可见，仍可能缺少外部材料。

在这些任务已写过的文件中，`handoff.outputs[].mentioned_in` 区分当前用户点名和先前解释提及的路径。用户点名排在前面，最多展示四项。仅有路径提及不能确定是否需要改写。来源关联和这里的提及均按完整相对路径核对，排除同名目录后缀。

同时启用交班预算和独立复核时，若最近一批原生完整读取的原件已换版，且新正文明确点名了一份曾引用旧版的任务文件，Runtime 可尝试恢复一份已有的完整封存窗口。显式恢复优先，文件版本需重新核对，封存内容限 1,024 字节，禁止补读、版本不符或不完整时不走此路径。原件正文进入父请求后，`changed_source_reference` 可标明其提及的文件及本包是否含该版本完整窗口。该机制不会按外部正文打开陌生路径、追加工具调用或改变子复核材料范围。恢复可见和当轮执行读取分别记录。

当用户要求更新、主文件还待查看，且变更原件点名的另一份关联文档已进入父请求时，估算独立复核预算不再预设单文件快速回读一定可用。只在余量不足时让可选复核让出机会。是否继续查证、同步哪些文件仍由主模型结合用户要求和现行依据决定。

交班判断对照沿用用户层 `decision_sources` 的 1,536 字节上限。主文件有历史版本关联、仅一项已核实的输入换版、该短原件和任务文档均被本轮完整读取且当前版本仍在请求中时，`comparison` 可在新观察或末次工具机会列出原件全文和任务文档的开头行号。原件超过 320 字节时省略对照。余量不足时可省略先前输入 ID 列表、重复的完整引文或整项对照，不截断条件。开头取前十二行中首个非空、非井号标题的文本行。对于不同版本，`same_first_sentence_as_before_edit` 只报告与本轮首次完整读取相比首句是否逐字一致，不判定对错，也不阻止交付。

当本轮写入并完整读回的两份文件均在包中，`updated_file_mentions` 可列出其中一份以完整路径提及另一份的行号。最多两个方向，每个方向取前四个匹配行。路径提及不代表内容矛盾。若用户要求更新且已查看主文件，但还有未查看的同源关联文档，估算可选复核余量时可再保留一次修正机会。保留机会不强制使用。

独立复核请求按来源顺序给出行数，文件名和正文仍在用户层。若完整复核报告实际进入父请求，范围覆盖已换版原件但未包含其点名的文档，`changed_source_reference.document_outside_review` 可标记这一缺口。字段缺失不能证明材料已被复核。

独立交班复核可用路径和从 1 开始的行号定位原文。Runtime 在派发时的版本快照中选取对应行，保留路径、版本和行号。仍接受原有的逐字短引文。若同时给出行号和引文，二者必须匹配。每次 1 至 4 条，去掉两端空白后的每条引文为 8 至 320 个 UTF-8 字节。任一引用无效时不采用整份判断。该能力不改变显式反例复核的逐字引文约定。

更新交班材料时，若已取得发生变化的原件和交班文件的当前完整内容，且本次可用 `context.manage`，可把同时提及两条路径的早期可选答复改为可取回引用。该处理仅影响本次展示。固定或必要的记录、明确回顾旧答复的请求、原件缺失或只有片段的情况保留原有展示规则。

接班时，若没有更明确的读取或审阅需求，相关旧笔记引用的完整短文件可在核对当前版本后随请求恢复。每次最多三份，每份封存内容最多 1,024 字节。文件版本已变、正文范围不足、引用已退出保留集或请求空间不足时，模型可能只看到笔记和版本状态。是否继续调查、采纳建议或改判，由模型结合原始要求和证据决定。

交班模式下还可以分别开启 `FOCUS_AGENT_REPLY_SEARCH_REFRESH=1` 和 `FOCUS_AGENT_REPLY_SOURCE_REFRESH=1`。前者允许在新增交班文件影响此前完整扫描的目录后重查唯一受影响的搜索。后者允许在收尾只剩一到两次决策、刚覆盖写入之前已完整读取的单个文件时回读一次。复验走常规的只读工具准入和审批，返回的正文仍占用输入预算。

同时开启独立交班复核、写后文件复验时，若本批恰好成功覆盖两个不同的任务文件，且旧版均有本任务写入回执和本轮完整读取，Runtime 可在同一轮各回读一次。在交班选择模式下，若其中一份没有本轮读调用，也允许以上一份父请求中实际展示、已核验版本和全文摘要的封存旧文档作为写前依据。发生过读取失败、拒绝或只读片段时不能回退到这条路径。恢复不产生工具调用 ID，不授权修改。两份新版本都要按原准入规则重新读取并在交付前核验。

若上一次单文件或双文件覆盖均已成功自动回读，模型紧接着主动改写其中一个文件，且只剩一次答复机会，Runtime 可对修正后的不同版本再回读一次。要求每份中间版本与前次写入回执、完整读回、模型所见版本一致。改写批次之外的路径、同版本、先前读取失败、再次同时修改两份或禁止补读均不能使用这次额外机会。不会代写或增加模型决策数。另一份文件仍保留为交付依据，两份文件和相关原件都须通过交付时的来源核验。

独立交班模式下，用户要求更新时，Runtime 会对已知文档的一部分明确中英文写入声明核对本轮原生回执。没有对应回执时，在条件允许且尚有预算的情况下给模型一次更正机会，不能确认的声明会被拦截。该检查只覆盖有限表述，无法验证所有自然语言陈述。没有写入本身不影响如实说明未完成的答复。

### 首次批读后的缺口和答复复核

以下开关在会话配置的 `environment` 中分别设置，默认关闭。运行环境需要能够查询工作区文件版本。

| 设置 | 何时生效 |
| --- | --- |
| `"FOCUS_AGENT_BATCH_GAPS": "1"` | 当前回合第一次在同一批成功读取至少两个不同文件后，仍可使用 `fs.read` 且存在直接正文缺口时，提供 `read_batch` |
| `"FOCUS_AGENT_READ_BALANCE": "1"` | 配合 `FOCUS_AGENT_CONTEXT_BLOCKS=1`，模型补读已被挤出的页面时，尝试让其他同版依据同时可见 |
| `"FOCUS_AGENT_READ_BALANCE": "hold"` | 包含上述调整。父模型消费调整后的请求后，在本回合后续补读、起草和复核时继续尝试保留同一组依据 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "1"` | 自主任务已经安排对只读答复的复核时，提供 `source_review`，保留可用的草稿 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "independent"` | 复核时，符合下述条件的数字型 JSON 答案可以独立重算，其他情况沿用普通提示复核 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "peer"` | 在已有复核中保留父草稿，预算允许时由一次独立、无工具的子请求重算，父模型决定如何处理差异 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "resolve"` | 沿用 `peer` 的同一次子请求，提示父模型按字段分别核对，在有唯一同名源码行时提供位置 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "derive"` | 逐项比较仍有数值分歧时，预算允许可多用一次无工具请求，按原题和源码重新列算式 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "grounded"` | 复用 `derive` 的一次核验额度。能明确绑定输入时，可核算带来源的数值，也可以只检查分支条件 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "linked"` | 在原逐项复核上自动关联争议字段、输入案例和已读源码位置，不额外派发模型 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "challenge"` | 包含上述关联。有可检验条件且父答复预算充足时，再请独立模型选择最多三个反例测试 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "reconcile"` | 使用相同的独立调查。当某个条件推导值与两份候选都矛盾时，可暂时移出草稿中的对应字段，让父模型重新判断 |
| `"FOCUS_AGENT_ANSWER_REVIEW": "follow"` | 在此基础上，同回合补读已复核原页后，最多两次延续尚未解决的分歧 |

`read_batch` 和 `source_review` 均为受预算限制的用户角色数据，单条不超过 1,152 个 UTF-8 字节。最多列出八个文件的最近完整读取页或已选择的同版区间，按路径、起始行和结束行表示。`present` 表示本次请求具备完整的同版直接窗口，`partial` 表示只覆盖一部分，`outside` 表示没有对应的直接窗口，`version_unconfirmed` 表示读取时版本无法确认为当前版本。其他历史中可能有摘要或副本。空间不足时可以只显示计数和部分缺口，或省略提示。没有提示不能证明证据齐全。

模型可以按需要用现有工具补读少量行，或根据现有依据直接回答。复核提示能标出本次恢复的 `back_for_review` 和草稿点名但当前未完整覆盖的 `draft_mentions_gaps`。如同时启用 `FOCUS_AGENT_CONTEXT_BLOCKS=1`，仅由一批不同文件的成功只读调用及草稿组成的复核，在需要缩减恢复页数时，会在普通优先级内先尝试较短页面。用户点名、验证所需和模型显式选择的优先级保持原规则。

独立重算只适用于一次成功批读后直接给出的、含数值的 JSON 对象或数组。该批需有 2 至 8 个不同文件，起草和复核时都有完整、同版的所读页面，协议历史未裁掉，且没有需要保留的供应商续接状态。此时本次请求可暂时移出最后一条助手草稿，`draft_withheld=true`，让模型根据原始输入重新推导完整答案。若提示放不下，会还原草稿。原始历史和工具调用配对保持不变。

选用 `peer` 时也需要上述完整的批读证据和单一问题。子请求只带固定说明、当前用户原题与已读原页。子模型看不到父草稿。父请求里的 `peer_comparison` 最多列出八处数字差异，包含 JSON 指针和两个候选值。请留意省略数、其他变化或无法比较的标记。没有差异也不能证明答案正确。版本变化、草稿变化或父请求缺页会撤下比较。子请求占用同一任务的决策和输入输出额度，先为父模型留出答复空间。没有余量会跳过子请求。

选用 `resolve` 时，父模型可以保留某一项、采用另一项，也可以从原始输入重新得出第三个值。`name_matches` 只标出本批原页里字段名出现的唯一行。它可能是返回结果的位置，计算规则可能还在别处。没有唯一位置时仍显示差异。比较不得覆盖用户要求的答复格式。

`derive` 的第二次子请求只收到作为引用材料的原题、同一组已读页、字段位置及核验要求。原题包含单一 JSON 对象，且行 ID 能匹配其中的位置参数数组时，`input_rows` 可标明哪些字段属于哪组输入。子模型看不到两个候选值，也不会执行项目代码。每个核验项需提供整数算式及 1 至 8 个原页行段，单段最多 16 行。只支持整数、括号、加减乘和向下整除 `//`。

父模型收到的 `calculation_review` 中，每行依次给出核验编号、字段指针、算式、算术结果和引用的页号与行号。页号从 1 开始，`pages` 给出文件路径。`unchecked` 表示没有获得有效核算的字段数。算术结果无法证明选对了输入、分支或来源。来源换版或无法确认时撤下全部旧比较，可以用 `recheck_first` 指出优先重查的字段。出处仅反映模型报告的依赖，其他字段也可能受影响。

补读调整独立于复核模式。它要求上一份已消费请求漏掉了本次读回的区间，且曾显示另一文件的正文。保留最新读取批次和本次原有的直接覆盖后，才可补入其他页。较长的旧整页可以按用户输入中的多处相邻匹配值截取带行号的原文。片段只代表所示行，模型仍可继续读。

`hold` 最多记住八个已消费窗口的位置和版本，只在本回合、同一指令内使用，不持久化正文。版本变化或无法确认、显式选择或释放、非只读操作都会使原偏好退出。普通请求中保留的草稿和最新读取批次不会为了这些偏好被裁掉。显式阅读选择、验证来源、版本和预算检查优先。窗口不足时仍可能缺页。

这些选项不提高 `final_reviews`、工具权限或决策上限，不自动发出 `fs.read`，也不改变持久任务的关闭条件。写入、验证或执行事实不明的回合仍使用原有的专门处理。版本变化导致的必要复核优先于可选的答复复核。

### 关联证据和检验反例

`linked` 与 `challenge` 使用已有的只读批次和首次盲算。题面需要指明唯一的 Python 入口，例如 `src/fees.py: quote`，并提供可按案例 ID 匹配的 JSON 参数表。仅识别有限的单函数模块、简单返回记录、赋值和显式导入。关联使用完整、带行号且版本一致的原页。其他代码结构仍可使用原有比较。不会执行文件或自动加载工具。

父模型看到的 `evidence_links` 按分歧编号、案例 ID 和路径组编号关联相关行。同一路径组可被多个字段复用。它提供查阅位置，不能保证覆盖所有依赖。

`challenge` 的独立调查者会看到争议的两个数值、可能相关的判定条件和原始材料。它可以选择条件并预测真值，或返回空列表。运行时只接受已有编号，不接受模型指定的最终结果。条件检查区分用户参数、由简单整式推出的中间量和两份答案共有的假设。最后一种输入仍然需要核实。若多行可以独立应用同一规则，只为该规则分配一个选项，模型预测首行的条件，运行时对每行分别代入。只有共有假设或只有条件而没有数值关系的行仍然单列。

在 `challenge_review` 中，`rules` 给出字段名、源码位置、条件和操作数来源，`tests` 中的规则编号从 1 开始。`prediction` 为模型预判，`holds` 为按所列前提得到的真值。仅有条件真值时不能替换金额等数值。对于可求值的受限整式，`implied` 给出条件下的推导结果，`conflicts` 标明哪些候选与它矛盾。若同一规则在其他案例也有独立输入，可以复查这些案例，届时 `prediction` 为空。不会把一项的预测或双方共有的假设直接套给另一项。请继续核对实际分支、单位及未列出的前提。

### 重新判断两份候选都受质疑的字段

`reconcile` 只影响本次父请求。原始输入、完整同版读取页、`peer_comparison` 中的两份候选值及 `challenge_review` 中的条件和实参均继续可见。只有来自输入或可独立复算的整式、且推导值与两份候选都不同的字段，才可从临时草稿中移出。调查者预测的真假不会直接决定结果。只有条件、依赖双方共有假设、入口存在提前返回或重复赋值时，保留原草稿。

使用该视图时，`source_review.draft_in_request=false` 表示请求未发送完整的助手草稿。`draft_remainder` 是保留其余字段与引用的草稿数据，`reopened_differences` 列出待重新判断的分歧编号，从 1 开始。应按原页核对条件是否适用、单位和输入是否一致，再决定采用哪个值，也可继续调查。运行时不会把推导值填进最终答复。

比较不完整、核验表被裁短、存在必要缺口、带有供应商续接状态或临时视图装不下时，不拆分草稿。已消费的比较不会自动跟随下一次工具请求。原会话、检查点和工具权限均未修改。

### 补读时延续未解决的分歧

`follow` 沿用 `reconcile` 的入口。只有父模型实际消费了带 `reopened_differences` 的复核请求，才可能在后续单独一次 `fs.read` 后收到 `review_focus`。要求任务、原问题、指令版本、调查操作与草稿摘要匹配，读取成功且落在已核验范围内，原始读取交换与完整同版页面仍可见。使用已有检查结果，不再派发调查模型。更换回合、重启、改题、混合工具批次、读取失败或版本无法确认时结束延续。

`review_focus.checks` 列出两份原值都与条件推导矛盾的字段。默认补读时，`related` 还可带上同次调查中只有原草稿和推导结果矛盾的字段。每行包括分歧编号、案例、字段、来源行、条件、实参、真值、两份原值和条件成立于该计算路径时的推导值。两组中的旧值均从本次 `draft_remainder` 中移出。父模型应核实分支和单位，自主决定答复。每条提示最多 2,048 个 UTF-8 字节，空间紧张时先尝试只显示 `checks`，不再适用的移出操作随之撤销。连精简视图也装不下时恢复原草稿。

同时设置 `FOCUS_AGENT_CONTEXT_CHOICES=1`，可在已有 `fs.read` 调用中传 `review_fields`。例如 `{"path":"render/rates.py","review_fields":[7,3]}` 只延续当前尚未解决的第 7、3 项，按给定顺序展示。以后可进一步缩小范围，省略参数沿用该选择。显式选择后不再追加 `related`。空数组、重复或越界编号均结束延续。该参数不会改变读取内容或授予权限。

### 按来源核算操作数

在 `grounded` 模式下，独立核验模型仍然看不到两个候选答案。字段编号从 1 开始，字段路径中的数组下标从 0 开始。模型根据原题中匹配的案例 ID 和当前源码页选择依据。任一字段无法绑定案例，或没有可用的源码数字时，保留原比较，跳过额外核验。

- `A2` 表示当前案例第二个位置上的整数。字符串和布尔值不会转换为整数。
- `K3` 表示本次请求中第三个源码数字，查表可知其值、页和绝对行号。以双引号字面键开始的数据行还要匹配当前案例的输入。目录最多收录 48 个十进制数字位置。
- `T1` 表示当前字段核验中第一步的结果。每项最多六步，不允许引用未来步骤、其他字段的结果，也不接受与最后一步无关的中间量。

例如，若本案例的 `A2` 为 3，对应源码中的 `K1` 为 1250、`K2` 为 10，则可提交下列核算。实际编号按当次请求确定。

```json
{"checks":[[1,["A2*K1","T1//K2"],["1:3-4","2:8"]]]}
```

父模型可以从 `calculation_review` 看到中间值 3750、结果 375 和每个引用对应的来源。最后一步也可以是 `T1>=K2` 这样的比较，返回布尔值，只用于检验条件。对于单个普通算式字符串，运行时也可把每个数字唯一匹配到本案例的输入或明确引用区间内的数字，标注 `matched_literals`。没有唯一位置时应改用显式引用。来源可定位和算术成立都不能证明业务分支选择正确。

### 让模型一起查看多个文件的关键行

在会话配置的 `environment` 中同时设置 `"FOCUS_AGENT_CONTEXT_BLOCKS": "1"` 和 `"FOCUS_AGENT_READ_VIEW": "1"`。这两个实验开关默认关闭。运行环境能核对文件版本、当前请求提供了带 `ranges` 的 `context.manage` 时，模型可以从先前已读过的代码中选择希望一起查看的区间。例如，已经分别读过两个文件后，模型可发出以下参数。

```json
{
  "op": "view",
  "ranges": [
    {"path": "src/quote.py", "start_line": 8, "end_line": 13},
    {"path": "src/shipping.py", "start_line": 21, "end_line": 26}
  ]
}
```

每个路径只能选一段，从 1 开始，包含两端。一次最多 8 个文件、合计 64 行。按带路径、版本和行号的摘录计算，合计最多 4,096 个 UTF-8 字节。每段必须完整落在本回合中较早批次返回的一个原生 `fs.read` 页面内。最近一次只读了文件开头时，仍可选择同版本早先读过的尾部。不能跨页拼接、跨版本查找或使用同批其他调用、未读行或仅有引用的文件。整组一起替换，任一段不合格就保留上次选择。`{"op":"view","ranges":[]}` 清除偏好，也可切回普通阅读视图。默认区间选择不与 `focus`、`background`、`name` 或 `question` 混用。同时开启自主调查和上下文选择后，可按[窗口滚动后比较关键行](#窗口滚动后比较关键行)单独指定不同的后台路径。

选择在本回合内有效。Runtime 复核版本，优先把可用的摘录放进后续请求。用户点名文件、验证所需正文和新发起的读取各自保留原有规则。窗口紧张时仍可能缺少某段。有余量时，`read_range_status` 会用 `outside_window` 标明此次没装入的范围，用 `version_unconfirmed` 标明原版本无法确认的范围。缺少提示不能证明内容齐全。文件换版后需读回新版本，再选择所需区间。这个操作不会修改原始回执、写入长期记忆或授予新的读取权限。

### 在读取时选择要一起看的行

在会话配置的 `environment` 中设置 `"FOCUS_AGENT_CONTEXT_BLOCKS": "1"` 和 `"FOCUS_AGENT_READ_TOGETHER": "1"`。新选项默认关闭，可独立于 `FOCUS_AGENT_READ_VIEW` 使用，不会主动加载 `context.manage`。

模型重新读取上一份请求中缺少的同版行段，且那份请求中有另一个先前读过的文件时，后续 `fs.read` 可以提供 `keep_lines`。实际是否可用以本次工具定义为准。若重读内容回来后另一个区间又无法完整显示，且预算允许，`read_pressure` 会列出这两个区间。每个回合最多显示两次。

例如，模型已经看过报价文件，准备读运费文件。它可以在同一次 `fs.read` 里指定关心的行。

```json
{
  "path": "src/shipping.py",
  "start_line": 1,
  "end_line": 40,
  "keep_lines": ["src/quote.py:8-13", "src/shipping.py:25"]
}
```

本次仍按原参数读取第 1 至 40 行。选择可以使用本次成功读取的页面和之前批次已读的同版页面，其他边界与上面的区间视图一致。每批最多一条读取携带选择，不与同批 `context.manage` 的 `op=view` 混用。省略参数维持现状，成功读取时传 `[]` 释放当前选择。读取失败不会改变选择。选择失败也不会撤销成功的读取。

运行日志中的 `ToolFinished.output.metadata.keep_lines_status` 记录选择是否生效。预算允许时，后续请求也会收到 `read_selection` 回执。选择之前、与选定区间完全不重叠的同版可选旧页可能只保留范围描述。该文件若同时有多个版本，保留新版原始替代范围供答复复核。用户点名、验证所需正文与新读取仍按原规则处理。

### 显式操作员设置

在工作区外准备操作员设置，例如 `D:/agent-config/project.json`：

```json
{
  "schema": "agent.session.v1",
  "workspace": "D:/work/project",
  "state_dir": "D:/agent-state",
  "max_decisions": 24,
  "timeout_secs": 180,
  "environment": {
    "AGENT_WEB_FETCH": "1"
  }
}
```

供应商密钥由宿主从进程环境取得；`agent-session` 还可从操作员设置引用的 `env_file` 取得。示例的路径应按实际项目替换；`state_dir` 是命名会话的根目录，父目录须已存在。

```powershell
agent-session --settings=D:/agent-config/project.json --session=review --interactive-approvals
agent-session --settings=D:/agent-config/project.json --list-sessions
agent-session --settings=D:/agent-config/project.json '--search-sessions=缓存检查'
agent-host --workdir D:/work/project --sessions-root D:/agent-state --session review
agent-host --workdir D:/work/project --sessions-root D:/agent-state --search-sessions '缓存检查'
```

两个入口打开同一命名会话时使用同一把锁。重开会话先验证并恢复检查点，再接收新输入。已有会话不接受 `--goal`，避免在重连时重新提交任务；用返回的任务 ID 发 `steer` 或 `continue`。普通模型回答仍不等同于持久任务完成。历史记录、待恢复状态或检查点损坏会给出错误，不能据此静默建立一条新会话。

### 为下次续接选择笔记

开启 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 后，模型可在 `task.manage` 中把一至两条任务笔记和下一步一起提交。例如，假设当前任务锚点是第 4 版，例外条件和主规则分别保存在笔记的第 2 版与第 1 版。

```json
{
  "base_anchor_revision": 4,
  "next_action": "改动解析器之前，先对照例外条件和主规则。",
  "resume_notes": [
    {"id": "exception", "revision": 2},
    {"id": "rule", "revision": 1}
  ]
}
```

笔记 ID 不能重复。版本可通过 `task.notes` 的 `list` 查询。任一引用无效或任务锚点版本落后，整次进度提案都会被拒绝。仅更新其他进度字段会保留交班选择。提交新的 `next_action` 时须重新指定引用，省略 `resume_notes` 即清除选择。

在允许提交最终答复的自主执行会话中，可以把这两个字段放入同一条独立的 `task.manage` 调用，与 `execution_disposition` 和 `final_answer` 一起提交。仍须通过原有交付检查。该建议不会自动执行，也不阻止任务完成。

通过 `agent-session --session=review --continue` 续接原任务时，首个父请求可以收到用户角色的 `task_handoff`。它给出选定顺序、版本状态和 `needs_review`。具体内容尽量使用已有的四个笔记位置，显式问题、来源复核和输入预算仍然优先。来源变化、未确认或笔记已经换版时，模型需要重新判断下一步。新用户指令不会沿用旧的交班排序。详见[实际请求与回归](reviews/task-handoff-20261222/REPORT.md)。

### 失败后审阅和继续

用 `agent-session --session=review --review` 离线检查命名会话。首屏显示最近回合是否交付、最后一份已提交答复的回合和源码依据，以及下一步恢复动作。源码摘要来自该答复回合里可归属的验证观测。记录不足时显示待确认。
同一回合内经审计的精确复用沿用原验收回执和源码摘要。答复和失败样本中的出处仍指向实际执行的那一次验收。

加 `--jsonl` 可读取 `delivery`、`latest_turn`、`answer.source` 和 `continuation`。输出截断显示 `model_output_limit`，已识别的模型协议格式错误显示 `model_output_format`。存在未结算用量、未确认副作用或预算阻碍时，先按审阅提示检查。给出的续跑命令保留本次使用的显式 `--settings`，实际启动仍核验原 Task 的恢复条件。

审阅列出保留窗口中当前 Task 最近的失败回合。用精确的回合 ID 导出供自我迭代使用的样本。

```text
agent-session --session=review --review --turn=<失败回合ID> --export-failure=D:/agent-learning/sample
```

输出路径须是项目和会话状态之外的新绝对目录。`failure-turn.json` 保留该回合的指令修订及摘要、可归属的源码观测和原生验收回执、失败终态、模型派发与逐次用量。样本使用日志中可核对的证据，缺失或越过窗口的用量保持未确认。供应商扣减需要上游账本凭证。`learning-input.json` 以证据文件的 SHA-256 绑定供学习流程读取的摘要。

### 启动时加载工作规则

默认系统提示词来自随宿主打包的 Markdown 策略。`agent-session` 的操作员 JSON 可以设置 `"system_policy_file": "D:/agent-config/workflow.md"`。对应的 IPC 宿主参数是 `--system-policy-file D:/agent-config/workflow.md`。文件以 UTF-8 编写，采用绝对路径，放在 Agent 工作区和运行状态目录之外，最多 8 KiB。宿主启动时读一次并追加到内置规则。配置的文件无法校验时，启动会报告错误。

`agent-session --check-settings`、`session_ready` 和 `agent-host` 启动日志都提供 `system_policy_sha256`，可用来核对本次实际采用的规则。编辑文件后，下次启动读取新内容。任务状态和提案继续由 Runtime 作为数据发送，重开会话时仍按原任务、权限和预算检查是否可以续跑。

### 续接只读子研究

如果希望父模型自行决定是否委派，可在会话配置的 `environment` 中加入下面三项。路径值是 JSON 数组编码后的字符串。

```json
{
  "FOCUS_AGENT_RESEARCH_MODE": "dynamic",
  "FOCUS_AGENT_RESEARCH_DISPATCH": "model",
  "FOCUS_AGENT_RESEARCH_PATHS": "[\"src/main.rs\",\"src/routes.rs\",\"src/config.rs\"]"
}
```

父模型可直接作答，也可先读资料再单独调用一次 `research.request`。例如，把一个判断交给子任务核对。

```json
{"question":"哪一个配置项决定路由选择？请给出来源和不确定之处。","paths":["src/routes.rs","src/config.rs"],"max_decisions":3}
```

普通调查的问题最多 400 字符，一次选 1 至 8 份已允许的文件，子决策上限可选 2 至 5 次。另有[定向取证与挑战假设](#调查哪些行何时停止)选项。父模型写入问题和假设的文字会交给子模型，父对话和之前的读取结果不会自动转发。工具回执 `requested` 只表示请求已登记。预算不足时可在父请求的 `research_status` 看到原因。只有实际收到的交接才能作为建议。完整结论进入父请求后，Runtime 会在答复前复核所依赖的来源版本。续接时若原交接不可用，由父模型决定是否重新委派。

只读研究默认关闭。操作方设置 `FOCUS_AGENT_RESEARCH_MODE=sequential` 或 `dynamic`，并用 `FOCUS_AGENT_RESEARCH_PATHS` 选定 1 至 32 个相对路径后，省略调度选项或指定 `automatic` 会沿用原有的自动调查。子任务和父任务共享预算，至少为父答复留一次决策。完整建议放不下时，可只给出复核过的读取范围，也可能省略。遇到子决策上限，或者遇到已确认结算的输出上限时，交接只列读取范围和缺口。

检查点可保存已经进入父请求的交接。续接原任务时，任务身份、指令、修订、研究模式、允许路径都要匹配。每个读取范围重新经过 Core 授权，再核对文件版本。用户重新发话，即使文字相同，也会开启新调查。来源失效或授权变化时旧结论不再提供。普通验证收尾可按余量提示近期审批拒绝。拒绝不提供写权限，冷恢复时不会从一般观察路径猜测被拒绝的目标。

### 备份和回收 Rolling 历史

使用带状态目录的 Rolling 引擎时，当前任务的历史保留在检查点中。非当前任务的历史单份不超过 2 MiB 时可移到 `context-checkpoint-bodies`。切回任务时验证归属、长度、摘要和统计，失败时保持原任务。旧的内联快照仍可读。备份时应把正文目录连同检查点一起保存。

在命名会话关闭后，操作者可显式执行 `agent-session --session=<name> --gc-checkpoint-bodies --jsonl`。它会保留全部有效检查点仍引用的正文，检查清单和受保护正文后才删除孤立文件。会话正在使用、清单为空或扫描不完整时停止。该命令只在本机执行，不会随历史外置自动触发。

## 为新会话分配独立工作区

```powershell
agent-session --settings=D:/agent-config/project.json --session=review-a --isolated --check-settings
agent-session --settings=D:/agent-config/project.json --session=review-a --isolated --interactive-approvals
agent-session --settings=D:/agent-config/project.json --session=review-a --interactive-approvals
agent-host --workdir D:/work/project --sessions-root D:/agent-state --session ipc-review --isolated
```

首次使用 `--isolated` 时，宿主在该命名会话下建立一份封存基线和一份可写工作区，并绑定一个 Task ID。基线取自分配时的项目文件，包括当时的本地编辑。现有快照规则排除 `.git`、`.focus-agent`、`target` 和 `node_modules`，默认允许最多 20,000 个文件、256 MiB 总量和 16 MiB 单文件。大型项目可以把 `workspace` 指向准备好的源码目录。副本没有 Git 工作树元数据，差异交付需要单独处理。

以后按原项目路径和名称重开即可。会话会验证原分配和每个保留检查点的工作区绑定。已有共享会话要改用隔离模式时，请使用新名称。隔离模式已记录后，分配缺失、快照损坏或有多个分配都会阻止启动。

`--check-settings` 中的 `session_plan` 显示计划使用的模式、已存在的分配及校验通过的检查点。检查无需启动模型或创建任务目录。实际启动成功后，`session_ready` 提供 `task_workspace` 和 `resumed_from_checkpoint`。用原操作员设置重开命名 `agent-session` 时，可以凭匹配的持久预算继续原 Task，累积决策数和原截止时间随任务保留。宿主如果死在已确认用量和预算更新之间，Runtime 会核对最后一条持久用量回执与原检查点、Task、回合和操作身份，再恢复预算。

`status.autonomous_recovery` 提供用量阶段、原 Task、派发回合、操作 ID、已用决策数和截止时间。用量待核对、检查点缺失或策略不匹配时，`continue_readiness` 为 `recovery_required`，仍可查询状态和制品。若 Core 保持恢复围栏，启动回执 `session_recovery_required` 提供检查点 Task、Core 原因以及最多 16 个需要恢复的操作。普通 IPC 宿主仍拒绝接管带自主预算的共享或隔离命名会话。

请求用量未知时，操作者可以用 `--resume-with-unknown-usage=<Task ID>` 重开原命名会话，再提交同一 Task 的 `continue`。这一入口适用于受决策数和截止时间约束、且未启用宿主累计用量账本的会话。最新派发的身份、已用计数和检查点必须与持久记录一致。最新派发已有用量结算时，可以保留较早的未知用量继续执行。最新派发本身用量仍未知时，同一运行的检查点必须覆盖其可重试的传输失败终态，日志还必须证实每次发送均已结束、未接纳模型输出。突然退出留下的在途请求继续触发恢复围栏。

已结算的命名任务需要换模型时，先关闭会话。准备使用新模型的操作员配置，然后以同一个会话名和 Task ID 重开。

~~~powershell
agent-session '--settings=operator-new-model.json' '--session=work' '--resume-with-model-change=<Task ID>' --continue
~~~

CLI 和 Host 的会话打开接口都接受这项明确授权。可用 `--session=work --review --jsonl` 查询 Task ID。换模型沿用同一工作区、Core 账本、决策限额、已用决策和原截止时间。原配置和新配置都需要有明确的决策与时间预算记录。带宿主累计用量账本、仍有未知用量或与检查点不匹配的会话继续进入原恢复保护。旧版留下、缺少累计用量标记的记录可用原配置正常结算一次新决策，再授权换模型。授权事件只记录模型配置摘要和预算位置。

从中断点接手时，模型会根据原有任务事实收到可用正文、已变化的路径、可按需取回的回执和未解决的失败。已接受且密封的读取从检查点恢复时会重新核对版本。失败回执仍描述当时的运行结果。待审批的操作继续走 Core 的边界。


Runtime 写入 `autonomous_usage_gap_resume_authorized`，记录依据对应的派发，保留未知用量及已用额度。后续决策使用原指令、原截止时间和正常权限及恢复检查。

`timeout_secs` 从创建任务开始计时，并约束在途模型、工具和 Context 工作。到期发出 `turn_cancelled`，其 `reason` 为 `deadline`。清理使用独立等待时间，`status.pending_tool_cleanup_operation_id` 在有工具待确认清理时提供原操作身份。JSONL 的 `status`、`cancel`、`approvals` 和 `approval_respond` 可以在普通命令等待期间先回包。客户端按请求 `id` 关联回执。

对正在执行的回合，`cancel` 经过取消屏障后才确认 `cancelled`。如果已进入最终提交，JSONL 返回 `commit_in_progress` 和该回合的身份，IPC 返回 `work.turn_commit_in_progress`，其中 `effect_state` 为 `not_applied`。原回合继续提交，最终结果以持久事件和快照为准。

### 大型项目的源码范围与离线交付

在操作员设置中添加 `"isolation_sources": ["Cargo.toml", "Cargo.lock", "crates/agent-workspace"]`，然后用新会话名和 `--isolated` 创建会话。每项是相对于项目根的文件或子树，使用 `/` 分隔。同一个父目录在新分配的路径列表里使用同一大小写。选择会封存进基线。重开时可以省略此字段，或提供同一组路径。空列表沿用整树快照。 `--check-settings` 显示选定范围，实际文件在分配时校验。

关闭会话后导出到项目和隔离分配之外的一个新目录。离线导出和复核可以沿用凭据文件已移走的操作员设置。 `delivery.json` 记录新增、删除、内容和执行位变化。 `before/` 与 `after/` 只保存变更涉及的前后字节，适用于文本和二进制文件。独立复核使用封存基线和交付包重新计算结果树摘要。回执 `verification.json` 证明字节、文件覆盖和执行位一致。任务功能和验收结果继续使用项目自身的验证证据。

```text
agent-session --settings=D:/agent-config/project.json --session=review-a --export-delivery=D:/agent-deliveries/review-a
agent-session --settings=D:/agent-config/project.json --session=review-a --verify-delivery=D:/agent-deliveries/review-a
git -C D:/agent-deliveries/review-a --no-pager diff --no-index --binary --no-ext-diff --no-textconv -- before after
```

用设置里的 `recipes` 声明项目验收命令，再明确指定配方 ID。验收在由封存基线和交付包重建的临时副本运行，回执保存在会话状态目录。命令结束后，程序确认进程树已清理，再核对交付范围内的字节和执行位。生成文件可放进交付规则排除的 `target/`，以保留输入树一致。

```text
agent-session --settings=D:/agent-config/project.json --session=review-a --validate-delivery=D:/agent-deliveries/review-a --recipe=project.acceptance
agent-session --settings=D:/agent-config/project.json --session=review-a --check-delivery-acceptance=D:/agent-deliveries/review-a --recipe=project.acceptance
```

查询会重新复核交付字节，并读取该配方的最近一次结果。换用另一份有效交付，或修改配方定义，都会得到 `stale`。命令返回 0 表示当前交付与配方匹配到通过回执，2 表示结构化的其他状态，1 表示输入、存储或完整性错误。回执记录当时执行的验收结果。验收命令以本机操作员身份运行，Task 的完成仍走 Core 的验收流程。

#### Linux 离线验证配方

在工作区外的操作员设置中给需要离线执行的 `recipes` 条目添加 `"sandbox": "linux_offline"`。
例如，已安装 pytest 的项目可以声明以下配方。

```json
{
  "id": "project.tests",
  "description": "Run the installed Python test suite offline",
  "revision": "v1",
  "argv": ["/usr/bin/python3", "-B", "-m", "pytest", "-p", "no:cacheprovider"],
  "reuse": "task_scoped",
  "source_read_only": true,
  "sandbox": "linux_offline",
  "timeout_ms": 120000
}
```

该设置应用于 `verify.run`、宿主刷新证明和 `--validate-delivery`。模型仍只选择 `recipe_id`。
此模式需要 x86_64 或 aarch64 Linux、Landlock ABI 3 及 seccomp。
Windows 拒绝该配置，Linux 若无法安装限制则拒绝启动目标进程。
成功启动并返回的工具元数据和离线执行回执含 `sandbox: linux_offline`。
既有配方省略此字段时使用 `host`，沿用主机环境与进程管理。

配方以清理后的环境启动，保留声明的环境变量并清除供应商密钥。子进程默认使用
`/usr/bin:/bin`，配方可以声明 `PATH`。`TMPDIR`、`TMP`、`TEMP`、`CARGO_TARGET_DIR`
和 `XDG_CACHE_HOME` 由宿主指向本次的临时目录，构建工具可以读取预装依赖。
Landlock 限制打开普通文件写入、截断和创建文件的位置。Seccomp 禁止建立外部
socket 连接，保留用于本地 IPC 的匿名 Unix 流式和顺序包式 socket pair。编译产物可以在同一个验证临时目录的子目录之间发布，子进程可以重定向输出到 Linux 的 `/dev/null`。工作区、其他设备和运行状态继续受文件权限约束。进程组退出确认后，临时目录才可清理。
该模式允许读取宿主文件。CPU、内存和任务数可用下方的 `resources` 配置。Landlock ABI 3
下，同用户信号、文件权限或时间戳等元数据操作仍受普通 OS 权限控制。
[Landlock](https://docs.kernel.org/userspace-api/landlock.html)、[seccomp](https://docs.kernel.org/userspace-api/seccomp_filter.html)

#### 限制验证进程可读取的文件

在 Linux 配方里设置 `"sandbox": "linux_offline_read_confined"`，即可在离线模式上
增加文件读取、目录打开和程序执行的范围限制。Runtime 允许读取当前项目、当次临时目录、
已解析的启动程序和标准系统工具链目录。项目源码仍以只读方式使用，构建和临时输出写入临时目录。

虚拟环境、预装在自定义路径的依赖和独立裁判文件可用 `sandbox_read_roots` 声明。例如，
独立验收需要读取 `/opt/project-judge/check.py` 和其测试数据时，可以把两条路径分别列出。
路径由操作员在工作区外的设置中声明，子进程和模型参数不能扩大范围。

```json
{
  "id": "project.acceptance",
  "description": "Check the delivered tree with an independent judge",
  "revision": "v1",
  "argv": ["/usr/bin/python3", "-B", "/opt/project-judge/check.py"],
  "reuse": "task_scoped",
  "source_read_only": true,
  "sandbox": "linux_offline_read_confined",
  "sandbox_read_roots": ["/opt/project-judge/check.py", "/opt/project-judge/fixtures"],
  "timeout_ms": 120000
}
```

将 `state_dir` 放在项目之外。任何读取根目录如果覆盖 Runtime 状态，配方会拒绝启动。
`verify.run`、宿主刷新证明和离线验收均使用所选配置。独立验收时，项目根自动指向由交付包
重建的目录。成功启动后的工具与验收回执记录 `linux_offline_read_confined`。
读取规则保护文件内容和目录枚举。文件存在性、部分元数据操作和宿主资源总量仍由现有 OS
权限与部署环境控制。允许列表中的文件对象可能有多个硬链接路径。
[Landlock 文件权限](https://docs.kernel.org/userspace-api/landlock.html)

#### 限制验证进程树的资源

Linux 离线配方可以在操作员设置中加入 `resources`。下例允许整棵验证进程树使用半个 CPU
的调度带宽、128 MiB 内存和最多 8 个任务，并限制普通文件大小和临时目录总占用。
`max_tasks` 按内核任务计数，包括线程。`max_file_bytes` 和 `max_scratch_bytes` 可分别省略。

```json
"resources": {
  "cpu_millis": 500,
  "memory_bytes": 134217728,
  "max_tasks": 8,
  "max_file_bytes": 8388608,
  "max_scratch_bytes": 16777216
}
```

启动宿主前，将 `AGENT_VERIFICATION_CGROUP_PARENT` 设为已委派的 cgroup v2 绝对路径。
宿主进程应在该委派范围内，父 cgroup 须启用 `cpu`、`memory`、`pids` 并允许创建子组。
例如，可以在支持用户级委派的 systemd 环境里打开一条专用命令行，再在其中启动或重开会话。

```sh
systemd-run --user --scope -p Delegate=yes /bin/bash
scope="/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)"
mkdir "$scope/host"
printf '%s\n' "$$" > "$scope/host/cgroup.procs"
printf '+cpu +memory +pids\n' > "$scope/cgroup.subtree_control"
export AGENT_VERIFICATION_CGROUP_PARENT="$scope"
```

`verify.run`、宿主刷新证明和离线验收均在目标程序运行前加入新的子 cgroup。
设置配额或加入失败会拒绝执行。进程树退出确认后清理该子组。回执记录实际启用的 `resource_limits`
和可读取的内核计数 `resource_usage`。内存策略禁用该子组的 swap 并启用 OOM 组处理。
`max_file_bytes` 使用 `RLIMIT_FSIZE`。设置 `max_scratch_bytes` 后，Runtime 为本次配方创建
独立的 tmpfs，按 Linux 页大小向下取整，最小为一页，同时限制 inode 数。累计分配写满时，
内核返回 `ENOSPC`，包括多个文件都低于单文件上限的情况。分配的 tmpfs 页计入配方的内存
限制，`memory_bytes` 需要同时容纳程序与临时数据。此配置需要 Linux 允许创建用户和挂载
命名空间。启动失败会拒绝执行配方。私有挂载随进程树退出释放，Runtime 确认退出后删除
宿主侧临时目录。省略 `max_scratch_bytes` 时，临时目录容量取决于
宿主文件系统。
[Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html)、[systemd 资源控制](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html)、[Linux tmpfs](https://docs.kernel.org/filesystems/tmpfs.html)

#### 宿主崩溃后的验证资源

配置了 `resources` 的 Linux 验证会在会话状态下持久记录宿主身份、cgroup 和临时目录，
绑定资源后才启动配方。用原状态目录重开会话时，Runtime 只处理已失效宿主拥有的记录。
它核对记录中的 cgroup，终止其中的后代并确认已退出，再回收临时目录。已绑定的 cgroup
在同一系统启动周期内无法访问时会保留记录并报告错误。正在运行的其他会话仍持有其资源。

离线交付验收使用同一命名会话的持久状态回收其临时重建目录。重开只处理资源，
验收回执保留原记录。若 Core 仍有未结算操作，`agent-session` 输出 `session_recovery_required`
后退出。中断的配方仍需要操作员按原任务的恢复状态处理。

#### Windows 离线验证配方

在 Windows 配方中设置 `"sandbox":"windows_offline_read_confined"`，供 `verify.run`、宿主证明刷新和离线交付验收使用。Runtime 准备只读工作区副本，`sandbox_read_roots` 可声明所需的外部解释器、运行库或额外输入。能解析到已暂存根的绝对路径参数会指向副本。`AGENT_VERIFICATION_SCRATCH`、`TEMP`、`TMP` 和 Runtime 设置的工具缓存目录都指向本次 AppContainer 的临时目录。

每次启动使用独立的最小权限 AppContainer 和 Job。AppContainer 省略网络能力，子进程只继承标准输入、输出和错误句柄。Job 在目标开始运行前绑定。填写 `resources` 时，`cpu_millis` 和 `memory_bytes` 约束整个 Job，`max_tasks` 在 Windows 上计数进程。[AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer) [Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)

设置 `max_file_bytes` 或 `max_scratch_bytes` 会启用专用的内存暂存卷。前者限制单个文件的分配和逻辑长度，后者限制卷上所有文件的累计分配。已删除但还持有打开句柄的文件继续占用配额。只设置单文件限制时，卷容量取 `memory_bytes`，为 Runtime 持有的暂存数据提供有限上限。暂存数据由 Runtime 持有，子进程仍受自身 Job 的内存限制。

硬配额模式需要 64 位 Dokan 2.2 用户库和匹配的驱动 ABI。Runtime 从系统目录查找 `dokan2.dll`，也可由宿主通过绝对路径 `AGENT_VERIFICATION_DOKAN_DLL` 指定可信库。加载、挂载或启动前的完整性降级失败时，配方报错退出。配额卷给当前 AppContainer 的专用 SID 授予访问权，进程以 Untrusted 完整性运行，普通 Profile 和 Low 完整性文件目录的写入受 Windows 约束。[Dokan API](https://github.com/dokan-dev/dokany/blob/v2.2.0.1000/dokan/dokan.h) [Windows 完整性控制](https://learn.microsoft.com/en-us/windows/win32/secauthz/mandatory-integrity-control)

宿主在启动之前持有资源记录的文件锁。配方退出后，在确认 Job 没有后代之后回收暂存和 AppContainer。重开状态目录时只回收已解除宿主持有的资源，仍运行的会话拥有各自的锁。

配额卷挂在专用 Profile 的 `Temp` 下。宿主崩溃后的回收先确认 Job 已退出，再非递归地移除该 Profile 的挂载链接，最后回收暂存副本和 Profile。[Windows 目录链接删除](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-removedirectoryw)

### 会话和工作区搜索

离线搜索每页扫描最多 8 条命名会话，覆盖名称、任务目标、保留指令及已落盘的对话正文。`messages` 返回命中的运行 ID、事件序号和角色。长用户输入按已封存正文核对。现代日志的助手消息以耐久回合提交为界，旧日志可使用旧版的回合完成事件。

有 `next_after` 时，把它原样作为 `--sessions-after` 的值。游标绑定项目和原查询，可以在两个入口间交替使用。旧版按会话名续页的参数仍可接受。查询在有界工作量内向前推进，跨分卷的扫描按稳定身份排序。`coverage.pending` 表示当前会话还有下一页。丢失、截短、替换或损坏的来源会留下缺口，`history_incomplete` 记录受影响的会话。`unavailable` 表示会话或检查点无法取得可信内容。翻页期间发现分卷清单改变时，继续返回能验证的后继命中，同时将覆盖标为不完整。

宿主在会话状态目录保存分卷清单和可重建的区间索引。热路径按文件身份和版本复用派生索引，返回命中前读取原始事件核对。文件追加时复核旧区间，继续索引新字节。`source_bytes`、`index_bytes` 和区间复用次数可用于比较首次建索引和重复查询。工作区文件搜索 `search.grep` 续扫沿用原查询与过滤条件。上下文历史由 `context.manage` 查询。

### 注册 Cargo 集成验证目标

`verify.run` 按宿主登记的配方 ID 执行。`agent-session --check-settings` 的 `verification_recipes` 和工具说明会显示各配方声明的编译、单元测试或集成测试范围。若已有受信的 `cargo test` 配方，可以在操作员 JSON 的顶层登记目标。

```json
{
  "cargo_integration_targets": [
    {
      "base_recipe": "rust.workspace-test",
      "package": "agent-compose",
      "target": "history_endurance"
    }
  ]
}
```

宿主生成 `rust.integration.agent-compose:history_endurance`，用 `-p agent-compose --test history_endurance` 选择目标，继承基础配方的工具链、限时、环境及隔离。Cargo 在运行时查找目标，因此宿主可预先登记任务准备新增的测试。IPC 宿主可用 `--cargo-test agent-compose:history_endurance` 登记同一类目标。所有执行仍通过 Core 对实际命令的审批。

需要现成夹具的配方可以声明 `prerequisites.workspace_fixtures`，路径须在工作区内，启动前会检查文件。Linux 离线配方会拒绝声明 `prerequisites.nested_process_groups` 的配置。集成测试的生成文件可写入 `std::env::temp_dir()`，离线配方会提供并回收自己的临时目录。

### 按需发现工具和定位源码

模型请求带基础工具和当前决策需要的 Schema。额外工具走
`capability.manage` 的 `search`，用关键词或角色找能力，然后用 `load`
和结果里的精确名称把对应 Schema 纳入后续决策。已经知道准确名称时可直接请求加载。
较长的结果按相关性分页。将返回的 `next_cursor` 传给下一次 `search`，
并沿用相同查询和角色。匹配结果改变时重新从第一页搜索。首个多页结果还可通过返回的
制品引用查看完整排名。
加载只改变模型可见的工具集合，调用仍由 Core 检查权限、审批和 effect 身份。
工具可以反复使用，任务总预算和扫描、输出的资源上限各自适用。

`code.symbols` 支持工作区相对文件或目录。默认列出词法定义，设置
`"mode": "references"` 和精确标识符可找跨文件提及。引用结果可能包含声明、注释和字符串，
由调用方结合源码判断绑定关系。每个命中文件带有与 `fs.read` 一致的修订摘要，
未读、超限和部分扫描会显式显示。模型需要编辑时先读取当前源码和锚点。

失败的 `verify.run` 会从捕获的日志尾部提取工作区位置和短错误摘要，
完整捕获可通过返回的制品引用读取。`code.diagnostics` 可以展开识别到的位置，
返回当前源码片段及其修订。日志位置描述测试报告中的观察，
当前源码修订来自随后实际读取的文件。

项目明确要求每次决策都提供符号工具时，可在 `agent-session` 的设置中加入
`"required_tools": ["code.symbols"]`。非空 `always_loaded_tools` 指定完整的
常驻列表，设置时请列出工作流所需的全部常驻工具。

### 项目语义索引

配置 `AGENT_SEMANTIC_INDEX` 后，目录可发现 `code.navigate`。设置值是模型工作区
之外的绝对 bundle 路径，也可以写在 `agent-session` 设置的 `environment` 里。
用 `fs.read` 或 `code.symbols` 定位源文件，然后将相对路径、从 1 开始的行和
Unicode 字符列、文件修订 `base_revision` 交给 `code.navigate`。
`op` 可选 `definition` 或 `references`。同名符号按 SCIP 符号身份区分。

由宿主从稳定的源码副本运行对应语言的索引器。先把索引使用的工作区源码与项目
配置路径写成 UTF-8 列表，每行一个以 `/` 分隔的相对路径。下面的 `before.json`
和 `navigation.json` 应位于模型工作区之外。已有文档列号编码时可省略
`--position-encoding`。这里的 `utf16` 是本地验证用的 scip-python 0.6.6
导出所需的设置。

```text
python scripts/prepare_semantic_index.py capture --workspace <project> --paths-file <inputs.txt> --output <before.json>
scip print --json <index.scip> > <index.json>
python scripts/prepare_semantic_index.py bundle --workspace <project> --before <before.json> --scip-json <index.json> --position-encoding utf16 --output <navigation.json>
```

`capture` 在运行索引器之前执行。已绑定的输入发生变化时重新生成 bundle 并替换
原文件，后续调用会读取新索引。`stale_source` 表示调用的位置基于旧修订，
`stale_index` 表示索引输入已变。`indexed_files` 的覆盖范围仅限导出的文件，
依赖、项目配置及文件集合变化后由宿主重新索引。工具在本地读取并验证 bundle，
现有词法导航适合尚无索引的文件。[SCIP CLI](https://github.com/scip-code/scip/blob/v0.10.0/docs/CLI.md)

在希望固定索引修订的会话里，可以把 `bundle` 命令的 `--output` 换成
`--pinned-dir <现有的宿主目录>`，将打印的 `scip-sha256-<64 位小写十六进制>.json`
绝对路径填入 `AGENT_SEMANTIC_INDEX`。发布使用目录内硬链接，已验证 NTFS 和 ext4。
Runtime 第一次读取时校验完整 SHA-256，
后续查询复用这个已验证的索引。每次仍核对所有已声明的源码和配置输入。
即使承载文件被替换，当前进程也继续使用已选的修订。需要切换时，生成新的
摘要路径并用新配置重开 Runtime。需要同进程刷新时，用普通文件名和 `--output`。

Rust 项目可在稳定源码副本上运行
`rust-analyzer scip <project> --output <index.scip>`。有列号编码的
rust-analyzer 导出可直接打包。大工作区可以选取需要导航的文档分片，
并在 bundle 中保留影响这些符号解析的全部分析输入。当前单包上限为
16 MiB 和 250,000 个 occurrence。对同一 bundle，Runtime 复用已解析的符号索引，
查询时仍按实际字节核对所有声明的输入。工具输出元数据的 `navigation_metrics`
分别记录索引读取与哈希、解析、符号查找和源码核对时间；
`pinned_bundle_cache_hit` 表示命中固定修订的已验证索引。
[rust-analyzer SCIP 参数](https://github.com/rust-lang/rust-analyzer/blob/2026-09-21/crates/rust-analyzer/src/cli/flags.rs)

## 配置外部服务

| 原生工具 | 宿主配置 | 返回 |
| --- | --- | --- |
| `web.search` | `BRAVE_SEARCH_API_KEY`；或设置 `AGENT_WEB_SEARCH_MODEL` 并使用支持 Responses Web Search 的 `OPENAI_BASE_URL` / `OPENAI_API_KEY` | 来源 URL 与摘要。Brave 支持站点、时效和翻页；Responses 支持站点过滤并要求实际搜索与引用。 |
| `web.fetch`、`image.fetch` | 配好网页搜索时随之提供；也可用 `AGENT_WEB_FETCH=1` 单独打开，或用 `0` 关闭 | 直接访问一个公网 HTTPS 地址，封存文本源码或图片。连接只使用经检查的公网地址，不跟随重定向。 |
| `image.search` | `BRAVE_SEARCH_API_KEY` | 原图、缩略图和来源页 URL。需要图片字节时用 `image.fetch`。 |
| `image.describe` | `AGENT_VISION_MODEL`、已有 `OPENAI_BASE_URL` / `OPENAI_API_KEY`；用 `AGENT_VISION_PROTOCOL=chat_completions` 或 `responses` 固定接口 | 通过实际 PNG/JPEG/WebP 字节取得视觉回答，支持工作区路径或本会话的已封存制品。 |
| `image.generate` | `AGENT_IMAGE_MODEL`，默认沿用现有 OpenAI 兼容端点；独立图像服务需要同时设置 `AGENT_IMAGE_BASE_URL`、`AGENT_IMAGE_API_KEY` | 调用 Images API 生成一张 PNG，要求供应商返回 `b64_json`，封存实际字节并返回 `artifact://`。 |
| `image.edit` | `AGENT_IMAGE_RESPONSES_MODEL`，使用同一图像端点配置，要求端点支持 Responses 图像生成工具 | 上传经审批的源图及编辑提示，封存返回 PNG。 |
| `image.start`、`image.status` | `AGENT_IMAGE_RESPONSES_MODEL`，同时要求端点支持 Responses 后台模式 | 启动单个供应商作业，进行中时返回封存回执。用回执查询原作业，完成后取得封存 PNG。后台模式在供应商处保存作业状态。 |

原生工具只在配置相应能力后进入工具目录。模型可以用 `capability.manage` 查找和装载。供应商 URL 使用 HTTPS；本机服务和测试可用回环 HTTP。配置兼容接口不代表网关已经确认支持对应模型、视觉或生图 API。图片下载和视觉输入上限为 8 MiB，生成 PNG 上限为 12 MiB。生成结果不直接写入项目目录。

接口参考：[Brave Web Search](https://api-dashboard.search.brave.com/api-reference/web/search/get)、[Brave Image Search](https://api-dashboard.search.brave.com/api-reference/images/image_search)、[OpenAI Web Search](https://developers.openai.com/api/docs/guides/tools-web-search)、[OpenAI 视觉](https://developers.openai.com/api/docs/guides/images-vision)、[Responses 图像工具](https://developers.openai.com/api/docs/guides/tools-image-generation) 和 [后台模式](https://developers.openai.com/api/docs/guides/background)。

## 权限和结果

Core 校验宿主绑定并决定权限。工具是否出现在目录或模型提示里，不影响授权。默认非交互入口仅允许只读以及操作员给出的限额授权。宿主的 `--read-only` 禁止外部调用；交互宿主和 `agent-session --interactive-approvals` 可以逐次允许或拒绝。

JSONL 客户端发送 `start` 后，收到 `approval_requested` 会看到工具、风险类别和实际参数。可以用 `approvals` 重读仍待处理的请求，再发送：

```json
{"id":"decision-1","command":{"op":"approval_respond","request_id":"<pending-request-id>","decision":"Allow"}}
```

`Deny` 拒绝本次请求。已应答、取消或过期的请求失效。定时执行需要搜索时，操作员可在外部 settings 给 `web.search` 或 `image.search` 配置精确工具名的 `ExternalRequest` grant，填写 `target.external_tool`、`constraint.max_runs`（1–1000）及 `expires_at_ms`。命名会话的有限次授权由 Core 在放行前持久扣减。重开时，`session_ready.finite_grants` 显示可核对的剩余次数，`withheld_finite_grants` 统计缺少匹配凭据或已过期的条目。旧会话中无法核对的次数，以及用完的次数，可由 `--interactive-approvals` 逐次接管。图片上传、生成和任意网址获取都要求逐次确认。

工具记录外部请求的预约、发送和确认。对端是否收到或执行无法确认时保留恢复状态，不重发请求。网页和供应商正文作为外部证据处理。要下载制品，IPC 用 `work.artifact`，JSONL 用同一个分页读取实现，例如：

```json
{"id":"image-1","command":{"op":"artifact","reference":"<artifact://...>","offset":0,"max_bytes":65536}}
```

读端验证会话的 run 谱系和制品摘要。客户端依 `next_offset` 继续，解码每页的 `content_base64` 拼成文件。

## 任务笔记

当前任务可从 `capability.manage` 搜索、检查并加载 `task.notes`。笔记保存稳定 ID、修订号、类型、简短解释，以及原工具结果的 run、turn、call ID、摘要、结果摘要哈希、封存制品和源码修订。工具参数示例为

```json
{"op":"put","id":"parser-failure","expected_revision":0,"kind":"failure","scope":"sources","text":"旧解析器未正确处理重复 ID，失败日志已定位原因。","evidence_call_ids":["baseline-failed","read-parser"]}
```

`{"op":"list"}` 列出简短索引，`{"op":"list","id":"parser-failure"}` 读取完整绑定。新增笔记引用当前回合中实际观察过的调用。修改同一笔记可以继续引用它已经保留的来源，原 run、turn 和结果摘要哈希随来源保留。更新时传当前笔记的 `expected_revision`，重复相同写入返回相同修订。

笔记存于原 Task 的 ExecutionState，经过正常安全点写入检查点。每个任务最多 16 条，每条正文最多 400 字符、最多 4 个来源，完整单条上限 8 KiB。预算满时可以更新已有稳定 ID。下一模型请求最多投影四条简短笔记，其余可按 ID 查询。内容以 user-role 数据传递。

继续同一条修复指令时，Runtime 可以把修复前的失败记录与同一配方的有效通过记录关联起来。还需要工作记录中有对应文件的成功写入版本，交付前会再次核对。单独写一条“已经修好”的笔记不能满足这些条件。直接追问当前文件时仍按实际读取范围确认。

仅查询项目记忆的证据可用性时，已识别的中英文状态问法允许报告来源变化或文件缺失。交付前核对检索时实际观察到的版本或缺失状态。如果同时追问当前内容，或者无法确定问题仅涉及可用性，仍核对原记录的依据。版本核对不提供新版正文。

笔记的制品核验和日志写入在当前工具操作的后台执行，期间状态查询仍可响应。写入开始前可中断核验。日志刷写已开始时，带身份的取消会返回 `CommitInProgress`。低层中断请求会在确认回执后关闭原回合。已确认笔记进入原 Task，刷写失败会要求恢复。笔记正文仍随正常安全点保存。

笔记默认使用 `scope=task`，绑定保存时的指令身份、摘要和任务内修订。独立于原任务要求、适用条件能由观察来源复核的项目发现可以声明 `scope=sources`。笔记仍是模型主张，实际验证是否可复用由原验证机制判定。

任务笔记与项目查询共用来源评估。视图返回已确认、变化、缺失、未确认和历史观察数量。原生 `fs.read` 的有效行范围和确认不存在的路径可随证据保留。原缺失路径后来出现时报告 `source_changed`。目录快照和未完成的字节复核保留待核对状态。源码修订和任务适用范围各有字段。

同一模型决策前，笔记复用已完成的执行状态版本查询，再补查最多 32 个额外路径。优先核对点名的笔记和关联证据，其余按任务偏好、适用范围、相关性和新旧顺序安排。遇到预算或读取时限时，未确认的来源保持待复核。按 ID 查询可在工具操作内补查该条笔记尚未核对的路径。版本结果只用于当前轮。笔记回执保留在工具协议和运行日志中，冷续跑从原任务检查点重新投影。

### 保留有适用条件的判断

同时开启 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=1`，在可以核对工作区版本、当前 `task.notes` 已提供 `decision` 时，模型可主动记录一条可复查的规则。例如，模型已完整读过当前请求可见的价格规则后，可以选择保留一次折扣的适用条件。

```json
{"op":"decision","id":"volume-discount","expected_revision":0,"scope":"sources","text":"总价只扣一次折扣。","applies_when":"任务分块数达到八个","rejected":"每轮处理都扣一次折扣","evidence_paths":["render/rates.py"],"attention":"watch"}
```

三段文字均需非空单行，合并标签后共用原有 400 字符上限。仅可引用本回合已完整读取且本次决策实际可见的 1 至 4 个文件。只读了片段时可以跳过保存，或使用普通笔记记录有限范围的观察。原件换版或无法核对时拒绝新判断。修订沿用同一个 ID，提交实际的 `expected_revision` 和新证据。默认适用范围为当前任务。

开启 `resolve` 后，有数字分歧、可用整页和剩余决策时，父模型还可能看到一次 `decision_note` 邀请。无需为了答复而创建笔记。保存后以普通 `finding` 进入任务笔记和原检查点流程，文字仍是模型主张。跨任务共享要另行授权发布，修订任务笔记不会自动修改已发布版本。

### 从调查中提炼和查找经验

在具有项目记忆能力的命名会话中，同时设置 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=investigate`。当前指令内至少分两批读取、且有四个不同文件的同版完整原页可见时，模型可能收到一次 `investigation_lesson`。筛选限于最多 96 个协议步骤的只读调查。提示只列出可选原件和说明，最多 768 字节。模型自行决定是否用 `task.notes decision` 提炼规则、适用条件、曾排除的解释和依据。跳过不影响交付。先前的任务笔记写入或项目记忆操作也会停止这类邀请。

项目索引匹配当前指令或新工具观察时，`project_memory_lead` 可以提供公开记录标识和 `project.memory` 的 `search` 参数。提示不含旧笔记正文或旧答案。模型可以跳过，也可以检索并检查返回的来源状态和适用范围。发布仍需当前任务的确切笔记版本及单独授权。文件变化时应重新调查，搜索命中本身不证明结论正确。

### 保存待查问题并在恢复时复核

在已有自主记忆配置中设置 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=inquiry`，默认关闭。沿用 `investigate` 的入口。模型可在已提供的 `task.notes` 上选择 `op=plan`。例如，已在本回合看到两个文件的完整原文后，可保存下面的待查问题。

```json
{
  "op": "plan",
  "id": "dock",
  "expected_revision": 0,
  "text": "免单和取整会怎样影响计费？",
  "evidence_paths": ["dock/quote.py", "dock/units.py"],
  "plan": {
    "kind": "inquiry",
    "why": "当前结果可能漏算了不足一秒的部分",
    "next_check": "核对输入单位、提前返回和取整顺序",
    "stop_when": "免单、恰好到达门槛和超过门槛一毫秒都能解释"
  }
}
```

待查问题是任务私有的 `hypothesis`，不能直接发布。写入要求当次决策可见的 1 至 4 份完整原页，写入前重新核对版本。以持久化回执和检查点序号确认保存。每项说明为 1 至 128 个字符，`text` 沿用 400 字符上限。仅显示与当前任务和原指令匹配的记录。多个问题同时存在时优先显示唯一的 `attention=focus` 项，有歧义时不自动选择。可按当前版本以 `op=attention` 和 `attention=background` 放下问题，或按原 ID 和确切修订号用新判断替换。

父模型在预算允许时可看到 `open_inquiry`。各行列出来源路径、版本状态、完整页面在父请求中是否可见、对应子调查的阅读范围。来源有变化、缺失或无法确认时，暂不展示旧疑点、检查步骤和停止条件。需要重新取得依据。停止条件是模型提出的建议，不触发任务完成。

### 独立调查的阅读进度

还需配置已有的只读研究模式、允许路径和 `FOCUS_AGENT_RESEARCH_DISPATCH=model`。当父模型主动通过 `research.request` 单独委派完全相同的问题时，子模型自行读取获准的路径。之后可收到 `research_overlap`，只给出子模型已经读到、且与父方先前读取版本相同的路径及当前报告上限。不会转发父方笔记、未读文件内容或私有假设。额外提示装不下或会侵占父模型预算时省略。

父方的 `research.received` 可能是 `analysis_and_coverage`、`coverage_only` 或 `none`。`decisions_this_turn` 仅统计本回合的子决策。来源的 `covered` 只表示合并子读取区间后覆盖了原先的完整范围，`partial` 表示仍有缺口，`unread` 表示该委派范围内未成功读取，`different_version` 表示版本不符。未关联或不属于委派范围时该项为空。即使全部覆盖，子模型也可能没有交回分析。跨重启复用仍需同任务、同指令、同研究范围、重新授权和版本复验。

### 让已发布规则参与计算

也可以用 `plan.kind=rule` 保存带来源的 `finding`。下面的示例先判断是否免单，再把毫秒向上取整为秒，扣减免计时长后按计费块计算。

```json
{
  "op": "plan",
  "id": "dock-charge",
  "expected_revision": 0,
  "text": "标准泊位费用",
  "evidence_paths": ["dock/quote.py", "dock/units.py", "dock/period.py", "dock/fees.py"],
  "plan": {
    "kind": "rule",
    "applies_when": "标准泊位费率，第二个输入表示是否免单",
    "input_unit": "ms",
    "output_unit": "credits",
    "if_true": 0,
    "steps": [
      {"op": "ceil_div", "by": 1000},
      {"op": "sub", "by": 45},
      {"op": "max", "by": 0},
      {"op": "ceil_div", "by": 15},
      {"op": "mul", "by": 4},
      {"op": "add", "by": 9}
    ],
    "examples": [
      {"input": 45000, "flag": false, "expected": 9},
      {"input": 45001, "flag": false, "expected": 13},
      {"input": 60001, "flag": true, "expected": 0}
    ]
  }
}
```

最多八步，支持 `add`、`sub`、`mul`、`min`、`max`、`floor_div`、`ceil_div`。使用有符号 64 位整数，除数必须为正。示例共 2 至 6 项，至少两个不同的普通输入。设置 `if_true` 时另需一个提前返回示例。验证检查运算自洽性，不执行项目代码。普通保存不自动发布。另行授权发布后，其他任务才可查到该版本。

新问题须包含一个明确的 JSON 对象或唯一的 JSON 代码块。例如 `{"input_unit":"ms","output_unit":"credits","cases":{"a":[45001,false],"b":[76543,true]}}`。要求单位精确一致，案例数 1 至 8 个，编号遵循笔记 ID 规则。仅在模型刚查到唯一、完整、当前适用的项目记录，查询结果仍在本次请求中，且所有来源版本重新确认后，才可提示 `memory_calculation`。若某步非平凡除法换成相反取整仍能通过所有样例，则只给出 `memory_check_gap` 和从 1 开始的步骤编号。范围、单位、取整和提前返回是否符合当前需求仍由模型判断。

### 选择保留经验并检查反例

在能使用项目记忆和核对工作区版本的命名会话中同时启用 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=learn`。它包含上面的调查能力，默认关闭。新增内容只用当前请求剩余的空间。启用选项本身不发起模型请求，也不执行项目代码。

#### 普通代码调查

例如，用户想找到 `RouteIndex` 在几个模块中的位置。指令中用一对反引号点名一个标识符，长度为 4 至 48 字节，以英文字母开头，余下可用英文字母、数字和下划线。在同一指令下分至少两批完成四份文件的只读调查后，如果当前请求仍含四份可按摘要还原的完整原页，且至少两份出现同名整词，父模型可能收到 `lesson_candidate`。每个文件最多列前三个命中行号，区分大小写，注释也可能命中。该线索只用于定位。调用关系、所有权和测试覆盖都需要另查。

候选没有写入权。父模型可以跳过，也可以修改 `proposal`，补上 ID 后按普通 `decision` 或 `plan` 提交。要原样保留，须在实际收到该候选的这次决策中单独调用 `task.notes`，把下例的占位值换成当次的 `candidate`。

```json
{"op":"retain","id":"route-index","candidate":"<当次候选编号>"}
```

接受时只允许新 ID，重新解析父模型自己的来源并检查版本。等到下一次决策、指令发生变化或文件已经换版，旧编号都不能继续使用。成功保存以本任务检查点回执为准。模型也可以用原 ID 和准确的 `expected_revision` 主动修订旧记录。项目发布需要另行授权。当前来源已有相关项目线索时，系统会优先给出查询机会。

#### 从原页核对整数规则

沿用上面的 JSON 输入，同时在问题中指明完整入口路径，例如“复核 bundle/entry.py 的计费结果”。当前只支持一个明确入口、至多四个 ASCII Python 小文件，每个文件至多 8 KiB、128 行、一个函数。仅识别显式导入和单一数据流，至多八步整数运算，允许入口按布尔参数提前返回。动态调用、重复赋值、未见的依赖、未识别的分支或算术溢出会使相应推导退出。输入单位和布尔值的业务语义仍由父模型核对。

在纯整页读取路径中，至少两份匹配的原页可以产生 `source_calculation`，先列当前问题的条件结果。符合调查门槛时，系统还可以从公式常量构造候选规则的边界样例。候选样例与当前问题的答案分开。模型可以直接交付当前结果并跳过提炼。

在 `learn` 模式下，`rule_comparison` 取代直接显示旧规则的计算值。模型需要先用 `project.memory` 查到唯一、完整、适用的已发布规则。Runtime 复验公开记录、单位和文件版本，允许随后最多四次同版单文件补读。只看到项目记录中的摘要不足以核对计算。

| 看到的状态 | 含义 |
| --- | --- |
| `need_originals` | 列出本次还缺的完整原页。可按需补读。 |
| `unsupported_source`、`unhandled_input` | 本次无法推导，需另行检查。 |
| `counterexample` | 当前输入、已存样例或按源码生成的边界输入中发现了分歧。显示见证输入和两边的值。父模型可以另存修正建议。 |
| `unconfirmed_operations`、`untested_rounding` | 步骤不同，或原有样例不能区分取整方式。 |
| `prior_conflict` | 当前可见的同版历史已有反例，需要复核。 |
| `corroborated_steps` | 所支持的运算、分支和区分取整的样例一致。仍需判断是否适用于本题。 |

仅在父模型实际消费比较后记录观察。一次查询的收尾复核不重复计数。每项任务最多保留八个规则版本，每版至多八组不同输入的摘要，保留反例优先。同一命名会话内，重新命中同一公开版本时可合并最多 32 个其他保留任务的统计。展示次数、不同输入集的一致次数和曾有反例分别显示。历史摘要不会带出其他任务的 ID、输入、答案或正文。重复展示不会增加独立支持，更不会产生授权。规则换版后重新计数。没有观察历史的旧检查点仍可读，写入新字段后请用支持 `rule_history` 的版本恢复。

#### 父模型核对子调查

还需启用[模型选择的只读研究](CONFIGURATION.md#read-only-research-child)并明确允许的文件。子模型可以用 `claims` 提交一至四条发现，每条附一至三行的引用。用 `open` 列出未决项，可附一个带单位的 `probe`，或在没有缺口时用 `lesson` 提出经验。

```json
{
  "claims":[["rates.py",2,2,"按整页向上取整"]],
  "open":["暂停时是否仍收固定费用"],
  "probe":{"input_unit":"KiB","output_unit":"ticks","input":769,"flag":false,"expected":16}
}
```

`research_evidence` 并列展示子模型说法和复验过的短原文，分别标出无依据的引用和待查问题。`research_calculation` 在授权范围内完整覆盖并可推导时独立复算。即使子模型用尽轮次，仍可依据完整原页给出明确标为 `coverage_only_no_child_conclusion` 的结果。未覆盖的部分保持未知。只有父模型自己也读全相同原页、引用覆盖各文件、没有未决问题或冲突时，才可能收到源于这次子调查的保留建议。

空间允许时，`research_effort` 给出本回合子决策数、是否包含分析、当前父决策之后的轮次上限，以及包含当前请求的传输层剩余次数。缺少当前预算快照时，请求余量为 `null`。输入输出额度和审批仍独立生效。父模型自行决定补查、交付或说明限制。以上信息不改变完成策略。[回归与实模结果](reviews/learning-20261224/REPORT.md)

### 保存和使用行段导航

在可以使用项目记忆和工作区版本核验的命名会话中，`FOCUS_AGENT_MEMORY_AUTONOMY=1` 配合 `FOCUS_AGENT_DECISION_NOTES=transfer`。该模式包含 `learn` 的能力，默认关闭。可以按需要再打开下面的选行和委派选项。

#### 从哪里开始

当前指令中用一对反引号点名一个 4 至 48 字节的标识符，首字符为英文字母，其余可用英文字母、数字和下划线。第一次决策时，Runtime 可以优先展示可用的只读源码搜索。模型可以用 `source_lookup.find_source` 的参数自行搜索，按请求限制搜索范围。点名多个符号、工具未启用或请求没有空间时，不保证有这项提示。

已有相关发布时，`project_memory_lead` 可以同时列出 `lookup` 和 `find_source`。前者用于查询项目记忆，后者用于直接搜索工作区。若索引定位到一条导航，`guide_files` 只是涉及的文件数。若多个记录都满足索引相关条件，`related_records` 显示数量，先建议摘要查询。摘要搜索与索引关联的匹配条件不同，以工具返回的页数和状态为准。模型可以再按确切的 `memory_id` 查看某一条，或跳过记忆。

#### 从当前工作集选择行段

打开 `FOCUS_AGENT_CONTEXT_BLOCKS=1` 和 `FOCUS_AGENT_READ_TOGETHER=1` 后，在这个模式中第一次读取就可以用 `fs.read.keep_lines`。假设已经完整读到 `harbor/policy.py`，读取另一个文件时可以保留两处内容。

```json
{"path":"harbor/dispatch.py","keep_lines":["harbor/policy.py:3-5","harbor/dispatch.py:4-5"]}
```

若两份原文都读过，配置 `FOCUS_AGENT_CONTEXT_BLOCKS=1` 和 `FOCUS_AGENT_READ_VIEW=1` 后也可以单独调用 `context.manage`。

```json
{"op":"view","ranges":[{"path":"harbor/policy.py","start_line":3,"end_line":5},{"path":"harbor/dispatch.py","start_line":4,"end_line":5}]}
```

选择只影响本回合的装配偏好。反复读取同一版本时，较早且与较新选段逐字节相同的可选副本可能变成带 `body_in_this_entry=false` 的短引用。最新读取、用户明确点名的文件、需要核验的来源和不同版本另行保护。是否真的看到正文以实际请求和消费回执为准。

#### 自主保留、修订与发布

模型在一次只读调查中明确选中两至四份原件的短行段，或按前述四文件条件发现同名标识符后，可能收到临时 `lesson_candidate`。可以忽略，或在收到的当次决策中单独用 `task.notes retain` 确认并指定新 ID。也可以直接写下更有价值的说明和行段，无需先有候选。例如调用 `task.notes`。

```json
{
  "op":"plan",
  "id":"routing",
  "expected_revision":0,
  "text":"HarborRoute 的默认配置和告警分支位置",
  "plan":{"kind":"guide","ranges":[
    {"path":"harbor/policy.py","start_line":3,"end_line":5},
    {"path":"harbor/dispatch.py","start_line":4,"end_line":5}
  ]}
}
```

使用一至四个互不重复的精确项目相对路径，每份文件一段，每段一至八行，行号从 1 开始、含首尾。`evidence_paths` 可省略，若填写必须与 `ranges` 的路径及顺序一致。检索命中、目录名和子模型读取均不能充当父方的原件。每处都要有父模型在本回合内直接读取的完整原页。若先前确实消费过同一次完整读取，当前仍看到与该页吻合的明确选段，导航可以在这个选段内保存位置。只读过片段或当前已不可见时不能借此保存。规则和普通判断仍要求当次可见的完整文件。

先核对任务本地的持久化回执。更新时沿用同一 ID 和确切的 `expected_revision`，旧修订号不能覆盖新版本。跨任务使用仍需另行批准 `project.memory publish`。撤回继续走 `project.memory withdraw`。导航本身保存声明和位置，不自动复制源码正文。用户和模型提供的说明仍可能含敏感内容，发布前需检查。已保存 `guide` 的项目与会话应使用支持该变体的版本，旧的严格解码器可能拒绝读取。Rust 客户端对 `TaskNotePlan` 的穷举匹配需要处理 `Guide`。

#### 下次任务按需复核

模型单独调用 `project.memory` 搜索，恰好一条完整、适用、未换版的已发布导航命中时，默认可把当前请求里的长证据行缩为摘要，并通过 `source_guide` 列出 `in_request` 和 `not_in_request`。显式 `view=full` 保留原始结果，显式 `view=summary` 不自动展开。原始工具回执仍可审计。缺页项可以直接作为 `fs.read` 参数使用。只读一部分不能消除整段缺口。设置了选行的任务还会看到 `selected`。后续最多跟随四次相关同版读取，支持批读。读取时成功提交空的 `keep_lines` 可放下这次导航。指令切换、来源变化、撤回、其他操作或空间不足也会使提示退出。导航不强制读完所有位置，也不会触发任务关闭。

#### 决定是否委派

沿用[只读子研究配置](CONFIGURATION.md#read-only-research-child)，设 `FOCUS_AGENT_RESEARCH_DISPATCH=model` 并明确允许路径。委派前，`research_scope` 的 `whole_in_parent` 和 `part_in_parent` 使用 `available_paths` 从 1 开始的位置。委派后，`research_coverage` 分列子模型的完整、局部、未读和未确认状态，以及父请求当前看到的范围。子模型有中断处时只给第一个缺失行号。截断行仍算缺口，无法还原的页面标为未确认。该提示最多覆盖八个委派路径、1,024 字节，超过 8 KiB 的文件不额外推断完整性。

可用的子决策上限同时考虑本回合和当前可确认的请求余量。父方至少留一次答复机会，自动执行仍有待用复核时再留一次。每次子调用仍独立检查输入和输出预算，未知用量不会自动释放。父模型可自行补查、给出带限制的结论或停止调查。详见[真实试验与重复任务成本](reviews/transfer-20261224/REPORT.md)。

### 按缺口选择读取和委派

在能核验源码版本的共享命名会话中，设置 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=adaptive`。该实验选项包含 `transfer` 的能力，默认关闭。启用后仍可直接读文件、检索源码或跳过记忆。以下三个选择彼此独立。

#### 决定是否值得查记忆

用户点名一个反引号标识符时，第一次请求可同时提供源码搜索和项目记忆检索。只有一个相关公开导航且同一会话已有使用记录时，`project_memory_lead.past_use` 给出过去的查询、已经可见、补齐、扩大范围和放下次数。普通计数的 `sources_checked_now=false`。同时给出[交付结果建议](#交付之后怎样让结果影响下一次选择)时为 `true`，仅表示运行时核对了当前文件版本。模型仍须实际读取依据。多个候选不会展示某一个的历史。

第一次单独查询没有唯一可用结果，或第一次单独的原生文件读取明确返回参数无效或路径不存在时，下一次请求可再次提供 `search.grep` 和 `source_lookup.find_source`。搜索词只来自用户明确点名的标识符。审批拒绝、批次中有其他调用、连续失败或搜索不可用时不会沿这条路径持续添加工具。旧导航报告 `source_changed` 时，先检查 `changed_resources`。判断当前行为时，需要按原证据范围重新读全相关的变更文件。例如，重新读取变更入口并沿新导入追踪，避免只读旧行号。

单独检索到一条当前适用的完整导航后，`source_guide.not_in_request` 只列出当前请求中缺的连续行段。若导航记录第 3 至 5 行而本次只有第 4 行，就显示第 3 行和第 5 行两段。缺口未变化时不重复提醒，补齐后也不为导航额外请求一次复核。显式摘要查询不会展开导航。

| 使用记录 | 计入条件 |
| --- | --- |
| `lookups`、`already_visible` | 父模型实际消费首张导航提示。后者只计初次展示时已看全的情况。 |
| `all_gaps_read` | 初始存在缺口，之后直接读取的同版原文已覆盖所有初始缺行。可分次补齐。 |
| `direct_reads`、`read_lines`、`outside_lines` | 只跟踪紧随查询的最多四次相关父方原生读取。按实际进入请求并获得消费回执的完整页计数。重复行重复计，范围外行按保存的区间计算。 |
| `broader_visits`、`dismissed` | 曾读到与导航相交且更宽的页，或成功用空选区放下导航。两项与补齐情况分别计数。 |
| `hint_bytes`、`other_tasks` | 实际展示的导航提示正文 UTF-8 字节数及贡献记录的其他任务数。未包含工具正文、协议封装或计费。 |

`source_guide.prior` 只汇总之前的记录。每个任务的检查点最多保留最近八次使用。统计按公开记忆身份、修订号、发布任务、方案和来源版本绑定，最多再参考同一会话的 32 个保留任务。汇总不携带其他任务的 ID、问题、正文或答案。这里衡量阅读行为，无法证明模型采用了判断、答对了问题或节省了费用。若历史里常需扩大范围，模型可以检查周边代码、改用搜索，或通过已有的修订与审批流程更新导航。

#### 一次批读同时选行

另启用 `FOCUS_AGENT_CONTEXT_BLOCKS=1` 和 `FOCUS_AGENT_READ_TOGETHER=1`。例如，在一次纯读取批次中发出下面两个 `fs.read` 调用。数组仅展示各调用的参数。

```json
[
  {"path":"harbor/policy.py","keep_lines":["3-5"]},
  {"path":"harbor/dispatch.py","start_line":4,"end_line":5,"keep_lines":["this"]}
]
```

`this` 指本次实际返回的完整页。也可写单个绝对行号，如 `["4"]`。每个调用只选自己的页，每个文件限一段。批次最多八个文件，合计不超过 64 行和 4,096 个渲染字节。先返回的 `pending_batch=true` 只表示等待，全部成功且通过范围和版本检查才会整体替换旧选区。混合非读取操作、漏标、重复路径、越界或读取失败时保持原选择。也可沿用一个调用写完整路径列表的方式，或单次读取传 `[]` 清空。选行不自动写笔记、发布或改变读权限，保存导航仍受上文的整页证据要求约束。

#### 区分查缺和独立复核

启用模型选择的只读子研究后，父模型可以单独调用 `research.request`。

```json
{"question":"核对默认值及告警分支，指出尚缺的依据。","paths":["harbor/policy.py","harbor/dispatch.py"],"max_decisions":3,"gaps_only":true}
```

先检查整个请求的授权范围。只有同一指令下父模型已消费、仍以完整原文出现在当前预览中且版本复核通过的文件才会跳过。局部、旧版和无法确认的页仍保留。全部满足时发出 `parent_pages_visible`，子决策数为零，没有子结论。省略 `gaps_only` 或传 `false` 可独立核对全部所选文件。子研究仍逐次审批，恢复时只复验实际委派范围。

子模型引用了未完整读到的行时，`research_evidence.unverified_ranges` 可以列出经过版本检查、在文件范围内、父模型当前还没看到的短引用位置。它不带未读原文。父模型可以选择补读或说明限制。补读后相应提示退出，`unsupported_citations` 仍保留原计数。

旧检查点缺少 `guide_history` 时按空记录恢复。写入新历史、委派字段或停止原因后，使用支持这些字段的版本恢复。Rust 调用方构造 `ResearchRequest` 时可将 `gaps_only` 设为 `None`，穷举 `ResearchStopReason` 时处理 `ParentPagesVisible`，直接构造 `ProjectMemoryMatch` 时补 `guide_revision`。详见[成本、缓存与失败记录](reviews/adaptive-20261224/REPORT.md)。

### 让模型评价导航和指定调查目标

共享命名会话能核验工作区版本时，可以把下面两项加入 `environment`。新实验模式包含 `adaptive` 能力，默认关闭。启用本身不会读取文件、写笔记或启动子模型。

```json
{
  "FOCUS_AGENT_MEMORY_AUTONOMY":"1",
  "FOCUS_AGENT_DECISION_NOTES":"deliberate"
}
```

#### 从哪里读起

当前指令只点名一个反引号包围的项目相对路径时，`source_start` 可给出已开放的工具和参数。目录要带结尾斜杠，如 `harbor/`。文件可以写 `harbor/policy.py`。提示没有验证路径是否存在。路径只接受有明确边界的简短拼写，跳过绝对路径、隐藏目录、上级跳转和多个候选。

没有点名路径或标识符，首次却把工作区根目录当文件读时，可以提示列目录。若用户明确点名目录，短暂查找能力或收到该目录的文件读取错误后，还可以重新提供 `fs.list`。成功列出内容、已读取文件、遇到审批拒绝或超过短序列限制时退出。能力查找列出可用工具，文件名应从工作区读取结果确认。

#### 如何评价和放下导航

先单独执行 `project.memory` 搜索。主体、版本、证据和可用工具都符合条件时，父模型可在 `source_guide.assessment` 或补齐后的 `guide_review.assessment` 看到一次候选。模型可忽略它，或紧接着单独调用 `task.notes`。以下候选只示意格式，实际调用必须使用当前请求中收到的值。

```json
{"op":"assess_guide","candidate":"0123456789abcdef0123456789abcdef","verdict":"defer"}
```

| `verdict` | 当前任务中的效果 |
| --- | --- |
| `useful` | 要求本次请求已看全所指行段。下次出现同版线索时提示先前评价。 |
| `defer` | 优先考虑已知入口或直接搜索，仍可选择检索。 |
| `retire` | 不再主动推荐这一版导航。显式项目查询仍可找到原记录。 |
| `reset` | 清除当前任务对这一版的偏好，恢复一般推荐条件。 |

评价只改变当前任务的展示选择。它不会增加阅读次数、验证内容、修改项目排名或撤回发布。每个任务最多保留八个不同公开身份的偏好，依据包含当次缺口、直接阅读和范围外行数。该上限与八次滚动查询记录分开。新修订不会沿用旧版偏好。达到上限后先重置一个现有选择，不自动淘汰已停用项。

发布已撤回时，也可以用不带 ID 的 `task.notes` 列表查看 `guide_preferences`。把其中一行的 `reset_candidate` 作为 `candidate` 传给上面的操作，并指定 `reset`。该候选只允许重置本地偏好，不能恢复发布、修改原文或改成其他评价。

#### 怎样管理本任务留下的导航经验

在启用记忆自主性和 `deliberate` 的命名会话中，模型可以管理当前任务对导航统计的贡献。需要可写的运行时检查点。模型先单独调用 `task.notes` 并传入 `{"op":"list"}`。若本任务有可管理的记录，且预算容许，`guide_learning` 会列出版本、学习状态、查询次数、经导航或直接读取后提交的答复数，以及一次性候选。模型可以跳过，也可以在紧接着的一次决策中单独使用其中一行。

```json
{
  "op": "manage_learning",
  "candidate": "<使用刚收到的这一行的 candidate>",
  "action": "local"
}
```

| 选择 | 对当前版本的影响 |
| --- | --- |
| `local` | 继续记录，本任务仍能参考自己的历史。其他任务计算汇总和扩读建议时排除这份贡献。 |
| `pause` | 隐藏已有样本，并暂停新样本入账。可继续查阅、核实和评价导航。 |
| `forget` | 移除这一任务对该版本的活动查询与交付样本，保持停学。 |
| `resume` | 恢复本会话对仍保留样本的使用，并允许继续记录。已经忘掉或滚动淘汰的样本不会恢复。 |

例如临时实验的结果只应影响本任务时，选 `local`。怀疑一次试验会误导以后的选择时，先用 `pause` 留出复查机会。即使共享导航已经撤回，也可以通过上述清单管理本地历史。展示的标识前缀仅方便识别。运行时核对完整发布身份、修订、来源绑定、任务、指令和上一请求的消费回执。旧候选与跨任务候选不能使用。

每个任务最多保留八个非默认设置，达到上限时不会自动淘汰旧设置。每任务保留八次滚动查询和八个活跃交付位置，另有两个[方法保留位置](#收起方法后怎样腾出位置)。设置不修改普通笔记、独立的 `assess_guide` 评价、项目发布或历史审计文件。需要物理删除数据时须另按存储流程处理。确认操作成功要检查 `persistence=checkpoint` 和 `checkpoint_sequence`。只有符合普通调查条件，且列出记录后立即完成一项变更、写入已确认、已结算额度确实只剩一次时，才会为这项变更保留最后的文字答复机会。

**升级和回退**　新版本可以读取未带 `guide_learning` 的旧检查点，原有记录按默认状态参与学习。已经写入新设置的检查点由支持该字段的版本继续处理。旧版本会拒绝读取，切勿手工删除字段绕过校验。

#### 交付之后，怎样让结果影响下一次选择

在支持来源核验的共享命名会话中启用 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`。这一功能默认关闭。只有已确认发给父模型的唯一公开导航线索、实际读取并保留的当前原件、非空答复和已提交回合才能形成这类记录。一次交付可以有三种不同的后续信号。

| 信号 | 怎样得到 | 下一次可以做什么 |
| --- | --- | --- |
| 实际补读 | 先读齐短页，模型又单独回来读相邻内容 | 看到 `guide_alternative.separate_followups` 后，可一次读完较宽范围，也可保持原范围。完整重读并核实原件后可编辑候选，保存到当前任务。 |
| 已执行的检查 | 最后单独执行的注册配方有本回合原生进程、封存产物、完整用例统计和可核对的项目版本 | 同一版本上失败后可复查，复查再失败时优先对照测试与实现。通过和失败并存时先查运行条件。 |
| 交付评价 | 操作者按任务和已提交回合明确报告 `worked` 或 `needs_correction` | 下一任务可以改用直接读取、查询导航作第二条线索，或在核实后暂缓、停用这一版。模型不能给自己的答复打分。 |

**本地操作。** 在空闲的 `agent-session --settings=<配置路径> --session=<名称> --jsonl` 中，每行发送一个对象。先查询仍保留且未完成的任务，可包含已挂起的任务。下列 UUID 仅作示例，填入实际的 `task_id`，从成功回执 `value.replies` 里选择该次交付的 `turn_id` 和 `feedback_revision`。

```json
{"id":"review","command":{"op":"guide_results","task_id":"11111111-1111-4111-8111-111111111111"}}
```

返回项带有导航标识和修订、`used_guide`、`read_followup`、`learning_paused`、`check_passed`、`result` 和评价修订号。没有检查或没有评价时，对应字段为 `null`。查询没有旧问题、旧答复和文件正文。下面的例子给尚未评价的交付报错，确认写入后再撤回这次评价。

```jsonl
{"id":"fix","command":{"op":"report_guide_result","task_id":"11111111-1111-4111-8111-111111111111","turn_id":"22222222-2222-4222-8222-222222222222","expected_revision":0,"result":"needs_correction"}}
{"id":"undo","command":{"op":"report_guide_result","task_id":"11111111-1111-4111-8111-111111111111","turn_id":"22222222-2222-4222-8222-222222222222","expected_revision":1,"result":"withdrawn"}}
```

以 `ok=true`、`value.persistence=checkpoint` 和递增的 `value.feedback_revision` 确认持久化。未收到确认时，先查当前修订。用最新修订也可以直接改评。重复、旧修订、错误归属和首次就撤回均被拒绝。暂停期间只能撤回已有评价。撤回不清除原始观察和审计记录。Rust 客户端可使用 `RuntimeHandle::guide_results`、`RuntimeHandle::report_guide_result` 和 `RuntimeEvent::GuideReplyReported`。这两个命令没有注册成模型工具。评价不会写共享发布、触发模型或工具、授予权限、标记验证成功或关闭任务。

**如何读建议。** 当前任务和最近至多 32 个其他保留任务按贡献设置参与。只有唯一的导航、发布身份、修订、来源绑定及实际读取的文件版本集合都匹配，才会出现基于结果的建议。首条 `project_memory_lead` 可能带以下信息。

- `reported_results.guide_tasks` 和 `direct_tasks` 两列依次统计报告有效和需要纠正的任务数。每个任务每条路径最多一票，未撤回的反例优先。仅当两个独立任务在不同问题上给同一路径明确好评，且另一条路径没有好评、两边均无纠错时，才建议优先试用。已经收到策略提示的回合不能给它增加独立支持。`reported_after_following` 单列实际选择提示路径、交付后又得到评价的答复数。它无法证明因果关系。
- `prior_check` 需要本次指令明确点名唯一的注册配方，例如 `python.unittest`，实际开放对应的 `verify.run`，且配方定义和项目来源摘要都匹配。仅有历史通过记录不会生成验证建议。`recheck_test`、`inspect_failure`、`compare_checks` 分别表示有失败、收到复查建议后又失败、同一输入上曾出现相反结果。`historical_only=true`，每次执行仍走原审批流程。部分跳过、未执行、未结算、观察不完整或项目来源未确认时不采信。历史结果不能证明当前验证状态。
- 两类信号都存在时，先提醒已报告的答复问题。空间不足时优先保留可用的检索动作。只有真正进入请求并确认消费的策略才会被追踪。估算节省的请求数不会覆盖纠错记录。

**模型怎样管理。** 打开需要复查的导航时，`assessment.review_reason=reported_correction` 可提醒模型对照当前原件，再自行决定是否 `assess_guide`。单独列出任务笔记时，若空间允许，`guide_learning.local_results` 以从零开始的行号关联本任务的答复评价和检查计数。暂停会隐藏这些计数。`local`、`pause`、`forget` 和 `resume` 同时控制这些样本的贡献。其他会话只能在单独批准发布后读到共享导航，私有计数不会随发布迁移。

**保留与兼容。** 每个任务有八个活跃位置，另有最多两个方法保留位置。容量满时优先移出未评价且无失败的旧记录，之后才轮换好评和测试失败。明确要求纠正的记录不会被日常使用挤走。[模型提出的试验](#让模型提出可验证的取证经验)也会保留其基准。若八个位置都受保护，新增记录暂不进入这个窗口，直至改评、撤回或通过管理操作腾出空间。旧检查点仍能读取，缺少 `inputs` 的历史记录只沿用原有统计，不能追评。写入新的可选字段后请使用支持它们的版本继续会话，旧版会拒绝读取。

#### 让模型提出可验证的取证经验

沿用上节的命名会话和两个实验开关。试验只改变以后任务可以参考的取证建议。项目发布、工具权限、验证、用户评价和任务关闭仍走各自的流程。

例如先让模型检查一份有公开导航的项目，然后在同一个任务里告诉它“回顾刚才的调查。以后遇到相关问题，能不能在不丢证据的前提下少用几轮工具？有依据就提出一条可以检验的经验，否则可以跳过。”模型不需要预先拿到某条路线的答案。

**提出或修改。** 一次已经提交的答复，若获得的原件、文件版本、工具批次与模型决策数都能核对，且仍有节省空间，就可能成为比较基准。模型可以主动单独调用 `task.notes` 的 `{"op":"list"}`。在原任务再次遇到相同导航且有充足余量时，`project_memory_lead.review_route` 也可能提醒它检查经验。清单里的 `guide_learning.route_trials.options` 按从零开始的 `row_index` 对应 `rows`，最后一列为这次操作的一次性候选编号。模型只能在紧接着的决策中单独使用这个编号和该行开放的动作。

| `action` | 提议适用的情况和取证路径 |
| --- | --- |
| `test_direct_same` | 当前指令文字与基准问题完全相同，尝试直接取证 |
| `test_direct_related` | 同版导航及相同原件集合下的不同问题，尝试直接取证 |
| `test_guide_same` | 重复原问题，尝试先查导航，再读原件 |
| `test_guide_related` | 同版导航及相同原件集合下的不同问题，尝试先查导航，再读原件 |
| `withdraw_trial` | 停用本任务针对该版导航的试验，保留原始交付和历史审计 |

例如在原任务的 `task.notes` 中提交下面一组参数。实际候选编号要从本次清单复制。

```json
{"op":"manage_learning","candidate":"0123456789abcdef0123456789abcdef","action":"test_direct_related"}
```

基准使用本任务最近符合条件的交付。跟随取证策略、使用已提示的扩读选项或额外运行验证的回合不能成为新基准。至少两批工具才允许试验直接取证，至少三批才允许试验先查导航。运行时会在写入前重新核对公开记录和来源版本。原件改变后可撤回旧试验。新版本需重新建立依据。

同一任务对一个精确版本只保留一个活动提议。选择另一种适用条件、路线，或在有新依据时改变基准，会形成新修订。回执的 `trial` 包含 `revision`、`revised`、`withdrawn` 和 `prediction_only`。以 `persistence=checkpoint`、`checkpoint_sequence` 及对应的持久事件确认保存。审计里的 `GuideLearningChanged.trial` 关联操作编号、基准回合和被替换的操作。撤回后重新提出也不会继承旧成绩。这里的 `withdraw_trial` 与操作者撤回交付评价的 `withdrawn` 各自独立。

**后续验证。** 新问题仍须匹配唯一、可复验的发布身份、修订、绑定及文件版本。适用时，`project_memory_lead.route_trial` 带上 `on`、原路径比较上限和可选的 `try`。只有实际看到提示、确认消费、核对原件且提交答复的另一任务，才可能提供独立的观测。模型可以选择其他路径。相同提议会合并展示，单份结果不能计多次。不适合合并的提议显示 `conflict`，没有方向建议。

- `saved` 要求最终原件集合、范围和版本完全一致，工具批次和模型决策数都减少，工具调用数没有增加。同一个任务最多贡献一次。针对不同问题的试验还会去重问题。试验发起者不能给自己提供独立支持。
- 状态从 `proposed` 到 `observed` 再到 `supported` 分别对应尚无节省证据、一次独立节省和至少两次独立节省。`cost_only=true` 只评价取证工作量。不同页面、选择另一条路径和另带测试的回合分列为 `other_pages`、`other_route`、`with_check`，不计为节省。
- 一次可比较但没有节省的结果会记入 `no_gain`。明确纠错另记为 `corrected`。出现反例后状态为 `counterexample`，不再沿用原方向。原基准本身被纠正时可见 `basis_corrected`。有已报告的有效答复时，`reported_worked` 独立显示。明确交付评价和原生检查建议优先于取证成本。
- 回到发起任务列笔记，可以查看结果和其他任务提议的重叠情况。贡献方改为仅本地、暂停或忘掉样本会影响下一次统计。撤回试验不会替其他任务做决定。路线试验使用八个活跃位置。活动基准与明确纠错记录受保护，八个位置都受保护时需先撤回、改评或管理样本，才能接纳新的交付记录。清单先为所有可操作行分配动作，再补比较基准和详细统计。空间紧张时，`route_trials.rows_by_action` 会改用动作名映射到允许的行号列表。比如 `test_direct_same` 对应的行可用该行候选提出原问题试验。可撤回的行以 `withdraw_trial` 动作标识，`withdraw_trial.row_indices` 在有空间时也会列出。两种格式都从零计数。

**何时再查。** 首次完整批读与历史建议的文件版本吻合时，`evidence_pace.effort` 可提示核实关键缺口、对照原件、在必要时请求独立复核，或依据充分时直接回答。独立复核仍需实际开放对应工具和路径，并为子方读取、报告与父方交付留出余量。只有一批工具机会时，不建议先查询再读取。没有供应商反馈时只使用任务上限，反馈未结算时不推算可用机会。模型自行决定是否行动，普通答复仍遵守任务的完成策略。

旧检查点没有提议或试验关联时照常读取。新增 `proposal` 和 `trials` 的检查点须用兼容版本继续。统计只在相应命名会话的保留任务范围内生效。

#### 让模型从失败中提炼和修订工作方法

同一命名会话里，先打开 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`，并提供检查点及可复验版本的项目导航。默认关闭。普通的阅读、工具报错、模型自评或计划勾选都不能单独产生一条方法。

以查错分支为例。用户问“`HarborRoute` 的默认线路和优先线路分别是什么？”模型看过定义和实际使用方，却把默认值当成了所有分支的返回值。操作者可按[交付评价](#交付之后怎样让结果影响下一次选择)报告 `needs_correction`。在原任务中可以继续问“这次为什么会漏掉优先分支？如果有值得保留的做法，请说明何时适用，怎样检查，什么情况可能推翻它。”模型也可以主动回顾，或判断现有材料不足以提炼。

**从交付到方法**

1. 当前版本的依据必须来自已提交的调查。取证时父模型确实收到了两到四份不同的完整原件，且问题中加引号的名称出现在原件里。无原生检查的答复需要有效的纠错评价。带原生检查的答复需要可核实的失败回执。两种依据分开处理。
2. 在原任务单独调用一次 `task.notes` 的 `{"op":"list"}`。符合条件时，本次清单旁的 `method_review.rows` 给出可做的操作。用 `row_index` 查 `guide_learning.rows` 对应行的最后一列，从零计数。若出现 `unconfirmed_sources`，先核对原件和检查配置。超时也可能导致无法确认。
3. 只在紧接着的决策里使用该候选编号，单独调用一次 `task.notes`。下例的 `candidate` 需要替换为本次真实值。

```json
{
  "op": "manage_learning",
  "action": "remember_method",
  "candidate": "<copy the current row candidate>",
  "method": {
    "focus": "HarborRoute",
    "check": "trace_uses",
    "principle": "解释路由时，先看调用方有没有覆盖默认值，再分别回答各个分支。",
    "counterexample": "若问题仅问静态声明，额外追查调用方可能没有帮助。"
  }
}
```

`focus` 填原问题中用双引号、中文双引号或反引号引用过的单个标识符，最多 64 个 UTF-8 字节。提取只处理 4,096 字节以内、最多八个不同标识符的问题。`principle` 与 `counterexample` 分别写成单行，每行最多 256 个 UTF-8 字节，内容不得相同。二者作为原任务的私人判断保存在检查点，可在原任务的清单中复核。清单紧张时优先保留操作，再尽量保留本次明确问到的完整解释。私人判断仍可能出现在原任务的工具参数和历史记录中，请勿填入秘密。

| 可选的 `check` | 怎样判定后续任务做过这项检查 |
| --- | --- |
| `trace_uses` | 名称至少出现在两份原件里。按该名称实际做字面量搜索，搜索结果与随后可核对的至少两份完整正文匹配。文字出现仍需要模型判断是否为调用关系。 |
| `read_together` | 在同一批工具调用中读全相关原件。分批补读不计作合读。 |
| `recheck_suite` | 原先失败的注册检查和项目输入仍匹配，且新执行得到可核实的结果。仍需通过正常授权。 |

写入前重新确认发布身份、原件及适用的检查配置。用工具回执中的 `method.revision`、`persistence=checkpoint`、`checkpoint_sequence` 和对应的持久事件核对保存。模型不能给自己报告有效，也不能用这种操作发布项目记忆、批准检查或关闭任务。

**先读后查。** 如果开头收到 `trace_uses`，也可以先读已经知道位置的原件。首次直接批读的完整原件及版本匹配、该名称至少出现在两份正文里、且预留答复后还有两轮工具机会时，可以在这一次决策中继续看到只读搜索。以 `evidence_pace.effort.choice=inspect_uses` 和实际开放的工具为准。用 `effort.tool` 与 `effort.arguments` 即可查找使用位置。若原件已经足够，可以直接回答。禁用搜索、缺页或只余最后一次检查时，不会为这条建议额外加载搜索。

**用后续结果判断去留**

新任务必须在保留范围里匹配同版导航、原件版本和本次问题引用的名称。可选的 `working_method` 只带结构化检查、计数、当前问题已有的名称和必要的操作提示。不会带入原任务的原则、例外、原始答复或测试输出。完整的原件、有效的工具结果和本次问题决定答案。模型可以另选方法。只有确实送达、消费提示且提交答复的独立任务，才有机会贡献一次观察。

- `proposed` 表示待观察，`observed` 表示已有符合条件的取证。至少两个不同任务分别处理了文字不同的问题，实际采用后又收到 `worked`，才进入 `supported`。一次检查通过只记检查结果。
- 采用后被要求纠正或复查再次失败，`counterexample` 会暂停对这项做法的推荐。条件兼容的提议共同展示。检查优先级不一致时，`different_priorities` 提醒模型回到原件。一个任务不能替另一个任务退役经验。
- `unused` 只看可核对的机会。两个不同任务都拿到了可执行的提示、读全了匹配的原件，却没有做对应检查时，建议暂停。一次后来的采用会重新计算这个窗口。看 `unused_since_use` 可区分近期和历史闲置。缺页、提示未送达、没有足够调用额度都不按闲置计。
- 原任务可再次列出笔记，查看 `review`、`observations` 和可用的私人判断。用新依据、新名称或新检查重新 `remember_method` 才能修订。只换措辞无法抹掉反例。要退役则提交 `{"op":"manage_learning","action":"retire_method","candidate":"<current candidate>"}`，不传 `method`。暂停或来源已无法确认时仍可退役。退役保留交付评价和审计历史，重新提出会得到新身份。

方法和路线试验共用每任务八个活跃交付位置，另有最多两个方法保留位置。聚合查看本任务及保留窗口内至多 32 个其他任务。`local`、`pause`、`resume`、`forget` 仍按本任务操作。撤回依据后，旧方法不会因再次给出同一评价而自动生效。旧检查点可读。出现 `grounding`、`method` 或 `method_use` 的检查点须用兼容版本继续。

#### 判断一条经验是否值得保留

沿用上一节的命名会话、检查点和实验开关。收到纠错后，模型可以直接回答而不建档。如果希望以后少一次重复邀请，可以在原任务查看清单并记录理由。

**选择保留范围。** 假设原问题同时提到了 `HarborRoute` 和 `alert`。可以给上例的 `method` 增加 `"when_quoted":"alert"`。第二个标识符必须和 `focus` 不同，两个名称都要在原问题中被引用过，且在当时交付所用的完整原件里出现。之后只问 `HarborRoute` 的声明时不会收到这项方法建议。同时引用两个名称，仍需符合版本、范围和检查条件。改变限定名称会产生新修订，旧成绩不会转入新范围。

**先看是否重复。** 首次收到建档邀请时，`working_method.same_pages_and_names` 按其他任务数统计。看 `others` 了解是否有过同范围的交付，`worked` 是得到肯定的任务数，`problems` 是有纠错或失败检查的任务数。相同任务只计一次，遇到反例优先记问题。三个计数都限于当前仍可参考的任务。模型可以据此直接答复，不必为了说明“没有值得记的经验”再调用工具。

**选择这次不记。** 在原任务单独调用 `task.notes` 的 `{"op":"list"}`。对于有匹配名称的清单行，空间允许时，`value` 显示在相同原件和名称上有过交付的其他任务数，其中有多少获得有效反馈、多少出现问题。没有可比记录时不能推断这类问题今后不会复发。可以忽略邀请，或者在 `skip_method=true` 的行上，取 `guide_learning` 对应行的一次性候选，紧接着单独调用以下操作。

```json
{
  "op": "manage_learning",
  "candidate": "<copy the current row candidate>",
  "action": "skip_method",
  "skip_reason": "one_off"
}
```

| 理由 | 模型判断 |
| --- | --- |
| `one_off` | 事件只涉及这次任务 |
| `uncertain` | 目前的证据不足以总结做法 |
| `costly` | 建档、复核和额外调用可能不值得 |
| `already_covered` | 已有做法足够 |

这里只保存原任务的决定、对应回合和依据修订。操作不能附带 `method`，也不能替代退役已有方法。成功时核对 `method_decision.disposition.skipped`、`persistence=checkpoint` 及相应持久事件。以后不再自动邀请原任务从同一依据提炼方法。原始评价仍有效，其他任务看不到放弃理由。需要重新考虑时主动列出笔记，查看 `previous_decision`，再用本次开放的 `remember_method`。操作者重新评价或新的失败回合可以形成新依据。退役也会停止原依据的自动邀请。

**从后续结果调整检查。** 某个 `trace_uses` 建议被送达后，如果其他两个独立任务回答了完全相同的问题，一个做了实际搜索，另一个直接批读，两边的原件、版本、范围和收尾方式相同，且两边都获得了 `worked`，系统可以在再次问到原问题时优先建议先读。只有直接读确实少用了批次、工具和模型决策，才会出现 `working_method.start_with=originals`。这是对照观察，不能证明答案相同或推断将来一定正确。

读到完整原件后，缺少关键证据仍优先处理。只有匹配的范围、完整正文和当前问题共同支持时，才会看到 `evidence_pace.effort.reason=same_question_fewer_calls`。模型可直接回答，也可继续核实。照建议直接读不会被算成闲置。如果这样的答复后来被纠错，停止这条省调用建议。原任务可以看到 `read_first_corrected` 并选择缩小范围、改查其他证据或退役。撤回对照评价后，相关建议失去依据。重新评价时，过去的节省记录不会被计入新一轮。

复核清单里的 `later_decisions_avoided` 以已获肯定、证据相同的搜索路径为参照，只计算后续得到肯定的可比答复。`list_and_edit_calls_at_least` 是当前修订链中成功列出与编辑所需的最少工具调用次数。两项单位不同。还要核对完整的建档、复核和交付成本。参见[不同策略的完整开销](reviews/method-value-20261229/REPORT.md)。

含 `method_decision`、`when_quoted` 或 `method_use.read_first` 的新检查点需兼容版本继续。旧的无条件方法仍可读。所有操作继续遵守原有审批、来源复验、贡献范围和任务关闭规则。

#### 按问题范围整理方法并尝试跨题复用

沿用同一共享命名会话、检查点、可复验原件和实验开关。可以在纠错所属任务中让模型回顾“哪些问题可以合读原件，哪些还需要查调用方？请写出能沿用的部分和可能使它失效的例外”。模型可以保留原方法、修订范围、暂存或不做操作。

例如用户原来问过 `BreakwaterCost` 的 "base"、"weekend" 和 "total"。现在希望只问金额时直接合读，问到两种分派和金额时，先保证会检查实际调用方，再根据后续结果判断是否可以先读。单独列出 `task.notes`，在允许保存的行上取 `guide_learning` 的一次性候选，紧接着单独提交以下参数。

```json
{
  "op": "manage_learning",
  "candidate": "<copy the current row candidate>",
  "action": "remember_method",
  "method": {
    "focus": "BreakwaterCost",
    "check": "trace_uses",
    "cases": [
      {"fields": ["base", "weekend", "total"], "check": "trace_uses", "try_related": true},
      {"fields": ["total"], "check": "read_together"}
    ],
    "principle": "总价由数量和单价确定，分派还要核实调用方的特殊分支。",
    "counterexample": "如果新问题涉及其他入口或额外折扣，应先核实那个入口再作答。"
  }
}
```

**范围由模型提出，运行时核对。** `cases` 和 `when_quoted` 只能选一个。省略两者时沿用普通方法。提交时需要 1–3 组，每组列出 1–7 个不同标识符，省略已填写的 `focus`。所有组的字段名合计至多 256 个 UTF-8 字节。每个名称都需要在原问题中被引用过，并且在交付所用原件中出现。一组内的标识符不能重复，不同组不能使用相同的集合。至少一组要使用主检查。空数组被拒绝。只对有纠错依据的阅读调查开放分组，带测试回执的情况继续用原有检查流程。

- `fields` 加上 `focus` 是本次问题要引用的完整名称集合。顺序可变，多一个或少一个都不匹配。实际匹配的是引号中的标识符以及来源范围。文本相似度不能替代这些条件。
- 每组可选 `trace_uses` 或 `read_together`。只有 `trace_uses` 能明确设置 `try_related=true`。默认不尝试跨题。原则和例外属于原任务的私有判断，其他任务收到检查类型、统计和本次已有的名称。
- 再次列出后可用 `remember_method` 提交完整的新分组。修改其中一组，不会清掉其他未变分组的证据或反例。只改顺序或措辞不算修订。移除后重建的分组需要重新积累结果。关掉再开启跨题试用时，原检查仍保留反例，新一轮试用需有新的适用对照。

**怎样判断是否值得迁移。** 在同一组中，先有两道文字不同的问题，各自满足上一节的同题对照，至少涉及四个独立任务。两个对照还要有相同的原件、版本、范围、收尾方式和可比较的决策数。当前证据、可用工具和预算依然优先。

| 可见的提示 | 模型可以怎样做 |
| --- | --- |
| `working_method.related.stage=candidate` | 对照当前目的和可能例外。已知位置时可先批读，需要确认入口或分支时直接查使用位置。 |
| `evidence_pace.effort.choice=weigh_transfer` | 首批原件已到达。自行判断这组原件能否回答新问题。可按提示补查一次，也可在证据充分时交付。 |
| `related.stage=supported` | 至少两个其他任务在两道不同的新问题上直接读取同一批原件，减少决策且得到肯定。可优先读原件，仍可按实际差异改查调用方。 |
| `reason=search_retained` | 两个不同的新问题实际选择了搜索、得到肯定，而直接读还没有相应支持。之后保留搜索建议。 |
| `reason=related_corrected` | 省略搜索的迁移答复被纠错。停止该组的跨题建议，重新核实调用方。仍有重要分歧且预算和路径都允许时，才考虑独立复核。 |
| `state=compare_only` | 该组已因闲置暂停。若另一个任务重问只有一次肯定直接读记录的同一问题，可按需补齐该题的搜索对照。其他新问题继续暂停。 |

一条建议不会自动执行工具或批准检查。明确的缺口优先于提前答复。证据不完整、题目或输入变动、评价撤回、任务重复贡献都会限制统计。原有同题偏好和跨题尝试分别记录，不能用一次迁移答复为自己建立新的同题对照。

**怎样整理重复和冲突。** 在原任务单独列出笔记，按 `method_review.rows` 中实际开放的动作决定。用当前候选和动作即可，不附加 `method` 或 `skip_reason`。例如 `{"op":"manage_learning","action":"pause_method","candidate":"<current candidate>"}`。

| 动作 | 作用 |
| --- | --- |
| `pause_method` | 暂停这条方法的参与，保留原件依据、分组、用户评价和历史记录。 |
| `merge_method` | 仅在恰有一份等价的有效方法、没有冲突或未解决的反例时，暂存本任务的重复项，保留对另一份修订的引用。不会改写对方或复制成绩。 |
| `recheck_method` | 对暂存项重新核实依据、当前发布、文件版本及适用的注册检查配置。确认后恢复其参与。不会执行测试，也不会撤销反例。 |
| `retire_method` 或 `forget` | 前者停止这一方法，后者按原规则移除本任务对该导航版本的活动贡献。两者都不改写历史审计。 |

核对 `method_control.revision`、`active`、`merged`、`persistence=checkpoint` 和对应持久事件。对方修订改变或退役时，本地重复项仍保持暂存，清单会提示 `merge_target_changed`。清单空间充足时，`cases` 按原组顺序列出统计，`selected_case` 为从零开始的索引。普通方法仍可在新版中使用。含新分组、控制或迁移字段的检查点须用兼容版本继续。[对照记录](reviews/method-transfer-20261229/REPORT.md)

#### 按任务目的决定是否沿用方法

在带检查点和可复验项目导航的自主命名会话中使用 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`，默认关闭。需要复盘后续交付时沿用[交付评价](#交付之后怎样让结果影响下一次选择)。

同样询问 `HarborRoute` 的三个字段，有人要看实际分支，有人要查所有调用方，也有人需要本次测试的结果。原任务在收到纠错、列出可管理的行后，可以用下面的 `task.notes` 参数声明这条方法面向哪种目的。例中两个名称都在原问题中被明确引用，在这次交付使用的两份完整原件里分别出现过。

```json
{
  "op": "manage_learning",
  "action": "remember_method",
  "candidate": "<current candidate>",
  "method": {
    "focus": "HarborRoute",
    "check": "trace_uses",
    "principle": "从实际分支确认常规和告警两条路径各自采用的值。",
    "counterexample": "如果要求验证运行结果，还需要当前版本的检查回执。",
    "cases": [
      {"fields":["lane","alert","timeout"],"check":"trace_uses","purpose":"behavior","try_related":true},
      {"fields":["lane","alert","timeout"],"check":"trace_uses","purpose":"behavior","alternate_focus":"DepotRoute"}
    ]
  }
}
```

- `purpose` 可选 `definition`、`behavior`、`callers`、`exception` 或 `verification`。省略时保持原有的字段匹配与统计方式。首次声明目的或改换目的，受影响的分组从新记录开始，未改动的分组沿用已有证据。
- `alternate_focus` 在该组替代主名称。必须同时有字段、检查和目的相同的主分组。两个分组单独匹配和计数，分别决定是否允许跨题。备用名称也计入 256 字节的总额度。原件必须支持各自声明的检查，查找使用位置要求该名称至少出现在两份原件中。
- 如果普通索引成功查询后没有给出线索，明确用反引号引用一个备用名称的任务还可通过完整字段集合定位同一份已发布导航。要求只有一个有效关联，公开名称没有其他候选，发布身份和文件版本都可复验。此时 `project_memory_lead.via` 为 `alternate_focus`。关联不证明语义等价。普通索引不可用时不走这条路径。

**先判断用途，再看实际依据。** 在收到带 `purpose` 的 `working_method` 且工具表确实提供参数时，可在首批 2–4 个完整原件的一个 `fs.read` 上写 `method_fit`，例如 `{"path":"harbor/policy.py","method_fit":"apply"}`。该批的其他读取省略这个参数。

| 选择 | 当前任务可采取的做法 |
| --- | --- |
| `apply` | 目的相符。按原件决定是否采用检查，保留收尾机会。 |
| `different` | 放下旧方法，按本题要求独立判断。 |
| `trace_callers` | 关注实际调用方。在有预算、名称和工具时可直接查找。 |
| `check_exception` | 对照例外条件与常规分支。 |
| `verify` | 查看当前获准的检查结果，证据不足就说明未验证。 |
| `unsure` 或省略 | 不据此给旧方法增加成绩。多次标注同一批也不算确认。 |

**读完可以改判。** 如果先接受、直接批读后才发现差异，并且当前 `search.grep` 提供 `method_exception`，可在下一次独立字面搜索中写 `{"pattern":"HarborRoute","literal":true,"method_exception":"check_exception"}`，也可选 `trace_callers`。必须有匹配的真实搜索、同版原件和完整可见结果。对此类已提交交付，`method_use.fit` 保留初判，`after_read` 保留改判。统计采用后者，`changed_after_read` 是其中的子集。这个参数不能把未采用改成采用。

声明了目的的分组只用明确接受、证据匹配的交付评估采用、闲置及节省。接受后未做实际检查仍可被判为未做。拒绝、沉默与结果好坏分别处理。模型的选择不会给自己的答复打分。实际授权、原件版本、独立任务、用户反馈和撤回规则照常生效。可见信息、预算或工具不足时按当前证据答复或说明限制，避免为了记录判断而增加调用。

#### 让原任务复盘后续结果

在自主只读调查可用、没有待处理的必需检查且首轮还能安排至少四轮工具操作时，原任务可能见到一条 `method_attention`。例如独立任务多次指出目的不同，或省去搜索后出现纠错。它会给出一个优先原因和数量，可以不作处理。想复盘时先用 `task.notes` 的 `{"op":"list"}`，核对 `method_review` 与 `guide_learning` 同一行。分组中的 `decisions` 单列目的选择，每个保留任务至多贡献一次，前后矛盾单列为 `mixed`。

如果清单实际提供 `keep_method`，可发送 `{"op":"manage_learning","action":"keep_method","candidate":"<current candidate>"}`。这只确认已看过当前依据。当前方法、用户评价、反例和其他任务都保持原状。新评价、撤回、相关任务或冲突变化后可能再次出现提示。复盘使用本任务和至多 32 个其他任务当前仍允许共享的结果，任务移出窗口也会改变可见依据。相同依据下切换任务或重启无需重复确认。也可以按清单修改范围、暂停、合并重复项或退役。保留操作沿用一次性编号、来源复验、Core 提交和检查点。写入新字段后应使用兼容版本继续。

#### 窗口滚动后比较关键行

在上述命名会话设置外同时开启 `FOCUS_AGENT_CONTEXT_BLOCKS=1`、`FOCUS_AGENT_READ_VIEW=1`、`FOCUS_AGENT_CONTEXT_CHOICES=1`。当前指令下，若上一份实际请求中的原文在新批读后移出窗口，且预算允许，可在 `read_window_index.view_choice` 看到刚移出的条目号和可见页面示例。条目号从 1 开始，对应同一消息的 `earlier_reads_outside_protocol`。提示至多一次，空间不足时可能只剩普通索引。

证据足够时可以直接答复。需要重新比较时，可单独调用当前工具表中的 `context.manage`，例如保留两段精确原文，同时让已读完的旁支文件以引用形式出现。

```json
{
  "op": "view",
  "ranges": [
    {"path":"harbor/policy.py","start_line":4,"end_line":6},
    {"path":"harbor/dispatch.py","start_line":5,"end_line":8}
  ],
  "background": ["harbor/journal2.py"]
}
```

每次替换本回合的选择。两组路径合计至多 8 个，互不重复，所选行段仍受总计 64 行和 4,096 字节上限约束。混用时要求同一指令下最近 128 个步骤内可复验的原生读取。优先从一份无关页面开始，避免改动过多历史前缀。具名的必需依据和关联来源仍受保护。模型需要检查实际行号、正文与 `read_range_status`，接受偏好不保证装入。历史版本可保留用于比较，不能当作当前事实。

用 `{"op":"view","ranges":[]}` 清除偏好，或换一组行段。失败的选择保留原有偏好。新读取仍交付本次请求的页面。暂放只影响请求副本，不删除记忆、释放引用保护或更改检查点里的原始记录。跨回合需要保留的线索继续使用具名视图或有依据的任务笔记。

#### 判断经验是否值得维护

在可复验导航、有检查点的自主命名会话中启用 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`。两项默认关闭。原任务可以在建档前了解重复程度，在有独立交付后决定是否继续维护。过程不会给其他任务打分或改变工具权限。

**先看有没有必要建档。** 可用的 `working_method` 邀请会给出其他保留任务中的相同原件和名称统计。具备足够依据时，`without_method` 还会给出没有相关方法参与的单次可比较交付数、决策总数、单批读取便获肯定的任务数及问题数。重复提交、换版和范围不同的样本不会补足这项比较。如果多次调查只用一批原件就成功，模型可以直接作答。确有必要记录放弃理由时，可在列出笔记后用 `skip_method`。

**再看维护开销。** 原任务收到的 `method_attention` 可显示维护轮数下限和后续可比交付少用的决策数。用一次单独的 `task.notes` 列表查询检查 `method_review`。空间足够时，行内的 `management` 提供以下信息。

| 字段 | 解释 |
| --- | --- |
| `changes`、`min_management_rounds` | 当前连续方法历次保存、复盘确认、暂停、合并、重新检查、策略提炼和撤回的可确认操作数，以及每次至少列出再修改的轮数下限。方法修订仍计入以前的操作。 |
| `evaluated_tasks`、`corrections` | 当前有评价或检查依据的独立任务数和其中的问题数。原始纠错与后续交付分别处理。 |
| `later_tasks_faster`、`later_decisions_saved` | 后续实际收到建议、选择了更短路径且得到肯定的可比任务数，以及它们相对参考路径少用的决策数。建立参考用的两条路径本身不计收益。 |
| `expanded_tasks` | 明确改判、沿字面搜索的真实命中打开了额外原件且有后续评价的任务。单列观察，不计入捷径采用或节省。 |

这些值按当前保留窗口重新计算。每个任务最多保留 8 条导航交付记录，至多参考 32 个其他任务的可共享记录。维护下限不含单独查看、未成功尝试、全局发布、历史上已丢失的操作或单独答复等开销。撤回、失效、样本退出窗口或分组变更可能使已展示的差额消失。此处的决策差额不能直接当成净节省或实际账单。

**让低优先级复盘等一等。** 当肯定性复盘行明确列出 `keep_method.review_after` 时，可在下一次单独的 `task.notes` 调用中使用该行对应的 `guide_learning` 最新编号。

```json
{"op":"manage_learning","candidate":"<current candidate>","action":"keep_method","review_after":4}
```

可以选择 2 或 4。累计足够多的新独立任务给出肯定或通过的检查后再提醒，重复任务不重复计数。先前证据变化、评价撤回、错误、拒绝和冲突可以提前结束等待。省略 `review_after` 只确认本次依据。等待期间仍可以主动列出、修改或退役。操作后检查 `method_review.revision`、`review_after` 和持久化回执。

#### 从不同分组提炼有例外的策略

当前支持一种限定的策略。两个或三个分组各自有独立证据时，原任务可以提议在目的相符且已知入口的新问题上，先批读原件，再按具体疑点搜索。普通问题仍可优先使用同题对照或分组自身的成熟证据。

例如先用 `remember_method` 保存以 `BreakwaterCost` 为主名称的检查方法。下列片段是其中的 `cases` 值。

```json
[
  {"fields":["base","weekend"],"check":"trace_uses","purpose":"behavior","try_related":true},
  {"fields":["base","total"],"check":"trace_uses","purpose":"behavior","try_related":true}
]
```

参与的分组必须明确允许跨题试用并声明同一目的。每组恰有一个有效对照，每个对照的两份同题答复分别先查使用位置和直接批读，均由独立任务交付并获得肯定。跨组问题不同，各组的任务不能重用。必须读到相同的完整原件和版本，检查路线及收尾方式可比，直接路径确实更短。冲突和反例会阻止提出这条策略。已有足够组内对照时沿用组内证据，不选择性截取有利样本。

列出后，只有 `method_review` 行同时显示当前完整方法和 `generalize_method` 时才可提议。使用同一行的最新编号。

```json
{
  "op": "manage_learning",
  "candidate": "<current candidate>",
  "action": "generalize_method",
  "strategy": {
    "principle": "普通站点的分配和金额都可以先对照策略与派发入口。",
    "counterexample": "特殊站点可能还有一层派发逻辑，会替换默认值。",
    "unless": "caller_override"
  }
}
```

`unless` 可用 `caller_override`、`different_conditions` 或 `verification_required`。原则和反例各为一条不超过 256 个 UTF-8 字节的私有判断。读者只接收类型化条件、当前已引用的名称和统计。其他任务不会收到原作者的解释。模型可以在 `fs.read.method_fit` 拒绝，也可以随实际搜索用 `method_exception` 改判。

- `working_method.across_cases` 表示收到跨组试用建议。所有参与分组都出现独立、获肯定且用更少决策的后续样本后才会到达 `supported`。在一组中反复成功不够。
- 已接受建议的读者若改判，并通过一次已核对的字面搜索又完整读到一个实际命中的文件，运行时可以记录 `method_use.expanded`。要求首批原件、搜索及额外文件的身份、版本和可见性均可核对。新范围与原范围分开。在这一结果获得评价后，原任务可看到 `broader_evidence`，相关组停止依赖原捷径。
- 原任务可用 `strategy_status` 查看状态。反例、两次继续搜索且获肯定、同名冲突或对照变化都可能停用建议。若清单提供 `withdraw_strategy`，可用该动作单独撤回策略，保留原有方法。重新提炼需要重新满足条件，并从试用开始。

#### 让模型核对自己对取证成本的预判

假设同一组结算规则反复用于不同站点。两次只看默认配置和常规调用方就能答对，第三次却漏掉特殊站点的覆盖条件。模型需要知道当初预计查多少、实际查了什么、答复后来有没有被纠正。这三个事实可以分别改变下一次判断。

在已配置项目记忆、来源核验、检查点和自主调查的共享命名会话里，保留 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`。选用 `FOCUS_AGENT_EFFORT_GUIDANCE=adaptive` 允许重复成功后精简提醒。用 `detailed` 可以保留常规详度，所有内容仍受实际容量限制。未设置时关闭。这个偏好来自操作者，模型的选择不会替用户更改设置。

**开局做可撤销的预判。** 有且仅有一条当前适用、明确分组和目的的经验时，先看 `working_method` 及本轮实际工具定义。如果列出了 `read_expectation`，可以在首个工具批次的同一次 `fs.read` 中填写两个字段。比如第一项读取可以使用以下参数，第二项只填另一个文件的路径。

```json
{"path":"harbor/policy.py","method_fit":"apply","read_expectation":"originals"}
```

| 预判 | 读完后仍需判断 |
| --- | --- |
| `originals` | 预计这一批原件足够。核对每项需求，发现例外时仍可推翻预判。 |
| `check` | 预计还需要一次核查。确认实际分支、调用方或当前授权验证是否会改变结论。 |
| `independent` | 预计需要第二种独立判断。只有分歧重要、工具可用、范围和额度允许时再考虑委派。 |

可以省略预判。先搜索也可以。首批需要 2–4 份不同的完整原件，实际送达父模型，且版本与已核对的原件一致。重复、拆在不同读取里、已经看过搜索结果或选择了不同目的时，预判不会成为样本。预判不能申请权限、触发工具或给自己打分。

**按实际交付复盘。** 在原有 `guide_results` 操作者接口中，`effort.expected` 记录当初预判，`observed` 区分 `originals`、`search`、`verification`、`expanded` 和 `independent`。只读过一批原件仍可能包含草稿复核。分别看 `parent_decisions` 和 `child_decisions`，它们不代表供应商请求或扣费。继续用 [交付评价接口](#交付之后怎样让结果影响下一次选择) 对确切任务、回合和反馈版本报告 `worked`、`needs_correction` 或 `withdrawn`。已提交的普通答复仍服从原有任务关闭策略。

- `working_method.same_profile` 只汇总其他保留任务中匹配当前服务配置、导航版本、分组、目的、策略和原件的样本。共享项目经验单独显示。没有匹配记录时无需猜测。每条路径按任务去重，纠错优先，不同路径的计数可能重叠。切换模型、端点或采样设置后不会合并这组统计，模型别名背后是否换版无法从配置得知。
- `expected_less` 表示预计原件足够，实际交付前又获得了证据。`expected_more` 表示预计还要核查或复核，实际只使用原件。两者都只数有评价的任务。尚未评价的交付不能支持缩短提示。提前回答、查得更多和答得更好要分别判断。
- 相同配置下至少两个不同任务对不同问题都预判原件足够并获肯定，且无冲突、未评结果或其他路线支持时，适用的定义或行为提示可缩短。两次预计补查但实际只靠原件获得肯定时，后续会邀请模型重新判断是否还要查。用户要求验证、缺失的原文、当前失败或反例仍然优先。
- 获评价的额外调用方必须来自真实搜索命中及随后的完整读取。适用时 `start_with=search` 提醒考虑先搜索再批读。不会复制旧路径或直接认定特例今天仍然成立。找不到额外调用方或只收到纠错不能触发这一条。
- 独立复核需要同一指令下的新请求、可核对的子方用量、当前版本和完整且实际送达父模型的引文与报告。只评价最后交付，不能把子方意见当正确答案。历史子决策数范围在 `child_rounds_min_max`，本轮上限以实际研究范围和预算为准。
- 每任务保留至多 8 条普通答复，另有最多 2 条独立复核答复。不会用新样本挤走仍在保留的纠错。独立复核不能参与直接路线的收益比较。在 `task.notes` 的 `op=list` 管理提示中，`independent_replies` 按行给出独立复核数量。原有仅本任务、暂停、恢复和遗忘动作覆盖两种记录。遗忘会移除活跃样本，原始审计历史保留。

**按本轮空间调整投入。** `evidence_pace` 和 `investigation_status` 在容量允许时附带 `space`。`pack_tokens_left_est_before_hint` 是加入本条建议前，本地打包估算尚余的输入空间。`parent_reserve` 包括答复及可能需要的复核。`previous_parent_input` 只描述同一指令内上一次确认送达的父请求输入与缓存读取，单位为 token。未报告、重试合计、口径冲突、跨重启等情况下会省略，显式报告的 0 会保留。历史命中不能预测下一次成本。提示空间不足时优先保留证据和行动选择。写入这些新字段后需用兼容版本继续。

#### 继续任务时核对进度和证据

在上述自主会话中，`investigation_status` 是父模型当前请求里的一条可选提示。它从已有任务状态、当前预算与实际可见页面生成。不会发起续跑、验证或委派，不能把普通答复变成持久完成。

| 时机 | 模型可以核对的事实 |
| --- | --- |
| `start`、`resume` | 当前目标下仍有的开放事项、旧下一步是否需要复核、当前检查缺口、已知读取的版本和可见性。启用 `FOCUS_AGENT_DIRECTION_HISTORY=replies` 时，已提交答复可以标为历史事实。 |
| `recheck` | 同一指令恢复后的首次核对。文件版本已刷新但尚未见到该版完整正文时，`changed_without_full_body` 提醒核对。若有余量且当前允许读取，`if_relevant` 可列出最多三个候选。 |
| `handoff` | `child_report` 区分有报告、报告不完整和只采集原文。显示实际进入父请求的引文数。能核对目标时，扣除父方已覆盖的同版原件后再提示具体缺口。引文完整不证明结论正确。 |
| `review` | 对已经安排且实际可见的草稿，检查当前目标、依据、例外和剩余工作。证据充分时可以答复，不能从计划或过期的下一步推断完成。 |

`file_reads` 按当前跟踪的文件区分整份正文、仅片段、未见匹配正文和版本待确认。它不枚举全部工作区，也不要求重读所有历史文件。预算不明确时不承诺后续轮数。没有新的工具机会时保留当前答复并说明限制。以上新字段写入检查点后，使用兼容版本继续。

#### 按交付结果调整分组与读取范围

在上面的自主调查配置中，`FOCUS_AGENT_EFFORT_GUIDANCE=adaptive` 或 `detailed` 允许模型比较自己的判断、按分组复核，以及在启用相应读取选项后安排后续上下文。默认关闭。以下决定各有自己的证据范围。

**保留一条经验中的有效部分。** 假设一条结算经验有两个分组，分别核对工作日的费用和节假日的例外。后者被纠正时，原任务的模型可在下一次有余量的调查中看到 `method_attention`。如果被纠正的是经过独立复核的交付，提醒会区分这类反馈和直接读取的结果。没有后台调用。新任务不会获得修改原任务记忆的权限。

先在原任务单独执行 `task.notes` 的 `op=list`。用 `method_review.rows[].row_index` 找到 `guide_learning` 的对应行，核对完整的 `private_claim.cases` 和 `case_controls`。只选择当次确实列出的操作及从零开始的下标。以下仅示范参数形式，实际使用时替换为本次显示的候选值。

```json
{"op":"manage_learning","action":"pause_case","case_index":1,"candidate":"0123456789abcdef0123456789abcdef"}
```

- `pause_case` 暂停所选分组。其他分组仍能使用各自的经验。依赖已暂停分组的跨组策略显示 `case_paused`，可以保留或撤回。暂停不会被当作新的证据变化反复提醒。
- `recheck_case` 须重新列出，使用当次候选及当前下标，在来源、版本和原始依据仍有效时恢复。即使随后关闭预判，在仍启用 deliberate 的会话里也可以核对和恢复先前暂停的分组。
- 下标只用于本次选择。持久记录绑定实际字段、用途和建立该分组的修订。编辑其他分组或调整显示顺序不会清除原有暂停和评价。重新启用后，尚未撤回的纠错仍能再次要求复核。这两种操作都不修改公开导航。
- 旧检查点不需要补造控制记录。写入新的分组控制后使用兼容版本继续。

**判断是否值得再请一位助手。** `working_method.same_profile.same_question` 只比较完全相同的问题、当前原件和分组、同一配置及相同预判下，来自不同任务的一次原件答复和一次独立复核答复。两边都须有操作者评价。相同问题下还有其他可比较的记录、评价不全或预判不同，就不作这项配对。复核成本包含子任务的决策。即便只有复核后的交付获肯定，也不能据此断定子助手造成了变化。

`other_fields` 单独展示同一方法、同一关注对象、目的、检查方式和原件下其他字段组的观察。需要至少两个不同任务和两个不同问题。它可以提醒模型核实条件，不能给当前分组添加成功、纠错或缩短提示的资格。操作者撤回评价、原作者暂停分组或切换模型配置后，下一次按仍然适用的记录重新计算。

**提前决定要保留的原文。** 在上述配置上另开 `FOCUS_AGENT_CONTEXT_BLOCKS=1` 和 `FOCUS_AGENT_CONTEXT_CHOICES=1`。可以再开 `FOCUS_AGENT_READ_TOGETHER=1` 随读取选择，或开 `FOCUS_AGENT_READ_VIEW=1` 单独选择。两项都开时，也能在保留重点行的同时把已看过的辅助页暂放为引用。

| 时机 | 模型可选的操作 |
| --- | --- |
| 首批读取前已经知道重点 | 对首批 2–4 个不同文件的每次 `fs.read` 都填 `"keep_lines":["quoted"]`。按用户当前明确引用的标识符，在每份完整原件中保留从第一次到最后一次命中及两侧最多两行。 |
| 读过原件才知道需要后续空间 | 条件合适时，`read_plan` 给出全文与选段的正文大小以及选择参数。已需继续读取时可把 `on_next_read` 加在下一批的一个读取上。只有独立视图可用时，按提示单独调用 `context.manage` 的 `op=view`。 |
| 辅助页读完就可暂放 | 针对该次 `fs.read` 指定 `"context":"background"`。父模型先看到完整页面，后续版本仍匹配且有活动范围时，旧副本才可能只保留引用。答复还需对照的页面可留在前台。 |
| 发现条件在选段之外 | 用新的路径和行号替换原选择。可在已需执行的读取中使用 `keep_lines`，也可以单独调整视图。使用 `"keep_lines":[]` 或 `op=view` 配合 `"ranges":[]` 清除偏好。 |

所有选择都受当前工具、预算和版本限制。单次视图合计最多 8 份文件、64 行、4,096 字节选段。首批按名字选择时，每个原件都须有命中，所有名字都须覆盖。混用模式、缺少名称、部分读取或范围超限不安装半份选择。用户明确点名的文件、验证要求和仍受保护的依据不能因暂放操作被降级。选择只改变当轮展示，原始观察和存储保留。

有 `read_selection` 时，`visible_now` 和 `unconfirmed_or_outside` 可帮助核对所选范围是否实际可见。它们不证明所有条件都在选段里。若后文改写行为却没有重复名字，应扩大范围。缩短早先的请求内容也会影响共同前缀。保留多少页要结合后续工作和实际用量决定。

**排查缺少记忆线索。** 在具备项目记忆和相应工具的 deliberate 会话中，查看开始决策对应的 `tool_surface_planned.report.memory_discovery`。区分 `no_catalog`、`no_match`、`match`、`timed_out` 和 `unavailable`。结合 `lookup_micros`、`deadline_ms`、`alternate_matched`、`search_on_surface` 以及 `lead` 判断检索结果、是否仍有显式搜索入口、提示是否入包。用相同回合和工具版本找到 `model_started`，再按操作编号查 `context_consumed`。模型是否实际搜索还要查工具调用。没有记录就保留未知。这些诊断仅供宿主核对，不进入模型请求。

#### 把两组独立复核经验用于下一次判断

沿用带检查点的自主调查配置，启用 `FOCUS_AGENT_MEMORY_AUTONOMY=1`、`FOCUS_AGENT_DECISION_NOTES=deliberate` 和 `FOCUS_AGENT_EFFORT_GUIDANCE=adaptive` 或 `detailed`。需要可识别的模型配置、已发布的资料导航和可核对的版本。独立复核是否可用仍由本次工具、路径权限和余量决定。

假设两个不同模块都要判断某个默认值会不会被调用方覆盖。在每个模块中，一个任务根据被纠正的交付写下有明确用途的分组。另两个任务分别在同一问题上选择直接根据原件答复和独立复核。两次都要先在首批完整读取中的同一个调用明确给出 `method_fit="apply"` 和相同的 `read_expectation`，随后由操作者独立评价实际交付。

- 运行时只考虑当前任务和最近 32 个其他任务中仍可共享的记录。每个任务至多保留八条活跃交付、两个方法保留位置和两条独立复核交付。只比较同一模型配置、同一预判、相同检查方式以及相同用途的分组。用途限于 `definition`、`behavior` 或 `exception`。核验和指定调用方的要求继续按当前任务处理。
- 两组比较须来自不同问题、不同导航、六个不同任务。每组须有一对可区分的交付，原件、版本和字段均可追溯。来源文件不能重叠，改名复制同一正文也不算独立样本。当前实现只处理恰好两组，更多候选时暂不选择。两组相互矛盾或两种回答都被纠正时，保留分歧，暂停提炼。
- 在其中一个原作者任务中单独执行 `task.notes` 的 `op=list`。查找 `method_review.rows[].distill_review_rule`，按 `row_index` 取同次 `guide_learning` 行的候选值。检查 `private_claim`、`case_index`、每组结果和实际轮数。复核轮数包含子任务，`child_rounds` 已计入。完整提案没有进入实际收到的请求时，无法使用这个操作。

例如模型可以提出下面的假设。候选值须替换为本次显示的值。

```json
{"op":"manage_learning","action":"distill_review_rule","candidate":"0123456789abcdef0123456789abcdef","strategy":{"principle":"默认值和实际分支有分歧时，考虑请另一位助手独立判断。","counterexample":"两位助手可能同时漏读外部调用方。","unless":"caller_override"}}
```

`principle` 和 `counterexample` 是不同的私有单行说明，每条最多 256 个 UTF-8 字节。`unless` 可选 `caller_override`、`different_conditions` 或 `verification_required`。运行时绑定比较依据并在保存前复查。另一位作者会看到 `already_covered`，不能替原作者改写。需要撤回时重新列出，再单独使用 `withdraw_review_rule` 和新候选，省略 `strategy`。撤回保留版本关系和原始反馈。

**第三个来源的使用方式。** 匹配的新任务可能在 `working_method.same_profile.other_guides` 看到两组比较及轮数，私有说明不会进入该提示。只有已提炼、仍有效且完整送达的规则才携带 `unless`。模型自行判断例外是否适用。它在预判一致、选择应用且实际读到当前原件后，才可能收到针对性的复核建议。两边都有效时提示额外工作量，复核后出错时提醒自行核对。若独立复核更好，还需工具和足够预算才提示考虑独立检查。没有自动派发、跳过必需验证或自动完成任务。

**下一次交付会更新判断。** 同预判下接收规则的交付单独记录，排除在新规则的对照样本外。原作者可查看 `after_review_rule`。只计有操作者评价的任务，重复回答不能冲掉纠错。出现纠错时，暂停这组建议并可向作者显示 `later_review_rule_correction`。它说明时间顺序，不能认定规则导致错误。撤回该评价后重新计算。撤回原始对照、改动版本或缺失可共享记录时则不能继续沿用旧依据。原始报告和检查点的留存边界仍然有效。

#### 给下次调查留下行号

**这一回合。** 开启上述自主调查及 `FOCUS_AGENT_CONTEXT_BLOCKS=1`、`FOCUS_AGENT_CONTEXT_CHOICES=1`、`FOCUS_AGENT_READ_TOGETHER=1`。在首批 2 到 4 份完整原件的每个 `fs.read` 上使用 `keep_lines=["quoted"]`。当选区内形如调用的名字还出现在区外，`read_selection.possible_gap` 可提供本次和扩大后的摘录字节数，以及下次确有新读取需要时可采用的 `on_next_read.keep_lines`。这只是一种词法线索，注释也可能命中。只看名字仍可能漏掉别名或其他文件。跨距过大时，`file_index_and_span` 给出从零开始的文件下标及候选起止行，模型可自行核对或补读。余量不足时可能仅显示 `call_name_outside`，也可能没有提示。`previous_parent_input` 只来自本指令上一次已确认的父请求，缺失时没有缓存估计。

**下个回合。** 对有检查点和资源版本核对能力的命名会话，开启 `FOCUS_AGENT_CONTEXT_BLOCKS=1`、`FOCUS_AGENT_READ_VIEW=1`、`FOCUS_AGENT_INVESTIGATION_VIEWS=1` 和 `FOCUS_AGENT_VIEW_EVIDENCE=1`。在模型实际收到完整文件后，单独调用 `context.manage`。即使任务全程只读，也可以给准备再看的行命名。

```json
{"op":"view","name":"charge_basis","question":"复查金额和例外分支","remember_lines":[{"path":"harbor/policy.py","start_line":4,"end_line":6},{"path":"harbor/dispatch.py","start_line":5,"end_line":8}]}
```

- 使用上一个已接收请求中版本仍匹配的整份原件，每份至少 2,048 字节。每个文件一个闭区间，1 到 9 行，内容非空且小于文件一半，每段最多 1,536 字节。沿用八个路径、64 行、4,096 字节的总选区上限。不能混用 `focus`、`ranges` 或 `background`。提交回合后才保留，最多四个命名视图。
- 后续同任务的指令唯一提及该名称时，可按仍然留存且版本确认的原件恢复。查看 `investigation_views.sources` 中的 `basis="reader_plan"` 和 `excerpt_lines`。仅有摘录时 `window_in_packet=false`，它指整份原件。明确要求原文件的独立需求优先。失效的页需要重新读取。视图不增加正文副本、保留期限、读取权限或验证结论。
- 同名保存替换视图，普通命名 `focus` 可替换掉旧选行。指令被淘汰或同文重新提交导致原输入身份退出时，挂在旧输入上的视图也会退出。切换任务不会带走它。

旧检查点没有这些字段时沿用原有行为。已保存新规则、预判标识或选行计划的会话应使用兼容版本续接，旧版本可能拒绝新字段。

[查看原生会话对照和限制](reviews/review-rules-20261231/REPORT.md)

#### 让方法暂时退出日常提示

在上面的自主调查配置中，原作者可以选择 `shelve_method`。适合一段时间用不上，但将来可能再次需要的方法。它保留作者的原始记录、分组、评价和修订关系。符合条件的方法可以移入保留区，腾出活跃位置。独立复核仍限两条，跨任务观察仍限最近 32 个其他任务。收起不改动已发布的导航。

先单独调用 `task.notes` 的 `op=list`。核对 `method_review` 的完整 `private_claim`，并按 `row_index` 取同次 `guide_learning` 的候选。只在当前行明确允许时单独执行。下面的候选值仅作示例。

```json
{"op":"manage_learning","candidate":"0123456789abcdef0123456789abcdef","action":"shelve_method"}
```

- 至少一个未暂停的分组需要声明用途。新任务仍可按正常流程找到已发布导航，但不会收到这条方法的建议。只有实际收到同版完整原件、字段和来源匹配、适用范围唯一的新交付，才可能记下本次收起操作的摘要。这个标识不能用来读取原任务。
- 同一模型配置下，一个分组有至少两个不同任务、不同问题获得有效评价，或有一次交付需要纠正，原作者可在有余量时收到 `shelved_demand` 或 `shelved_correction` 提醒。打开列表核对计数。只有明确的操作者评价才计入。重复请求和历史交付不能当作新增需求，收起期间的交付也不能算作采用该方法的成绩。
- `keep_method` 确认看过这批结果，继续收起。撤回评价会重新计算。恢复要在新列表里明确选择 `recheck_method`，重新核对原始依据、公开版本和来源文件。再次收起会开启新的观察期。旧记录不会自行激活方法。单纯想停止使用和提醒，可使用普通的 `pause_method`。遇到已确认的重复方法，仍可按原有条件选择 `merge_method`。
- 只有收起的方法可管理时，列表省去新建方法的输入参数。主动查看列表且预算允许时，运行时可用部分可选历史和引用的空间容纳管理信息。最多预留输入上限的八分之一，且不超过 768 个估算 token。必需材料、工具和答复仍优先。候选没有送达时不能执行对应编辑。

#### 收起方法后怎样腾出位置

普通交付保留八个活跃位置。系统还会按原交付顺序，把最多两条已收起的方法或基于纠正的退役决定放进保留区。仍在支撑路线试验的记录须留在活跃区。同一条交付只计一次。查看作者的 `guide_results`，保留区中的记录有 `in_method_reserve=true`。旧检查点沿用原顺序，载入后按已提交的操作重新计算所属区域。

- 确认依据仍有效且有位置时，`recheck_method` 才能恢复。列表里的 `rolls_unrated_reply=true` 表示会轮换一条普通、未评价的观察。若没有可用位置，列表会显示 `active_history_full`，不会给出无法执行的恢复动作。可以先处理另一条已经不适用的方法。
- 收起期间，原回复上的纠正仍可约束建议。退役会移除私有方法内容，保留原来的反馈和决定。撤回评价也不会重新启用旧方法。改变统计范围、暂停和忘记仍受原任务及精确修订限制。
- 保留区与活跃记录一起写入同一检查点。任务快照共享不可变的方法内容，编辑时才复制。存储预算和模型实际能看到的内容分别计算。不要据此估计文件体积或费用会下降。

#### 让模型先提出一次读取试验

在启用 `FOCUS_AGENT_DECISION_NOTES=deliberate` 和 `FOCUS_AGENT_EFFORT_GUIDANCE=adaptive` 或 `detailed` 的有检查点会话中，模型可以发现自己把同一组原件拆成多批读取。需要可识别的服务配置、已交付的回复、2 到 4 份不同的完整文件和已逐一找到的引用名。只有直接读取原件的工具调用才符合条件。查目录、搜索、查询导航或执行核验的混合过程不产生这项起点。

模型可以忽略提示。若认为这些文件能独立读取，单独调用 `task.notes` 的 `op=list`，查看 `guide_learning.route_trials` 中的 `whole_files_read_apart`、批次、决策、工具次数和允许动作。用同一列表中该行的一次性候选单独选择一个动作。下例的候选仅作占位。

```json
{"op":"manage_learning","candidate":"0123456789abcdef0123456789abcdef","action":"test_batch_related"}
```

- `test_batch_related` 预测其他任务在同一配置、导航修订、原件版本和引用字段下，换一道问题仍可一批读齐。保存前再核对来源。只有实际收到提示、提交非空回复、最终证据一致、确实一批读齐且减少决策、没有增加工具调用的交付，才算一次支持。要得到两票，必须来自不同任务和不同问题。重复试同一题不能提供第二票。
- `skip_batch` 对本次观察停止邀请，不影响其他试验。`withdraw_trial` 撤回已提出的试验。模型自行决定是否提出或撤回试验。旧答复不会被追认为新试验的结果。
- 在相同终态证据上没有节省、又读了一遍、收到纠正或已登记检查失败，都会让这条捷径停止推荐。通过检查单列，不能用来证明读取更省。更换页面和缺失原件也不计成功。交付结果仍由本地操作者报告。
- 复盘时把 `observations` 和 `batch_effort` 分开看。前者限制独立支持票。后者逐次统计可比较尝试的决策差值，另列不可比较次数，以及提出和修订试验所用工具次数的下界。这个下界没有计入失败的操作、复盘或最终答复。不能直接换算成净节省或供应商费用。

#### 在已知路径上试验先读再搜

沿用有检查点的 `deliberate` 自主调查和 `FOCUS_AGENT_EFFORT_GUIDANCE=adaptive` 或 `detailed`。当用户已经指明文件、模型先完整搜索符号、所有命中恰好是这些文件，且随后一批读齐并交付时，模型可以在原任务里重新考虑这一步搜索。仅使用未经其他策略引导的观察。过滤搜索、范围不完整、额外命中或没有提供全部路径时不建立这个起点。

单独调用 `task.notes` 的 `op=list`，查看 `guide_learning.route_trials`。如果该行显示 `named_files_located` 且提供相应动作，可用同一轮的候选单独提出试验。示例中的候选需要替换。

```json
{"op":"manage_learning","candidate":"0123456789abcdef0123456789abcdef","action":"test_named_first"}
```

- `skip_named_first` 停止本次邀请，`withdraw_trial` 可以撤回已提出的试验。操作不会触发文件读取、搜索或项目发布。
- 后续任务须有不同的任务和问题、相同的服务配置、当前导航、完整来源版本、符号和字段，并再次明确给出那些路径。运行时重新核对原搜索的全部文件版本与目录成员，包括未命中的文件。扫描记录已退出保留范围、索引变化或无法核实时，停止给出捷径。
- 出现 `route_trial.on=named_first` 时，模型可以先读原件。如果用户要求搜索、需要查调用者或第一个文件才给出后续路径，继续完成相应检查。多读了别的文件时独立记录，不能把证据范围不同算成节省。纠正、没有节省或同一证据上的登记检查失败都会阻止继续推荐。可回到作者任务查看 `observations` 和 `batch_effort`。

#### 判断读取试验有没有省下决策

在有检查点的命名共享项目中启用自主调查、记忆管理、`deliberate` 笔记和工作量提示。再设置 `FOCUS_AGENT_LEARNING_REVIEW=1`。这个选项默认关闭。需要可核对的服务配置和文件版本。下面是四个相关配置值，工作量也可选 `detailed`。

```json
{
  "FOCUS_AGENT_MEMORY_AUTONOMY": "1",
  "FOCUS_AGENT_DECISION_NOTES": "deliberate",
  "FOCUS_AGENT_EFFORT_GUIDANCE": "adaptive",
  "FOCUS_AGENT_LEARNING_REVIEW": "1"
}
```

作者可以按原流程单独调用 `task.notes` 的 `list`。如果本次 `guide_learning.route_trials.options` 的一行给出了 `reply_with`，在单独选择该动作时可以同时附上普通答复。示例中的候选需要换成本次实际收到的值。

```json
{"op":"manage_learning","candidate":"0123456789abcdef0123456789abcdef","action":"test_named_first","reply":"已记录这次读取试验。需要核对调用者时仍会搜索。"}
```

- 支持 `test_batch_related`、`test_named_first` 或撤回相应读取试验的 `withdraw_trial`。必须是本次指令开始后的独立列表和单项操作。不可对其他路线、暂停、跳过、遗忘或旧候选复用答复。
- 编辑通过校验、写入检查点、工具成功结束后，草稿才进入原来的答复审查流程。普通答复仍不关闭持久任务。中断后可能留下已生效的编辑。未确认交付时，完成成本保持未知。
- 再次查看时，`decision_balance` 报告可归因于单项试验的保留样本。`saved_after_edits` 等于同一范围的可比决策节省减去额外决策、提出试验和撤回试验所用的已知决策。正数表示少用，负数表示多用。单独列出后续被纠正、证据不同等 `excluded` 尝试和多个试验共同参与的 `joint` 尝试。单独打开列表的复盘、混合回合、失败重试及其他未归因工作没有计入。它不能给答案打分或换算成供应商费用。
- `observations` 仍按独立任务和问题判断支持。原作者有时能在新回合的 `project_memory_lead.review_route` 里直接看到简短结果。即使已省下决策，反例也会暂停建议。撤回后仍可查看原记录，缺少撤回成本时标明 `withdrawal_cost_unknown` 并省略差值。原记录被淘汰后，这项记录随之退出。后续任务进入或退出最近 32 个其他任务的观察范围、撤回评价或停止分享，统计会随之变化。

[查看试验和实际请求量](reviews/learning-stewardship-20270102/REPORT.md)

#### 在读取后保留一次搜索机会

同样的调查配置可选用 `FOCUS_AGENT_SEARCH_CONTINUITY=requested`。在首批的一个 `fs.read` 上加 `keep_search=true`，表示可能还需要查看调用者。这个偏好不会发起搜索。

```json
{"path":"harbor/policy.py","keep_search":true}
```

也可使用 `automatic`，让运行时在符合条件的短读取过程中自动尝试保留。未设置或其他值均关闭。两种配置都要求前次请求实际提供过只读 `search.grep`，且本次能从当前工具目录取得相同定义。仅限当前指令内最初两批成功的完整读取。已执行其他工具、需要换一组参数或工具、进入仅答复阶段或预算不足时，不能依靠这个偏好继续使用搜索。

普通工具选择、所需证据和提示先按原规则组装。仅利用剩余空间尝试恢复同一张工具表。若需要的工具未出现，按当前可用的发现流程加载，不能凭历史菜单发起调用。纯阅读也会付出参数说明或工具定义的输入成本。实际选择取决于后续是否经常需要搜索。

[查看工作量与前缀对照](reviews/project-continuity-20270101/REPORT.md)

#### 从第一批读取准备下次调查

同时启用[首批选行和命名证据](#给下次调查留下行号)的设置。模型预期还要回到某个分支时，可在首批 2 到 4 个完整 `fs.read` 上使用相同名字。每个调用都带上同一个 `keep_lines` 参数。

```json
{"path":"harbor/policy.py","keep_lines":["plan","charge_basis"]}
```

原件每份至少 2,048 字节，每份的字面命中须落在 9 行以内。系统可以缩短外围补充行，不能裁掉命中来凑数。用 `read_selection.planned_view` 和实际可见范围核对计划。`revise` 可调整原选区，紧接着的单次新读取可用[第二段原文](#保留相隔较远的两段原文)的 `also`。清空选择即放弃计划。互相依赖的读取仍应保留先后顺序。

遇到区外重复调用，先检查它是否影响答案。若研究范围、工具、预算都允许，`evidence_pace` 还可能出现 `planned_branch`。模型可以自己核对，也可以用中立问题请求独立检查。父任务要给接收结果和收尾留出空间。收到请求回执不代表子任务已执行。子任务意见不会自动改写选区。

决定保留时，在工具参数中确有 `remember_selection` 且选区仍可见时，单独调用 `context.manage`。可用 `question` 留下下一次要解决的问题。

```json
{"op":"view","name":"charge_basis","remember_selection":true,"question":"最后的分支是否仍受中间条件限制？"}
```

`staged_until_turn_commit` 只表示已暂存。正常提交后再保存位置、完整原件的版本引用和可选问题。未确认或提交前取消都不会留下新的计划。原有 `remember_lines` 仍可单独指定每个文件的一段。

同一任务后续明确提到唯一的视图名，且原始输入和正文仍可用、版本匹配、预算允许时，才会按引用恢复。检查 `investigation_views.sources` 的 `excerpt_lines` 和 `separate_lines`。`between_not_fully_visible` 表示两段之间的行尚未全部出现。若答案取决于其中的条件，补读这些行。`separate_outside_packet` 或 `main_outside_packet` 表示相应正文未随请求送达。显式要求的全文和必要证据始终优先。

[查看原生会话对照与限制](reviews/memory-initiative-20270101/REPORT.md)

#### 告诉模型一次交付哪里可以改进

本地操作者可以给 `report_guide_result` 加上可选的 `reason`。先用 `guide_results` 检查交付及当前修订。下面是一次纠错的命令格式，示例身份和版本须替换为实际值。

```json
{"id":"explain","command":{"op":"report_guide_result","task_id":"11111111-1111-4111-8111-111111111111","turn_id":"22222222-2222-4222-8222-222222222222","expected_revision":0,"result":"needs_correction","reason":"missed_condition"}}
```

| 原因 | 配套结果 | 影响 |
| --- | --- | --- |
| `missed_condition` | `needs_correction` | 重新比较条件和例外。若有具体缺口，可检查调用方 |
| `premature_answer` | `needs_correction` | 在收尾前逐项核对结论和未解决的问题 |
| `unproductive_search` | `worked` 且实际调查为 `search` | 再次打算检查时，先指出搜索要解决的缺口 |
| `redundant_review` | `worked` 且实际调查为 `independent` | 再次预判需要独立复核时，先指出需要独立判断的分歧 |

同一条交付只记录一个原因。不要给 `withdrawn` 附带原因。重复相同评分不修改记录。若只想换原因，先按当前修订撤回，再按新修订重新评价。旧记录没有原因时维持原状。模型工具不能自行写入评价。

有预判的后续调查按配置、方法修订、分组和实际读取的证据分别统计。读取 `working_method.same_profile.reported_reasons` 时，每个原因的计数按任务去重。两种工作量反馈至少需要来自两个不同任务和两个不同问题，遇到未评价、相反证据或必需核验时保留原有检查边界。当前请求没能显示原因时，它不会暗中改变下一步检查建议。

#### 保留相隔较远的两段原文

启用上述首批按名选行选项时，如果同一文件的调用名还出现在选区以外，`read_selection.possible_gap.separate` 可以给出第二段位置和合计摘录字节数。模型可以在紧接着的一次单文件新读取中选择保留它，也可以另选行号、补读或忽略提示。

```json
{"path":"harbor/journal2.py","keep_lines":["also","harbor/dispatch.py:84-87"]}
```

前一请求必须已收到首批全部完整原件。只允许原选区文件上的一个额外片段，1 到 9 行，中间至少空出一行。合计仍限 64 行、4,096 字节。用 `keep_lines=[]` 清除，或用新的选区替换。默认只在当前回合有效。若首批明确使用了 `plan`，可另行确认保存引用。

只有确实进入当前请求的 `read_excerpt` 正文才会增加相应的可见范围。检查 `separate_visible`、`new_read_outside` 和实际行号。若当前原件不完整或空间不足，额外摘录可能缺席。中间未覆盖的行仍需单独核对。重复的调用名是词法线索，别名、注释和跨文件覆盖会限制它的作用。

[查看可复跑的本地比较](reviews/memory-lifecycle-20270101/REPORT.md)

旧记录没有新增字段时仍可使用。保存了新状态或带有原因的报告后，旧程序可能无法读取新检查点，请用兼容版本续接。

#### 如何提议修订或合并

另启用 `FOCUS_AGENT_CONTEXT_BLOCKS=1` 和 `FOCUS_AGENT_READ_TOGETHER=1`。在同一指令里明确查询导航，再用父模型自己的完整原件和选行决定新的范围。修改一份导航涉及的行段时，可以得到 `revised_guide`。如果最近两条独立查询的导航各自贡献了对方没有的文件，且选区覆盖两边的文件，可以得到 `combined_guide`。每个文件仍限一个 1–8 行的区间，总共最多四个文件。两次查询不能用一页模糊匹配替代。

模型可以忽略 `lesson_candidate`，也可以立即使用 `task.notes retain` 和新的本地 ID，或按 `task.notes plan` 自行改写。保存候选前会复验相应的公开版本和所依据原件。保存后的依据来自父方原生读取。两份旧发布都不会自动改变。公开修订仍需原发布者和单独批准，保留或撤回旧发布按既有流程处理。

#### 调查哪些行，何时停止

还需启用[模型选择的只读子研究](CONFIGURATION.md#read-only-research-child)，并在操作员配置中允许所选路径。普通调查仍可只提供问题和路径。需要明确停止条件时，父模型可以在单独一次 `research.request` 中追加 `review`。每份文件一个目标，每个目标 1–3 行，文件与目标一一对应，最多四份。目标指定需要复核的内容，实际授权仍按既有文件范围和 Core 逐次审批执行。

只需取证时，可以让子模型在一次读取批次中收集原文。

```json
{
  "question":"找出普通和告警事件的默认分支。",
  "paths":["harbor/policy.py","harbor/dispatch.py"],
  "max_decisions":1,
  "gaps_only":true,
  "review":{"intent":"collect","targets":[
    {"path":"harbor/policy.py","start_line":4,"end_line":5},
    {"path":"harbor/dispatch.py","start_line":4,"end_line":5}
  ]}
}
```

`collect` 是唯一可将子决策上限设为 1 的调查。请求全部路径先通过范围检查。`gaps_only` 仅跳过已完整可见、同版且确实包含目标行的父页。全部目标完整读到且没有读失败时，以 `target_lines_read` 结束，不额外请求子模型解释。提前返回意见但没读齐时，以 `collection_incomplete` 结束，保留可复核的读取范围，不将意见当作正式分析。预算先用尽时仍给出相应预算原因。

希望子模型主动寻找反例时，使用 `challenge`。提供不超过 192 字符的单行假设，保留至少两次子决策的额度，不能同时开启 `gaps_only`。

```json
{
  "question":"告警分支是否使用普通默认值？请查找能推翻假设的条件。",
  "paths":["harbor/policy.py","harbor/dispatch.py"],
  "max_decisions":3,
  "review":{
    "intent":"challenge",
    "hypothesis":"普通事件和告警事件总是使用同一条线路。",
    "targets":[
      {"path":"harbor/policy.py","start_line":4,"end_line":5},
      {"path":"harbor/dispatch.py","start_line":4,"end_line":5}
    ]
  }
}
```

子模型在 `research_goal` 中看到假设、目标和本次已读取的位置。它可用 `supports`、`contradicts` 或 `unresolved` 表达判断，另列短引用 `claims` 与未决问题 `open`。父模型的 `research_check` 将目标原文与子意见并列。只有所有目标行都被可核引文覆盖、没有读失败、无效引文和未决问题，且子方给出明确方向时，`cited_verdict` 才可能为真。推理是否正确仍由父模型结合任务判断。原文片段不计为父方读取，不直接生成可发布经验。

每个摘录最多 256 字节，整张检查提示最多 2,048 个正文 UTF-8 字节。截断行不能计入覆盖。放不下时可以只给范围和未决状态，或省略提示。每次重新呈现前核验来源版本，冷恢复还需重新授权。切换到不支持该目标的模式时不复用该定向交接。

#### 没有预设结论的独立调查

在 `deliberate` 模式下，父模型可以选择 `review.intent=independent`。至少留两次子决策，选择一至四个已获准的文件。已知关键位置时，每个文件指定一段一至三行的目标。还不知道位置时，可以把选行交给子方。该模式不接受 `hypothesis` 或 `gaps_only=true`。如果只缺少几行原文，`collect` 可以只使用一次子请求。

```json
{
  "question": "请根据两份文件分别算出普通和加急费用，检查例外。",
  "paths": ["fees/base.py", "fees/dispatch.py"],
  "parent_answer": "初步估计普通和加急费用相同。",
  "max_decisions": 2,
  "review": {
    "intent": "independent",
    "targets": [
      {"path":"fees/base.py","start_line":2,"end_line":4},
      {"path":"fees/dispatch.py","start_line":8,"end_line":10}
    ]
  }
}
```

父方应在 `question` 中保留问题和必要条件，避免写入自己的预期答案。运行时会传递这段问题，不判断自然语言是否中立。子方不接收父方的调查笔记或假设字段。它可以先批量读取，再逐项返回 `claims` 和 `open`。每条意见使用目标文件名、起止行和一条发现。每条发现和每个未决问题都限单行 160 字符。

顶层 `parent_answer` 可省略，仅在 `independent` 时可用，限非空单行 192 字符。它保留在父方原始工具调用里，准入核对后从子任务参数和可恢复的研究交接中移除。不要在其中写入秘密。若父方第一份交接请求仍有该调用和经过核对的摘录，且有多余空间，`research_comparison.quoted_lines_visible_before` 按 `research_check.targets` 顺序给出对照。比如 `[true, false, null]` 表示第一段同版原文在委派前的请求里已可见，第二段当时未完整可见，第三段本次没有可核对的摘录。由父模型判断是否改变结论。这个提示不增加模型调用，也不代表任何意见正确。

行号包含两端，例如 8 到 10 正好三行。不要把完整长文件作为单个目标，也不要让独立调查跳过父方已经看过的文件。若一次无效请求被确认拒绝，下一轮仍有至少两个子决策时，`research_scope` 可提供修正建议。无效请求不会自动重试。

父方的 `research_check.findings` 与目标行段按位置对应。只有引用身份唯一且能重建的完整原文才可配对。文件名或行号越界、多余的裁决字段或超出四条引用的上限会使整份意见失效。超长单项会被省略，其他合规意见仍可显示。`omitted_findings` 和 `omitted_open` 在有省略时给出数量。空间紧张时优先保留原文，不能只留下失去原文的意见。

`all_targets_cited` 表示每个目标均有当前可见的对应意见。在同一目标内另列的局部引用会单独省略，不能替代完整引用。重复完整引用仍然使整份意见失效。`report_complete` 还要求没有失败读取、遗漏意见和未决问题。两者均不保证分析正确。父模型可以核对条件、补读有争议的原件，或保留不确定性。这次子报告不能直接成为可复用的经验。

#### 让子方自己定位原文

父方单独调用 `research.request`，省略 `review.targets`。显式的空数组不合法。

```json
{
  "question": "核对普通和加急两种情况，指出计算依据和不确定之处。",
  "paths": ["fees/base.py", "fees/dispatch.py"],
  "review": {"intent": "independent"}
}
```

子方可以批读，也可以先读一部分。交回报告时每个文件只能给一条完整引用，选择自己实际读到的连续 1–3 行。下节示例的 `answers` 在自选模式按 `claims` 的顺序从 1 计数。仅在最后一次子决策且全部原件仍完整可见、没有读取失败时，`research_budget.report_only` 为真，子方只能提交报告。空间允许时，工具结果副本带有 `numbered_lines`，其中每项为行号和该行原文。子方看不到父方的 `parent_answer`。

在这一次仅报告的请求里，若出现 `research_goal.file_numbers`，它与 `paths` 按位置一一对应，从 1 开始。带行号的结果副本也会标明 `file_number` 和 `max_quote_lines`。例如先读了列表中第二个文件，要引用它的第 4–5 行，可以提交 `[2,4,5,"触发条件在第 4 行，结果在第 5 行"]`。所有引用统一使用编号或统一使用完整路径。混用、越界、重复编号都不能建立可信映射。先给路径报告和父方答复留出预算，余量够时才一起提供编号说明和带行号的原文。未显示编号时使用完整路径。留存交接按原路径核对，恢复时不会给历史报告重新编号。

范围匹配且原文可重建时，父方会看到 `research_check.selection=child`。若漏填 `open`，`open_status=not_reported` 且 `report_complete=false`。若漏引文件或存在过长、未读的范围，对照会显示 `selection=unconfirmed`，只能保留其他独立核实的原文，不能借此取得意见或字段对照。身份歧义、范围外文件、重复键或多余字段会使自选映射失效。恢复时仍需重新授权和核对原件。采集回执只说明读到了哪些行，不包含独立判断。

子方在实际收到编号的仅报告请求里，若只需引用一行，也可以给出 `[2,5,"这一行决定告警分支"]`。这里第一个数字是文件编号，第二个数字是行号。只会核对第 5 行。已有四项形式仍支持连续的 1–3 行，不能通过简写把过长或越界的范围变成有效引文。

#### 独立判断在哪些字段上不同

如果父方已经有暂定值，可以把单行 JSON 对象作为 `parent_answer`，例如字符串 `{"普通":30,"加急":30}`。问题本身应说明需要核对“普通”和“加急”，不带父方数值。子方可以用 `answers` 把结论连到目标，序号从 1 开始，按照请求的 `review.targets` 排列。每个实际核对的目标写一条完整引用。多个计算结果可以引用同一个目标。

```json
{
  "claims": [
    ["fees/base.py",2,4,"基本费为 30。"],
    ["fees/dispatch.py",8,10,"加急时另加 5。"]
  ],
  "open": [],
  "answers": {"普通":[30,[1]],"加急":[35,[1,2]]}
}
```

双方各最多八个字段。子方键限 48 个 UTF-8 字节，仅用字母、数字、下划线、连字符或点。值可以是布尔值、整数或非空短字符串，字符串限 96 个 UTF-8 字节且无控制字符。数值和字符串按类型区分。引用缺失、重复编号、原文未到达或该意见被裁掉时，相应字段不参与对照。

若当前输入已容纳核对表和委派前后对照，父方可能再看到 `research_differences`，示例中的分歧为 `["加急",30,35,[1,2]]`。父方可以检查这两个目标的原文，或自行补读。若父方确实收到该对照并紧接着提交普通草稿，既有复核请求才可能显示 `research_reconsider`。它区分保留原值、与子方相同、采用其他值和无法比较。不新增模型轮次，不推断改判原因或哪一方正确。换指令、重新打包失去依据或冷恢复后不重放该对照。

独立复核需要子方能够读取并返回判断。若参数被拒后只够一次子读取，`research_scope.collect_only` 会标出限制。可补收缺少的原文，并向用户说明未完成独立复核。

如果委派时没给 `parent_answer`，父方仍可先写自己的普通答复。只有父方收到完整的核对表、有效引文与空的 `open` 列表，且紧随其后的既有复核仍能核对同一报告和草稿，才可能看到 `research_draft_check`。例如 `["alert","quartz","cobalt",[2]]` 依次列出字段、草稿值、子方意见和核对表中的引文位置。只比较同名的简短标量，数值与字符串分开。模型可以保留或修正草稿，有工具和额度时也能按引文补查。没有分歧就不增加说明，也不为此安排新请求。公开的引文只证明相应原文可核验，不能证明判断正确。

#### 为答复留出空间

当只剩一个可用于子方的请求时，工具只允许 `collect`。父方答复及尚未使用的自主复核仍单独预留，输入和输出额度仍需通过检查。有配置但无法确认的累计账本不会产生可用次数。未配置账本时沿用任务决策上限。

已进入只读调查的自主任务，如果可信累计账本显示只剩一次请求、没有未决预留，且没有必须继续执行的验收要求，可以把这一次留给普通文本答复。在工具省略审计中可看到 `provider_budget_finalization`。来源过期时仍拒绝旧答案。这不授予新权限，也不把 `OperatorClosureOnly` 任务标为已完成。

旧检查点缺少 `guide_preferences` 时按空集合读取。写有新字段的检查点和新事件应使用兼容版本读取。Rust 客户端构造 `ResearchRequest` 时为普通调查传 `review: None` 和 `parent_answer: None`，对 `TaskNoteRequest::AssessGuide`、`RuntimeEvent::GuideAssessed`、`ResearchStopReason::TargetLinesRead`、`ResearchStopReason::CollectionIncomplete` 和 `ToolSurfaceOmissionReason::ProviderBudgetFinalization` 补充穷举处理。详见[本次验证与限制](reviews/deliberate-20261224/REPORT.md)。

对于父方主动委派的只读调查，消费确认须匹配本次操作和指令版本。仅从检查点恢复交接不算已消费。仍有预算时，模型可以补查部分交接留下的缺口。符合普通只读调查条件且确认只剩一次请求时，父方可保留文字答复机会，即使交接只覆盖了部分目标。如果模型自行给出非空答复，交接已被本次请求消费，且已结算的请求余量为零，运行时会略过无法执行的可选复核。验收、未决验证、来源新鲜度和提交检查仍然生效。

若 `collect` 使用 `gaps_only=true`，所有目标均已由父方覆盖，子方可能根本没有启动。这时 `research_status` 会说明 `child_decisions=0`。停止记录持久化、提示确实送达且对应请求已被消费后，符合条件的最后一次决策可以留给文本答复。用户要求独立复核时，应明确说明没有取得独立意见。

#### 逐次读文件时追加关键行

在 `deliberate` 下同时打开 `FOCUS_AGENT_CONTEXT_BLOCKS=1` 和 `FOCUS_AGENT_READ_TOGETHER=1`。假设模型先读到定义，后来决定继续核对调用方，可以分两轮调用 `fs.read`。

```json
{"path":"fees/base.py","keep_lines":["2-4"]}
```

```json
{"path":"fees/dispatch.py","keep_lines":["extend","8-10"]}
```

也可用 `["extend","this"]` 选择新返回的整个页面。一次批读要在每个调用上都标明追加，每个文件只能有一个区间。旧选区须属于当前指令，仍是同一版本，并在发起追加的父方请求中可见。整组继续共享八个文件、64 行和 4,096 字节的上限。若任一步不合格，原选择保留，成功读取仍是成功。接受时 `read_selection.carried_files` 给出沿用的文件数。普通标记替换选择，空数组清空偏好。

首次单独选中一个文件的行段后，如果问题里明确标出代码符号，仍有两次工具机会且工具可用，模型可以通过 `source_lookup.find_source` 查找其他使用点。无需为这个选项继续工作。压缩时仍保留核对旧项目记忆所需的新版完整原件，选择、外置和存储删除各自独立。

#### 补读比选区更宽时

沿用上面的开关。模型看到第 3–4 行的选区，随后单独补读同版第 3–5 行。父模型确实收到含新增行的完整页后，后续最多两次已消费的父请求可以临时保留这页。如果连续两次补读不同文件，第二次到达后两页可以一起保留两次，方便草稿和复核比较。第三份文件最多携带紧邻的上一份，不能无限续期。大页后又读了包含原选区的更短一段时，按更短的页保留。联合选区仍受 64 行和 4,096 个渲染字节的限制。重新选行、换指令、版本无法确认或该页已离开请求就放下临时保留。存储记录和读取权限不变。

#### 只修订一份文件的选区

若当前请求仍看得见所有已选范围，`fs.read` 可用 `keep_lines` 的 `revise` 模式只改当前文件。比如原先选中了两份文件，下面的调用只改第一份，第二份保持原位置与顺序。

```json
{"path":"harbor/policy.py","start_line":3,"end_line":5,"keep_lines":["revise","this"]}
```

也可以写 `["revise","3-5"]`。每个新范围必须在自己本次读取的完整页中。批量修订时每个调用都要标明同一模式，不能重复路径。任一成员无效都保留原选择。新增文件仍用 `extend`，单个空数组清空。回执中的 `revised_files` 和 `carried_files` 区分这次修订和沿用的数量。

用 `python -B scripts/selection_outcomes.py <单轮目录>` 检查原生 `native.jsonl`。它分别统计消费回执、选区后续可见性、已可见时重读、越过选区的补读、后续两次机会和模型显式引用的选行调用。可见、引用和答对要分别判断。

#### 如何使用剩余的读取机会

`deliberate` 沿用上面的开关。模型收到的导航、评价和研究提示使用本次请求实际开放的函数名。例如在 OpenAI 兼容请求中，`fs.list` 通常显示为 `fs_list`，`fs.read` 显示为 `fs_read`。模型可以直接取用提示中的工具名和参数。Core 仍按内部工具身份、当前权限和参数逐次检查。拼错的名称不会被自动映射或执行。

在符合条件的只读调查中，`evidence_pace` 提供保留一次答复后最多还可调用工具的轮数。它也会在目录列举、搜索或子研究交接后提供一次具体选择。下面是一张可能收到的提示，示例省略说明文字。

```json
{
  "basis": "provider",
  "tool_rounds_before_reply_at_most": 1,
  "tool": "fs_read",
  "choose": [{"path":"harbor/dispatch.py"},{"path":"harbor/policy.py"}]
}
```

模型可以在同一轮发出两次独立读取，只选其中一项，或已有足够证据时直接作答。每个对象是一次调用的参数。只有完整列出用户明确点名的小目录，或当前可见的原生搜索结果与检索记录吻合时，才提供最多四个路径。搜索结果中未命中的文件、正文中提到的路径和失败调用里的路径不会被当作候选。整批请求都因工具未开放而在执行前被拒绝时，可根据仍然可见的上一次结果再次提示。分页、隐藏项、截断、审批拒绝或读失败都不会触发这种重试。

`basis=task` 表示上界来自任务决策限制，`basis=provider` 表示可信的当前累计账本给出了更紧或相同的上界。上界包含当前这一轮工具决策，不能保证输入、输出额度或后续请求一定可用。账本未确认、尚有预留或用量未决时，省略这张提示。提示作为 user 消息计入本轮预算，正文最多 768 字节，放不下可以省略。答复能否提交仍按原有证据要求检查。

#### 工具被拒绝后怎样继续

在 `deliberate` 下，第一次选错工具时，模型还有一次机会从用户点名的文件或符号直接起步。若当前指令已有完整目录或搜索结果，则优先根据实际可见的结果提供读取选项。模型仍然自行决定是否调用。输入、审批、执行身份和原始审计记录不随提示改变。

下一次发给父模型的记录会省略两类失败的调用参数。第一类是配对明确、标为 `SurfaceUnavailable`、`executed=false` 且不持久化的拒绝。第二类是带绝对路径或父目录跳转的 `fs.read`、`fs.list` 或 `search.grep`，其原生事实确认参数错误、只读、没有资源触碰且没有审批拒绝。调用名、调用 ID、结果配对、公开说明和同批其他调用都保留。该批携带的供应商续接状态也可能包含原参数，因此按既有协议回退到公开记录。这项处理不擦除本地日志，不改写用户文本，也不能替代出站内容检查。

只读调查保留一次答复后，最多还可有三轮工具决策时，`evidence_pace.whole_files_in_last_batch` 可以标出最近一批中仍完整可见的文件数。需要 2–4 个不同文件，同版、未截断且原件仍在当前请求中。遇到一批未开放工具的拒绝，可以回看紧邻的上一次读取。它只提示先检查现有原件能否支持回答。文件数量不证明任务全部要求已经满足。

如果上一次父请求实际看到了整页，这一次只剩连续选区，`evidence_pace.narrowed` 可列出至多两个文件、先前的总行数和当前可见范围。只计同一指令、同一版本、完整可见的行。缩短后的重复引用贡献零行。可见范围有断点时不拼成一段。

问题里用反引号、双引号或中文双引号标出的标识符，还可以触发 `nearby`。例如问题要求返回 `"timeout"`，可见范围为第 3–4 行，先前核验的整页在第 5 行有该词。只检查片段前后各两行，匹配结果须在同一侧连续的一两行内。重复、多义或已在片段中出现的名字不提供额外位置。这是字面匹配，注释也可能命中。

在原件版本仍可确认时，若空间足够，`untrusted_source_lines` 会附上早先已消费的同版整页中的短摘录。每行记录依次是路径、起止行和原文，单段不超过 256 字节。摘录与提示一起计入 768 字节上限，放不下时退回位置和读取参数。紧邻的普通草稿复核可以通过 `source_recheck` 再核对一次。模型自行决定是否还需要真实补读。摘录不扩展当前读取回执、授权或持久记忆，换版后不能继续据此交付。

若问题明确用双引号或中文双引号标出了多个字段，完整批读后还可能出现 `evidence_pace.quoted_names`。`seen_by_read` 按从 1 开始的本批读取顺序列出字面命中，`unmatched` 列出未命中的名称。计算结果可能没有同名变量，模型仍需核对实际推导。该提示不把字段名匹配当成任务验收。

如果整批工具名被拒后又单独调用了 `capability.manage` 的 `inspect`，缺参且未执行，或目录中查不到该名称，运行时最多越过两次这样的失败，重新检查原来的搜索结果或小目录。只有原件仍在当前请求中，且这轮确实开放了读取工具，才沿用读取选项。第三次失败后不再沿用路径。混合成功和拒绝的批次不能恢复整批选项。已经进入只读调查时，这两类明确的查询失败也不会取消最后一次已确认的答复预留。可用的依据不够时，模型应把未核实的部分说清楚。

#### 同一批读取只有一部分成功时

一次完整的原生搜索命中二至四个文件，紧接着的批次中有成功的完整读取、也有明确未执行的工具名拒绝时，`evidence_pace.unread_matches` 可以指出尚未读到的匹配项。系统只从当前仍可见的原始搜索结果取路径，按版本扣除整页读取。拒绝参数、局部读取、同批额外工作、越界或重复结果不能提供候选。只有一次答复机会时不再建议工具。模型可以跳过不相关文件，仍由 Core 审查每次实际调用。

#### 拿到原件后怎样决定是否收尾

在上面的完整批读后，模型可以按问题逐项检查，也可以只补读会改变结论的材料。若单独重读了上一轮已消费、仍可见的同版完整文件，`same_original_read_again` 可提醒模型此前已经读过它。同一份原件已经出现多次时不重复提醒。工具仍然可用。

当这轮也开放了带 `final_answer` 和 `ready_for_review` 的 `task.manage`，且没有失败调用或委派，`evidence_pace.if_supported` 可能包含以下字段。读取编号只来自当前可见的批次。

```json
{
  "tool": "task_manage",
  "base_anchor_revision": 0,
  "available_read_ids": ["read-a", "read-b"]
}
```

模型可以直接写答复，接受配置中的自主复核。也可以单独调用提示中的工具，传当前 `base_anchor_revision`、`final_answer` 和 `execution_disposition`。后者包含 `kind=ready_for_review`、理由和实际支持结论的 `evidence_call_ids`。这里的编号仅作示例。运行时照常检查任务、指令、来源版本、未决义务及提交资格。上述两种答复都不能代替操作者关闭任务。

#### 如何更新或放下旧导航

通用发现仍要求多个关键词重合。在没有通用匹配时，用户明确用反引号标出一个代码符号，也可发现一份唯一、带相同符号的已发布导航。符号严格区分大小写，长度为 4–48 个 ASCII 字符，以字母开头，其余字符可为字母、数字或下划线。只在用户指令上尝试该入口。普通笔记、同名歧义、工具返回的文字和旧版本记录不能单凭这个条件获得推荐。推荐只给出查询入口，后续仍要核对发布状态和原件。

如果开场已经收到一份唯一导航，首次按用户点名的符号做完整字面搜索却匹配到五个或更多文件，`guide_choice` 可以再次给出查询入口。此时要求导航涉及的文件都出现在命中行中，版本与检索记录相符，且答复前至少还有两轮工具机会。若第一批列出本任务笔记且列表为空，也可能看到 `basis=empty_task_list`，提醒模型另查项目共享记录。这个提示不代表项目记录当前可用，仍需显式查询。两类提示都尊重暂缓和停用选择。

首次搜索同一符号时，同批查询工具目录或收到未执行的项目列表参数拒绝，也能保留这次选择。若工具目录本身查空，单独查询或与被拒的本地笔记列表同批时，可以收到 `basis=empty_tool_catalog`。模型可使用 `lookup_tool` 和 `lookup` 另查仍在发布的项目记录。工具目录、任务笔记和项目记忆各有独立的查询范围。

明确查询项目记忆后，只有完整结果唯一命中一份来源换版、文件仍存在的公开导航，才可能出现 `guide_maintenance`。它列出变化的文件和整组重读选项。用户问题需要有明确的代码符号。模型可以只查这次回答需要的原件，也可以在这次查询后完整重读该组文件，检查 `lesson_candidate.source=renewed_guide` 标出的新位置。建议来自新版文件中的符号附近，可能落在导入或注释上，仍需看实际调用关系。

首次检索可以指定返回上限，但结果必须完整。只写普通标识符而省略 `literal` 时也可匹配。显式正则模式或路径过滤不会触发这条推荐。检索记录中的版本与发布依据不一致时，若仍有时间查询、重读和选存，`guide_refresh` 只给出差异数量和查询入口。首次范围错误或本地列表不接受 `limit` 时，`guide_choice.basis=rejected_lookup` 可提示改用开场已经提供过的项目查询。它不声称目录为空。

重读时可给所有完整原件标记 `keep_lines`，分批时使用追加。运行时会检查每个区间的实际可见性。若旧页已被压缩，须先确认完整原件被消费，本轮也要看到对应摘录。没有标记时，候选会尽量把新版文件里相邻的导入和使用点放在八行以内。可用 `lesson_candidate.retain_tool` 和 `retain` 中的参数在当前任务保存，也可改选或跳过。另一个任务只能通过单独批准的项目发布发现它。

模型可以跳过，或用当前候选和新的本地笔记 ID 单独调用 `task.notes` 的 `retain`。如果定位到了导入行、遗漏实际分支，可在同一次调用中附上修订后的 `plan`，无需再切换原件视图。以下是参数形状，实际调用要使用刚收到的候选编号。

```json
{
  "op": "retain",
  "id": "fee-ranges",
  "candidate": "0123456789abcdef0123456789abcdef",
  "plan": {
    "kind": "guide",
    "ranges": [
      {"path":"fees/base.py","start_line":2,"end_line":5},
      {"path":"fees/dispatch.py","start_line":7,"end_line":11}
    ]
  }
}
```

`renewed_guide` 可以这样改选行段，文件名、数量和顺序必须与候选一致。每段在当前完整原件内，长度不超过八行。若候选明确允许扩大范围，`observed_extension` 和 `adjacent_guides` 也能附带 `plan`，但须保留候选中的全部行，不能剪掉任一来源的贡献。保存时重新核对原发布和文件。再次换版、撤回或使用旧候选都会阻止这次保存。保留的笔记仅属于当前任务，发布到项目仍需另行审批。[端到端验证](reviews/guide-stewardship-20261228/REPORT.md)

同一次调查里，两份已查阅的导航可能指向同版文件的不同行段。遇到 `different_locations` 可以比较原文。位置不同本身无法判定结论是否冲突。模型选出的行段同时覆盖两份来源时，可提出 `overlapping_guides` 本地候选，保留时两份发布都须通过检查。同一任务已明确放下同一版本至少两次、近期没有补齐过全部缺行且尚未设定偏好时，`assessment.review_reason` 可以显示 `repeated_dismissal`。模型仍可忽略、暂缓或在本任务停用，其他任务的偏好独立。

#### 导航怎样根据实际使用调整

模型实际收到扩读建议后，如果紧接着同批核对了所有完整原件，可能得到 `lesson_candidate.source=observed_extension`。它只提议将已有导航的一处相邻位置扩入范围。模型可以跳过、按原建议保存或在原件内扩大范围。部分页、其他版本或被放下的导航都不能产生这份候选。

若本任务对两个不同问题连续照用原范围，下一次看到同一建议时会优先提醒使用原范围，`recent_original_choices=2`。这时仍可选较宽范围，暂不主动推送保存该扩读方案的候选。之后实际采用其他范围并提交答复，会重新评估。整页读取、一次选择或重复同一问题都不会单独触发降权。

同一命名会话中，查到相同发布身份、相同修订和相同来源绑定的导航时，可能收到 `guide_alternative`。它只提供一个可以替换同路径读取的 `read` 选项，原有 `source_guide.not_in_request` 仍可照常使用。模型可以不选、采用或自己决定范围。文件换版、发布失效或明确暂缓、停用时不沿用这份推荐。

学习来自最多 32 个其他保留任务的已交付记录。每个任务的路径选择记录使用八个活跃位置和最多两个方法保留位置。只有每份导航对应的短页均已核实，且仅在一处多读相邻 1–2 行时，才记录目标序号和相对扩展量。可以首次就读宽一点，也可以读齐原范围并确认消费后，紧接着单独补读一处。额外的整页、隔行、重复或同一批次读入的分段不能算作事后补读。两个不同任务、不同问题的最终读取集合必须一致，并占可比较样本的严格多数。跟随提示的扩读不累计支持。后续改用原范围可以使推荐停止。没有保存问题正文、文件原文或绝对行号到这项统计中。推荐不能替代新任务的实际读取。

当相同建议以前已送达，`guide_alternative.previous_choices` 可以显示其他任务实际采用建议范围（`suggested`）、照用原范围（`original`）或另选范围（`other`）的次数。每个任务只看最近一条同版导航的已提交使用记录。只有建议装入请求、父方确认消费、原件经核对且非空答复提交后才记选择。照用建议不会增加其独立支持。改选可以降低原建议的支持比例，也不会给另一条扩读方案自动投票。这些次数反映行为，无法证明哪种选择答得更好。共享导航仍按原审批流程更新。

查询已换版导航时，可以同批读取全部同版新原件，也可以同时做一次完整的代码搜索。若收到 `guide_maintenance.current_files_visible`，说明本次输入已经包含这些完整原件。检查新位置后可选择保留，或直接答复。

若先后明确查阅两份记录，再一次完整读齐相同来源，可能收到 `adjacent_guides`。只有两份记录各有新增位置、各个文件的范围相邻或相交且合并后每段不超过八行时才提出合并。模型的显式选行优先。保存时仍需重新核对两份发布和所有原件，旧发布不会自动覆盖或删除。

#### 保存导航时一并提交普通答复

在有检查点的普通自主检查任务中，若本次工具表提供 `reply`，模型可以跳过候选直接回答，也可以单独调用一次 `task.notes`。从刚收到的 `lesson_candidate.retain` 复制完整参数，按需加入 `reply`。不要把预览作为参数，也不要附上 `evidence_paths`。下面的编号须替换为当次提供的值。

```json
{
  "op": "retain",
  "id": "route-guide",
  "candidate": "<当次候选编号>",
  "reply": "普通通道为 quartz，告警通道为 cobalt，超时为 47 秒。"
}
```

同一个带反引号的符号经完整原生搜索后，首次批读就拿齐两到四份同版完整原件时，也可能出现本地位置建议。查询失效导航时，允许同批包含一次可核对的完整代码搜索，仍须唯一命中并核对发布记录与当前文件。搜索结果不替代原件。

`assess_guide` 用于评价已发布的导航。若误把刚收到的 `renewed_guide` 编号用于单独的 `useful` 评价，或对该候选单独调用 `retain` 却漏了 `id`，调用会被拒绝。漏填编号时还须有原生事实确认请求无副作用。误带 `kind="finding"` 的同类请求也能得到一次纠正，传回的模板只保留正确参数。原件、共享版本和当前输入仍能复验时，模型最多再收到一次带新编号的保存选项。旧编号失效。暂缓、停用、重置、跳过或重复误用都不会引起连续提示。确认 `retain_complete=true` 后，当前任务已保存该记录。若尚未提交答复，可以直接作答。这个回执不代表已经发布、交付或完成任务。

在已有只读调查的情况下，最后一次已结算请求也可用于两类普通文字答复。一类是工具目录检查失误与真实文件读取同批，其他读取均完整或已确认找不到对应路径。另一类是刚在本任务新建来源导航或来源发现，检查点已落盘、当前任务与恢复记录一致，每份引用都来自本轮实际收到的同版整页。修改既有笔记、保存到任务范围、仅有被拒请求、审批拒绝和未结算用量都不能据此获得这项预留。保存普通发现不会生成导航。

这里的 `reply` 用于导航保留，限非空且不超过 16,000 个字符。另行启用[读取试验复盘](#判断读取试验有没有省下决策)后，指定的 `manage_learning` 操作也能携带普通答复。确认本地笔记已写入检查点后，草稿才进入原有的答复流程。它不写入导航正文，不自动发布、提交验收报告或关闭任务。交付前版本变化仍需重新核对。保存成功后交付失败，保存的任务记录仍可存在。需要项目共享时另行申请发布审批。

#### 只委派实际缺失的目标

有空间时，`research_scope.reserved_parent_decisions` 显示为父方答复和可能的复核留出的决策数。一次收集可以只花一个子请求。独立挑战至少需要两个子决策名额。账本有未决用量或预留时，不按剩余次数承诺可以委派。

同时使用 `collect` 和 `gaps_only=true` 时，完整覆盖目标行的多份直接读取也能避免重复委派。例如父方分别读取了同一文件的第 4 行和第 5 行，且本轮要查的正是第 4–5 行。只有父请求实际消费、当前预览仍有相同原文、重新核对版本通过，才跳过该文件。单行空洞、来源不明和超出文件末尾的目标都保留。普通研究仍按整页判断，独立挑战保留所选文件的完整范围。

仅剩一次子请求且之前没有读取失败时，`research_goal.batch_arguments` 给出 `path`、`start_line` 和 `line_count`。已读的边缘行可以跳过。中间一行已读时，若分成两次调用会使整批超过四次，则保留一个包括中间行的区间。子方仍要自己调用 `read_tool`。

父方收到 `research_check` 后，`evidence_pace.uncovered_targets` 按实际可见内容计算，以 `start_line` 和 `end_line` 标出建议补读的范围。子方读过但没有传回完整摘录，父方也没有对应原文的行，仍然算缺口。摘录太长时优先保留能完整展示的其他目标。交接读取失败或换版时不生成这组补读参数。意见、引用和父方直接读取的证明仍分别处理。

在 `deliberate` 中，父模型可从 `research_effort.child_tokens` 看到本回合已结算子请求的请求次数、输入、输出和缓存输入。每个子决策都要有同一操作对应的完整用量记录，缺少任何一轮则整个小计为 `null`。部分缓存未报、计数冲突或多次尝试无法拆分时，只有 `cached_input` 为 `null`。重启后沿用交接会标出 `restored_handoff=true`，不会把先前用量重记为本轮开销。核算整个任务还须加入所有父请求。

若定向收集的每个目标都恰好对应一个已复核且实际装入本次父请求的摘录，就省去重复的整文件覆盖提醒。仍保留交接、逐项检查和成本信息。部分交接、额外范围和独立挑战继续分别提示覆盖和缺口。[完整对照](reviews/judgment-20261225/REPORT.md)

子方自主选行的引用不完整时，若父方请求已装入核对结果且有工具机会，`evidence_pace.choose` 可以列出仍缺原件的授权路径。已核对的子方摘录、父方当前可见的同版整页会从补查列表剔除。父方应独立判断这些内容是否足够。交接不完整时不能据此宣称已获得独立结论。

父方确认收到交接后，符合条件的普通只读调查在预算已结算且确实只剩一次请求时，会把它留给文字答复。部分交接也可以据实报告缺口。未结算用量、恢复中的任务或尚待履行的验收义务都不能靠这条规则跳过。普通答复仍按 `OperatorClosureOnly` 保持持久任务开放。

#### 评价之后怎样比较实际工作量

唯一匹配的已发布导航在本次指令开场实际展示后，系统可以记录本回合如何取得原文。记录只在非空答复提交后产生。单纯看到提示、提前换指令、取消、失败、仅查到导航、放下导航、补读不齐、评价或写笔记、委派都不能充当成功样本。计入查导航这一路径还要求仅查一次，且之后确实补齐先前缺失的范围。

下次遇到相同问题和同一公开版本时，`project_memory_lead.route_history` 可以给出对照。两边最后一次父请求中可见的直接读取文件、版本、范围和整页标记必须相同。至少各有两条已提交答复，只能有一组符合条件的原文组合。每行按 `columns` 依次列出答复数、已消费父决策、工具调用、列目录或源码搜索，以及本任务做过明确评价之后的答复数。只有一边每次的父决策和工具批次都更少、调用数也不更多，才显示 `lower_work=direct` 或 `guide`。其余显示 `mixed`。单独少一次答复复核没有优势。历史工作量无法证明答案正确、当前源码新鲜或费用更低。模型仍可另选，`defer` 和 `retire` 继续生效。

检查点中的 `guide_outcomes` 包含八个活跃位置和最多两个方法保留位置。路径样本记录身份、摘要、计数和当时是否已有评价。显式保存的私有方法可含模型写出的原则和反例，跨任务统计不转发这些原文。比较时还可取同一命名会话最多 32 个其他保留任务的记录，不向当前任务转移其评价。清除偏好、淘汰滚动记录和删除历史检查点的语义各自独立。旧检查点缺少本字段时视为空。严格的旧读取器可能拒绝含新字段的检查点，降级前应保留原始会话副本。[验证结果与限制](reviews/evidence-pace-20261224/REPORT.md)

有实际草稿复核或带引用的显式提交时，`route_history.closing` 可显示 `reviews` 和 `submitted` 两组计数。每组前一个数是直接取证，后一个数是查导航。总决策包含复核和最终答复，取证工具数和批次数不计单独提交答案的调用。显式提交必须已接受、仅提交答复且引用有效的本次可见读取，才能计入对照。没有附引用的提交即使成功交付，也不据此评价导航。旧检查点可以没有 `closing`。

#### 不同任务怎样借用调查经验

相同问题优先使用上面的 `route_history`。第一次遇到新问题，如果当前任务还没有明确偏好，`project_memory_lead.other_questions` 可以显示同一命名会话里其他任务的汇总。必须有唯一匹配的同一版已发布导航、相同的最终原文窗口，且至少两个其他任务在至少两个不同问题中实际检索过导航并补齐缺行。例如只观察到两次使用，模型可以看到下面的历史信息。

```json
{
  "other_questions": {
    "adopting_tasks": 2,
    "distinct_questions": 2,
    "paired_questions": 0,
    "lower_work": null
  },
  "sources_checked_now": false
}
```

每个任务内的每个问题分别对照。只要有一组不足两次直接读取或两次检索后交付，`lower_work` 就留空。所有组都充分且方向一致时才显示 `direct` 或 `guide`。相反结果或没有稳定优势时显示 `mixed`。历史中出现多个原文集合就省略迁移提示。新问题已有自己的结果时不再借用其他问题的倾向。

这个汇总按需计算，不另存题目、文件名、旧答案或他人的评价。它不能确认当前版本仍适用。下一步可以查导航，也可以直接读原件。查到换版时仍需按现有证据要求重新确认。[跨任务对照和实模限制](reviews/autonomy-transfer-20261225/REPORT.md)

### 从核算中选择一条候选判断

配合 `FOCUS_AGENT_ANSWER_REVIEW=derive` 和 `FOCUS_AGENT_MEMORY_AUTONOMY=1`，可把 `FOCUS_AGENT_DECISION_NOTES` 设为 `candidate`。独立核验模型可以提出一条经验，明确适用条件、排除的方案和引用的核验项。只有这些项通过算术检查且所引用的文件全部是本回合完整读过的原件，父模型才有机会看到 `decision_candidate`。它是未经证实的建议。

父模型可以忽略建议，或用 `decision` 自己编写、选择依据。若确认原提案值得保留，可在收到它的当次决策中单独调用 `task.notes`，设置 `op=retain`、新的 `id`，并将 `unverified_candidate` 原样复制到 `candidate`。可以用 `attention=watch` 关注换版，或 `attention=background` 暂时降低展示优先级。已用 ID、过期编号、换版或缺少完整来源均不允许借此覆盖既有记录。记录仅保存在当前任务中，重新启动后可用 ID 查询，后续按已有修订流程修改。未接受的提案不会作为笔记或项目知识自动保存。

### 在验证后保留检查记录

开启 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_VERIFICATION_NOTES=1` 后，现有的验证后记忆提示可以改为一条可选的 `verification_candidate`。它使用当前成功回执和本回合的文件观察，优先保留同一配方先失败再成功的历史，也可在重复验证或同时观察多个文件时出现。没有项目共享权限时仍可保存到当前任务。

父模型可跳过，或在收到候选的这一次决策中单独调用 `task.notes`，传入 `op=retain`、新的 `id` 以及候选里的 `candidate`，可另选 `attention=watch`。保存前重查文件版本并核验制品。记录类型是 `work`，只说明过去的检查结果。重复看到相同配方和相同文件版本时可以不再提示，实际验证照常进行。后续查询当前状态仍需检查来源。新选项不自动保存、发布、重跑检查或关闭任务。

### 等到另一个任务需要时再提炼

同时设置 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_VERIFICATION_NOTES=reuse`。首次检查和同一任务内单纯重启不会单独触发保存提示。另一个任务实际完成匹配的检查后，可收到 `reuse_signal.reason=repeated_across_tasks`。匹配限于该会话任务目录中保留的其他任务，按目录逆序最多查看 32 个。必须有同一验证身份、来源范围、摘要以及关联文件的同版观察。换版后不匹配，记录被淘汰也不会恢复旧任务。

当前模型可以提炼自己的经验，使用 `task.notes put` 引用候选中的本轮调用 ID，也可以通过 `retain` 只保留检查记录，或直接结束。旧任务的正文、笔记和调用 ID 不会通过这条提示转交，新笔记归当前任务所有。跨任务共享笔记仍然需要独立的项目发布授权。

### 来源换版后复核已有笔记

`reuse` 与 `adapt` 都要求当前任务实际执行验证。有些原生配方不具备精确复用标识，但带有可归属的成功进程回执。满足原有检查身份、范围、摘要和文件观察匹配约束时，旧回执也可提示“过去做过相同检查”。该提示不会代替验证。

同时启用 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_VERIFICATION_NOTES=adapt` 后，当前任务在新版本上通过同一只读检查时，可收到 `verification_review`。适用于唯一匹配的本任务 `work` 笔记，需以同配方的成功验证作为首条依据，并覆盖相同的一组文件。至少一个文件版本须有变化。背景笔记、不明确的匹配和无变化的记录均保持原状。

消息仅列出笔记 ID、预期修订号、变化路径、配方和当前证据调用 ID。模型可通过 `task.notes list` 查看，使用 `put` 和对应的 `expected_revision` 重新记录判断，也可用 `op=attention`、`attention=background` 暂时移出常规上下文，或跳过。复核提示没有 `retain` 令牌，不能自动覆盖笔记、删除历史或发布项目记忆。

### 任务笔记的恢复优先级

开启 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 后，模型在 `task.notes` 的 `put` 中可以附带 `attention`。例如，已经完整读过 `rules.md` 的模型可以一次保存判断和恢复偏好。

```json
{"op":"put","id":"routing-rule","expected_revision":0,"kind":"finding","scope":"sources","text":"分区条件取决于租户和站点。","evidence_paths":["rules.md"],"attention":"focus"}
```

同一任务只保留一个 `focus`。模型可用 `{"op":"attention","id":"routing-rule","expected_revision":1,"attention":"background"}` 暂时移出常规摘要，再用 `auto` 清除偏好。调整时必须给出实际版本，版本冲突可用 `list` 核对。单独调整不改正文和版本，也不撤回项目发布。调整回执中 `attention_changed` 说明本次偏好是否改变，`changed` 单独表示笔记本身是否发生修订。只有实际持久化后才有新的 `checkpoint_sequence`。

偏好影响可选笔记的展示和来源补查顺序。用户点名、相关反例和来源检查仍有效。更换笔记版本会解除旧偏好，来源失效时常规优先摘要显示状态和定位信息。原始记录和本轮已有的工具消息不会被删除。关闭开关后暂停应用偏好。对旧版本程序的兼容限制见[配置说明](CONFIGURATION.md#task-note-attention)。

### 只在记忆依据变化时提醒

如果模型希望平时不重复携带这条判断，可以在保存时指定 `"attention":"watch"`，也可以给已保存的第 1 版设置提醒。

```json
{"op":"attention","id":"routing-rule","expected_revision":1,"attention":"watch"}
```

笔记须绑定带版本的文件或已确认缺失的路径。Runtime 在原有决策前复核中发现文件变化、消失，或先前缺失的文件出现时，可发送一条 `memory_watch`。没有确认版本时仍待复核。关闭会话后不会持续扫描文件。

- `inspect_sources` 标出变化和缺失的路径，模型可继续检查、暂缓或用 `auto` 解除提醒。用户点名仍可取回原始判断。
- `review_revision` 表示本轮已经完整读过全部绑定路径，而且与当前版本一致的正文仍在请求中。模型可以保留原判断，也可以用 `task.notes put` 写下自己的新判断。继续关注新版需要再次指定 `watch`。读取文件不会自动证明测试通过。
- 如果当前会话、任务及对应修订有匹配的在线发布，提醒可带 `project_lookup`。这是供 `project.memory` 使用的查询参数。未显示入口时，不可据此断定没有发布记录。项目修订、发布和撤回仍分别需要 Core 授权与实际回执。

提醒最多 1,024 个 UTF-8 字节，每个父请求最多一条，同一回合内每条指令最多四条。空间不足可以省略。完整来源列表放不下时可通过 `inspect_note` 查询对应版本。详情见[本地复现与验证](reviews/memory-watch-20261222/REPORT.md)。

## 项目级记忆

使用共享工作区、同一规范项目路径和同一会话状态根的命名会话可以读取已发布的任务笔记。通过 `capability.manage` 搜索并加载 `project.memory`。在 `agent-session` 的操作者配置中设置 `"project_memory_write": true` 可以给当前命名共享项目授予发布和撤回权限。交互审批也可针对一次调用授权，项目身份由宿主绑定。

`capability.manage` 支持一次查找并加载。可以调用 `{"op":"find_load","query":"project memory"}`，在下一次模型决策看到工具的可用状态。精确名字、唯一的大小写或分隔符变体，以及唯一搜索结果都可使用这一操作。未匹配或存在歧义时返回目录结果，不加载工具。普通 `search` 继续只查询目录，工具执行仍走原审批。

当前用户消息提到项目记忆时，启用了该能力的命名共享会话可以在首个模型请求收到一条按需查找提示。提示使用剩余输入预算。实际加载由模型发起，随后按项目作用域检索。

```json
{"op":"publish","id":"parser-failure","expected_revision":1}
```

原发布任务可用 `{"op":"withdraw","id":"parser-failure","expected_revision":1}` 撤回已发布修订。撤回后同一修订不能重新发布。共享目录按项目、发布会话、任务和笔记 ID 保留稳定身份与最高修订。当前格式最多保留 8,192 个修订身份，目录序列化后不得超过 4 MiB。128 条是旧格式的限制。写入通过 Core 准入、暂存、提交和带效果身份的恢复。现有目录在首次写入时验证旧摘要并原子升级。

### 比较引用同一组文件的发布

沿用[读取试验的复盘配置](#判断读取试验有没有省下决策)。这项功能比较当前发布，不要求开启旧版归档。模型可以用 `project.memory` 的普通或摘要搜索查看相关记录。结果必须是完整的一页，且能找到一对引用相同整组文件的普通发现。若记录含有隐藏的导航计划、范围不清楚、另有竞争配对或两边依据都已过期，不生成保存候选。

1. `publication_review` 的 `rows_from_one` 从 1 开始标识两项。`same_wording` 比较文本，`same_cited_files` 比较路径与版本。相同说法不增加独立支持票。不同说法可能适用于不同条件。
2. 决定采纳前，按 `paths` 回读全部原件。只有当前请求确实看到完整原件、文件版本匹配且有余量时，才可能出现 `decision`。如果两条记录文字和引用版本都相同，不另邀保存一份。已有同组同版本的关注笔记时优先提供查看入口。16 个位置全满时也不会再提议新建。
3. 若有必要，复制刚收到的 `decision`，加上新笔记的 ID、自己的结论、适用条件和排除的替代解释，单独调用显示的笔记工具。要在原件变化时重新考虑，可加 `attention=watch`。示例参数中的候选和路径需要替换。

```json
{
  "op": "decision",
  "candidate": "0123456789abcdef0123456789abcdef",
  "id": "dispatch-check",
  "expected_revision": 0,
  "scope": "sources",
  "text": "告警事件由分派器选择专用通道。",
  "applies_when": "调用者传入告警标记",
  "rejected": "所有事件都使用默认通道",
  "evidence_paths": ["harbor/dispatch.py", "harbor/policy.py"],
  "attention": "watch"
}
```

保存前重新核对两条发布及原件，私有笔记只绑定当前直接读取的证据。不会自动合并、删除或改写任何共享发布。公开修订和撤回仍走原有授权流程。

重开任务后如关注笔记的文件发生变化，`memory_watch.changed` 给出变化的子集，`original_files` 可提供完整复核范围。文件名只能帮助定位。重新读齐并且当前工具和预算允许时，`review_revision` 可给出沿用笔记 ID、预期版本和关注状态的 `decision` 参数。可以保留原判断、改写或清除关注。在预算或显示空间不足时，仍可按实际工具表逐项检查。

[查看跨会话反例和重开对照](reviews/learning-stewardship-20270102/REPORT.md)

### 跨会话追溯已发布的旧版本

在命名共享项目的会话配置里设置 `FOCUS_AGENT_PROJECT_EVOLUTION=1` 和 `FOCUS_AGENT_PROJECT_ARCHIVE=1`。两者都默认关闭。发布方需要在换版前启用归档，读取较早版本的会话也需启用。旧数据不会凭空补齐。只读检索不需要开启写权限。

先用 `project.memory` 搜索当前记录。返回的 `history_indexed` 是目录中的旧版引用数。把查询换成实际返回的 64 位 `memory_id`，一次读取一个历史版本。下面的 ID 是占位示例。

```json
{"op":"search","view":"history","query":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","limit":1}
```

- 按新到旧查看，下一页使用 `suggested_next_call.arguments` 原样给出的参数。同一记录换版或撤回后，旧游标不能继续使用。普通检索和自动提示只考虑当前发布，原有 `previous` 仍只读一个前版。
- `superseded_by_revision` 指明实际替换该条记录的修订。直接后继仍在保留范围内时，`change_to_successor` 比较说法、笔记类型和所引文件版本。只有两边都有可核对的完整文件依据时，`cited_files` 才显示 `same` 或 `changed`，其余显示 `unknown`。后继缺失时省略比较。两个旧版可能引用同一文件版本，但这个版本今天已经失效。
- 每条旧版都是 `historical`，不能增加当前可用命中数或代替本回合观察到的发布头。需要整理经验时，先核对当前文件，再决定是否写一条本任务的私有笔记。若原发布者还启用了 `FOCUS_AGENT_PROJECT_REVISION=1`，可走原有 `revise` 流程。每次写入仍须经过 Core 授权与提交。
- 目录内保留一个直接前版。每个发布身份可另行保留最多四个较早版本。归档使用两个交替写入的文件，仅目录指向的一份可查。保留窗口可能有缺口。内容丢失、校验失败、旧游标和历史不可用都会返回失败，不会把未检查的历史当作空集。
- 撤回会停止历史检索，重新发布更高修订也不会接回已撤回的版本。撤回不负责物理擦除归档文件。已保存归档引用的目录使用第六版格式，降级前请保留完整的会话状态目录。

[查看跨会话测试](reviews/project-continuity-20270101/REPORT.md)

### 检索当前项目记忆

另一个会话可以按词、源码路径或返回的 `memory_id` 检索。

完整的 64 位十六进制记忆 ID 按记录精确查找。词语、路径、符号、配方和中文问题通过词项索引排序，索引按目录字节摘要复用。实际来源状态仍按查询时的观测复核。

```json
{"op":"search","query":"parser-failure","limit":3}
```

检索每页最多返回四条，`matching` 是文字匹配总数。结果开头的 `page` 报告当前页的覆盖。整页已失效且仍有候选时，`suggested_next_call` 提供原查询和服务端生成的下一页游标。若响应包含 `next_cursor`，可用原查询和该游标继续，位置按上一页实际显示的行数推进。目录候选或查询变化时，省略过期游标重新查询。

默认检索返回完整证据。可用 `"view":"summary"` 先取带证据数、适用性和修订的摘要。需要详情时，用完整 `memory_id` 查询并核对返回的 `note_revision`。源文件的变化和缺失返回对应路径，封存制品单独报告完整性。`applicability` 同时保留按原任务适用、来源绑定、指令已变或历史依据未知等状态。当前任务的验证和验收仍走原接口。

未命名运行和 `--isolated` 独立工作区继续使用各自的任务笔记。项目记忆保存在会话状态根的项目分区中，位于项目源码目录之外。检索只按宿主已经绑定的项目作用域访问。

## 供应商缓存和维护边界

支持标准 Responses 路由键的端点可以用 `OPENAI_API_PROTOCOL=responses` 和 `OPENAI_PROMPT_CACHE_MODE=responses_keyed`。它给自动前缀缓存提供稳定的短键，保持请求原有的消息、工具和顺序，不发送显式断点。Responses 现在是默认协议，`auto` 需要显式选择。原有 `chat_keyed` 和 `responses_explicit` 仍是独立能力选项。

默认提示词布局 `protocol_before_context` 下，单独启用 `responses_explicit` 会发送显式模式和零断点。需要滚动写入前缀时，还要配置 `OPENAI_ADAPTIVE_CACHE_CONFIG`，并确认所选端点支持断点、有效期和用量报告。

同一命名会话使用同一个工作区、状态目录、任务和供应商配置时，在两条原生入口间切换保持路由键。主模型与维护调用的键分开。共享端点的不同部署可以用非密钥 `AGENT_CACHE_NAMESPACE` 隔离，不将密钥、路径或任务正文放进线上键。未命名入口未配置新命名空间时沿用原路由键。实际缓存读写仍看供应商用量和请求观察；本机前缀重复不能换算成真实命中率或费用。

最终请求诊断以 `routing_changed` 报告实际发送的 Magpie/OpenCode 会话头发生变化，
也适用于请求体字节相同的两次调用。诊断回执只给出变化类别，供应商用量另外报告。

### 逐次模型请求对账

原生 Runtime 的 OpenAI 兼容主模型在每次 HTTP 发送前通过 Core 持久写入 `model_attempt` 的 `admitted` 事件。该事件表示请求已获准进入网络边界，宿主中断时用量仍待确认。尝试退出时写入 `settled`，并保留端点实际报告的用量。重试和自动协议回退各有自己的尝试序号，同一个逻辑决策只汇总一次输入、输出和已报告的缓存 token。

有任一尝试缺少完整输入和输出回执时，`model_used` 的已知数字是下界。`/status` 显示获准尝试数、完整回执数、已退出但用量未知的尝试数，以及尚无退出回执的尝试数。可在原 run 的事件日志逐条核对用量。命名会话的持久自主预算要求事件日志。只有能确认原检查点及同一派发的终局对账记录时，才会在重启时补写该次预算回执。`usage_pending` 和 `earlier_usage_unknown` 阻止用原预算冷续跑。

RuntimeActor 编排回合，Core 持有权限和恢复权威，Workspace 管理封存字节。模型工具的参数及副作用边界位于 `tool-runtime/src/native_tools.rs`。HTTP 请求和响应解析位于 `agent-compose/src/native_services/`。更换搜索或图像供应商可在平台层增加适配。`image.status` 只接受本会话可访问的 `image.start` 封存回执，并检查服务端点、模型及返回的作业身份。每次查询按原权限入口审批，作业状态查询和后续交付使用同一回执。

## 本地回归

```text
cargo test --locked --offline -p agent-tui --test named_sessions
cargo test --locked --offline -p agent-compose --lib native_services
cargo test --locked --offline -p provider-openai --lib responses_keyed
cargo test --locked --offline -p tool-runtime --lib tools::search::tests
```

会话回归使用本机 HTTP 模型和图像服务：等待外部调用批准，读取 PNG，重启后对照任务 ID、原预算和制品字节，并检查损坏检查点的搜索覆盖。供应商适配回归使用本地 HTTP 响应验证请求格式和解析；请求发送后取消的测试要求在重启时仍保留未确认状态。两组都不需要真实供应商密钥，也不验证实际模型质量、平台计费或供应商缓存命中率。
