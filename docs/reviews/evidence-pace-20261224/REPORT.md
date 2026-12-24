# 可直接调用的工具、导航的后续效果与答复前取证

**保留实验开关。** 这轮最值得保留的变化是让模型在看到证据的同一轮就能选择下一步。在一个新的目录题里，模型自行列目录、同轮读取三份文件，首次答复和最终交付均为 4/4。旧版也答对 4 项，多用了一次请求。另一个问题暴露了搜索后误用工具名的缺口，第三组未交付。搜索后的改进通过了本地对照，尚未取得修复后的实模结果。

[配置和示例](../../AGENT_RUNTIME_SESSION.md#如何使用剩余的读取机会) · [本地对照数据](CONTROL.json) · [实模逐次核对](LIVE.json)

## 复查时先区分三个版本

| 版本 | 用途 | 证据边界 |
| --- | --- | --- |
| `baa18565` | 本次开发前的主线 | 已有评价、定向子研究和部分只读末轮答复保护。用相同设置跑旧版目录对照。 |
| `e19eeb43` | 本轮实模使用的第一版 | 工具名、目录批读、调查节奏、子方批取、父方补行、提交后的导航对照。下文的实模结论截至这一版。 |
| 含本报告的主线提交 | 增加搜索命中后的直接读取、整批工具未开放后的单次恢复 | 只有离线回归和本地模型协议对照。没有复用实模答案，也没有重放受阻请求。 |

两次提交都在本地 `main` 开发。构建和测试使用同一基线导出的隔离源树，加上表中相应改动。原工作树还有其他未提交内容。共享的 `actor/turn.rs` 只纳入 `TurnState::Committed` 后的一行，保留原工作树另一个位置的修改。构建清单按内容逐项与提交核对。

## 为什么这样设计

当工具已经开放时，模型最需要的是可直接使用的名字和参数。一个提示写 `fs.list`、同一请求的工具定义却是 `fs_list`，会让模型额外猜测映射。原先的本地应答器会自己替换标点，掩盖了这个问题。本次移除应答器的转换，把名称呈现交给负责发送请求的传输实现，并要求测试在实际的函数列表里逐个找到被推荐的名字。

长期记忆里要分开看三件事。模型认为导航有用，模型后来真的检索并读完了缺口，以及拿到相同原文后需要多少工作。这三件事可以同时成立，且直接批读仍然更便宜。让模型看到偏好与反例，实际选择留在当轮。没有额外的评分模型、后台摘要或自动发布。

子研究也有启动和交付成本。在可直接查到两份短文件时，父方一次批读通常足够。委派更适合明确的独立问题或具体缺口。只要原文就允许子方收集完停止。需要判断时仍保留独立挑战和引用核验。模型有机会说明哪些结论无法确认，普通答复不会关闭仍由操作员管理的持久任务。

## 实模观察

使用新建的三个合成 Python 文件，分别定义当前默认值、紧急分支和已停用实现。实模只收到题目和原生运行时提供的工作区信息。题目没有指定工具或示范动作。目录组显式给出 `lantern/`，符号组显式给出 `LanternSignal`。判断要求严格 JSON、无重名字段、键集合完全一致，逐字段检查类型和值。正常颜色为 copper、等待 38 秒，紧急颜色为 indigo、等待 19 秒。没有交付计零分。正确的首稿单列，不代替交付。

预先固定顺序、二进制、源码、合成文件、题目、设置、裁判和停止条件。预演使用本地应答器和独立目录。每个实模组使用新工作区和命名会话，各有 6 次物理请求上限，五组总上限 30。每个请求最多输出 3,072 个 token，上下文窗口 10,240，普通最终复核一次，传输恢复为零。文件写入、编辑和进程工具禁用。仅允许本机网关指定的 `opencode-zen-free/deepseek-v4.1-flash-free`。只有预先布置的导航组在收件任务前用本地固定流程制作并批准发布过导航，收件模型没有启动。

| 顺序与任务 | 实际转发 | 父方发送记录 / 消费回执 | 关键原文首次齐全 | 首稿 / 实际交付 | 输入 / 缓存读取 / 输出 token | 请求字节 |
| --- | ---: | ---: | ---: | --- | ---: | ---: |
| 1 新版目录 | 4 | 4 / 4 | 第 3 次 | 4/4 · 4/4 | 22,998 / 11,776 / 225 | 73,383 |
| 2 旧版目录 | 5 | 5 / 5 | 第 4 次 | 4/4 · 4/4 | 28,716 / 22,528 / 251 | 91,291 |
| 3 符号调查，未发布 | 3 | 4 / 3 | 未齐 | 无 · 0/4 | 16,205 / 11,264 / 212 | 52,441 |
| 4 已有发布 | 0 | 未启动 | — | — | — | — |
| 5 可选子研究 | 0 | 未启动 | — | — | — | — |

两组目录题都先列目录，最终都读了两份现行文件和一份旧文件。新版将三次读取放在同一批。旧版先读显示逻辑，再同批读取配置和旧文件。关键原文计数同时要求消息里的带行号正文、同版完整文件窗口和对应消费回执。两组都实际使用了一次自主复核，均未产生持久任务完成事件。

**缓存结论有限。** 在这一个顺序固定的对照里，新版总输入减少 19.91%，请求字节减少 19.62%。缓存读取占输入从 78.45% 降到 51.20%，未命中输入从 6,188 增到 11,222。新版先跑，初次请求没有缓存读取。旧版首轮已有 4,352 个缓存 token。两组开头的工具定义哈希相同，都在第三次请求切换到相同的另一组工具。没有随机顺序、平衡冷热状态或重复样本，无法归因于前缀布局、模型能力或缓存策略。这组数据不能证明计费节省。

### 失败和停机原因

第三组的搜索本身成功并命中两份正确文件。模型在下一次请求中使用了正确的相对路径，却两次选择未开放的 `read`。随后又选择未开放的 `shell`。三次结果都标明未执行。该回合返回的命令参数中出现本地绝对路径，下一次请求在发往网关前触发实验的本地正文检查。没有替换参数、补写答案、放宽筛查或重新发送。无法据此认定绝对路径的生成来源。第四个外层预留保持未决，输入 22,740、输出 3,072，未列入实际使用量。

12 次实际转发全部按唯一响应 ID 摘要与网关记录一一对应。逐次检查了请求与服务模型、状态 200、无换模或转交、输入和缓存及输出、免费路由和报告现金零额。总输入 67,919，缓存读取 45,568，输出 688。外层发送记录和实际网关处理分开计算。此前其他实验的未决用量也未改动。没有盲目续跑，尚无本轮实模主动检索已发布导航、主动评价或委派的结果。

[实模数据](LIVE.json) 保留题面、文件、判分、预演隔离标记、输入清单摘要、每次请求与网关匹配摘要、工具选择、交付状态和未决项。提交的文件未包含密钥、本地绝对路径、模型推理或完整原始日志。

## 搜索后如何恢复

实模调用 `search.grep` 成功后，当时的下一次请求仍然开放 `fs_read`，但没有指出命中的两份文件可按什么格式直接读。修复后仅在以下条件同时成立时提供路径。

1. 当前指令里刚出现一个已成功提交观察的原生列目录或搜索结果。该结果在实际发送的父请求中仍完整可见，调用身份唯一。分页、扫描不完整、被截断、指向外置制品或来自旧指令的结果均不提供路径。建议来自刚才的观察，实际使用仍需重新读取。
2. 列目录限定用户明确点名的目录。列表正文与资源摘要一致，包含 1–4 个普通文件。搜索要求原生检索条件摘要和受限来源记录匹配，完整返回 1–16 条命中，正文最多 16,384 字节。每行只解析开头的路径和正行号。路径必须精确存在于原生记录中。已扫描但未命中、命中正文里的伪路径和已经完整可见的同版文件不会成为搜索候选。
3. 当前模型请求确实开放了只读 `fs.read` 及路径参数。最多提示四个路径，正文整体仍要满足 768 字节和实际发送预算。用户明确范围、访问控制和读取后的核验仍独立适用。
4. 只允许越过紧随原始结果的一批拒绝。批内 1–4 次调用的回执身份逐一对应、全部为临时的 `SurfaceUnavailable` 且 `executed=false` 才重新提示。该检查不读取被拒绝调用的路径参数。后续再次拒绝、部分执行或权限问题都不能触发连续推荐。

修复没有把 `read` 注册成别名，没有允许 shell，也没有改写模型返回的参数或降低实验的发送筛查。脚本化反例使用合成的错误文件名。它证明模型在下一次请求中能按提示恢复，无法证明模型实际会遵循提示。仍需要单独评估模型忽略提示并继续返回本地绝对路径时的处理。

### 本地受控结果

以下数字均来自原生会话与本地应答器。请求、回执、检查点、文件读取、交付和工具拒绝走生产路径。应答器选择哪些操作由脚本决定。除单独列出的固定动作新旧对照，每个系统的 69 个场景包括 13 个启动场景、7 个搜索与失败恢复场景、7 个父子场景、42 个导航场景。68 个交付，1 个按设计取消。其中 35 个交付由当前编号行或经核验的子方摘录取值，其他场景只检查特定行为。不能把所有交付都算成答案正确。

| 固定入口 | 父请求 | 子请求 | 父方直接读取行数 | 实际检查 |
| --- | ---: | ---: | ---: | --- |
| 已知入口并批读 | 2 | 0 | 11 | 第二次答复，工具已退出 |
| 目录起步 | 3 | 0 | 11 | 列目录后在同一轮使用两组参数 |
| 把根目录误当文件 | 4 | 0 | 11 | 根据用户点名的目录恢复，留一次答复 |
| 搜索后整批名称错误 | 5 | 0 | 11 | 两个未开放名称均未执行。下一轮用正确工具读取并答对三项 |
| 第二批名称仍错误 | 5 | 0 | 0 | 不再提供原候选，交付缺口说明 |
| 子方一次收齐 | 3 | 1 | 0 | 父方依据逐行核对后的摘录答复 |
| 子方漏读两个目标行 | 4 | 1 | 2 | 父方仅补第 4–5 行 |
| 父方事先读过第 5 行 | 5 | 1 | 2 | 前读 1 行，交接后只需补第 4 行 |
| 父方事先读完第 4–5 行 | 4 | 1 | 2 | 没有重复建议 |
| 子方越界读取失败 | 3 | 1 | 0 | 保留失败，未给普通补读参数 |
| 短预算，父方直接读 | 3 | 0 | 11 | 不开放不足以支撑交付的研究 |

两条补读路径的总请求并不相同。父方已经付出一次阅读成本，只缩小此后的缺口，并不能抵消此前的调用。简单的两文件调查中，父方独立批读比委派少一次请求。子方意见不计入父方原文窗口。对方换版、审批拒绝、超出文件末尾和局部页面都不能消除缺口。

### 导航会怎样影响以后

在同一会话的同一问题中，先由应答器给同一版本评价 `useful`，再按直接、检索、检索、直接的次序各做两次并反复重启。三个实验采用彼此隔离的目录与会话。最终可见的文件、版本、范围与整页标记一致。下面的工具次数包含列目录或源码搜索、查询和直接读取，不包括答案本身。字节列是两次提交的总和，数值按 Windows 和 Ubuntu 排列。

| 直接路径的动作 | 两次父决策，直接 / 导航 | 两次工具调用，直接 / 导航 | 直接路径字节，Win / Ubuntu | 导航路径字节，Win / Ubuntu | 历史提示 |
| --- | ---: | ---: | ---: | ---: | --- |
| 已知文件，一次批读 | 4 / 6 | 4 / 6 | 78,051 / 78,059 | 128,310 / 128,322 | `direct` |
| 搜索后分两次读取 | 8 / 6 | 6 / 6 | 160,633 / 160,649 | 128,618 / 128,630 | `guide` |
| 搜索后一次批读 | 6 / 6 | 6 / 6 | 120,647 / 120,659 | 128,616 / 128,628 | `mixed` |

每组另有一次准备和批准发布，共 5 次父请求，98,524 / 98,534 字节。首次检索、阅读、评价与交付还需 5 次，91,597 / 91,607 字节。这些请求没有被当成后续节省。分开读取的对照只说明在该工作方式下查导航可以少一个父决策。合并读取就消除了这个优势。没有外部正确性判定的非空提交只能说明工作量，不能用这个指标训练“更正确”的偏好。

执行时只比较相同指令原文的摘要和唯一公开版本，包括来源绑定。每个证据组合至少有两次直接交付、两次检索后交付，且只存在一组这样的对照时才展示。必须连最费步骤的样本都严格少于另一条路径最省步骤的样本，决策数和工具批次都要满足，工具次数不能更多。不同指令、版本变更和多个同等候选不继承推荐。只少一次答复复核不会触发倾向。开放检索和真实采用分别计数。

`after_rating_here` 只统计当前任务在已有明确偏好时产生的样本，不能据此推断评价造成了结果。即使历史上查导航工作量更低，`defer` 仍以直接检查为先，`retire` 隐藏该版本。切换焦点可参考同一会话的工作量汇总，不能继承另一任务的偏好。换命名会话没有这份历史。仅看到提示、预览、取消、未补完缺口、重复查询及失败的工具调用都不会因热度而变成有效样本。

每个任务按提交顺序最多保留八条，另外最多纳入同一会话的 32 个保留任务。两平台本次检查点中，八条样本重新编码为紧凑 JSON 的最大值为 4,143 字节。它是样本观测值。字段只存身份、摘要、选择和计数，旧检查点缺省为空。计数淘汰不删除历史检查点。进程在提交后、下一次持久化前中断时，这条可选统计仍可能缺失，任务提交与恢复语义保持不变。

### 本地发送与缓存

原生应答器按相同操作调用旧版和新版。两边先误读根目录、列用户点名目录、批读两份文件，第四次答复均答对三项。旧版两次 `source_start.tool` 都与实际函数名不符，新版两次都匹配。测试直接选择已开放的工具以保证两边执行相同动作。故这组只测标签准确性和新增开销。

| 同动作四次请求 | Windows 总字节 | Ubuntu 总字节 | 各次工具定义字节 | 相邻请求公共前缀下界 |
| --- | ---: | ---: | --- | --- |
| 开发前 | 56,323 | 56,331 | 11,607 / 11,607 / 11,607 / 2 | 1,024 / 1,024 / 1,024 |
| 本次最终版本 | 56,940 | 56,948 | 11,607 / 11,607 / 11,607 / 2 | 1,024 / 1,024 / 1,024 |

两个系统分别增加 617 字节，约 1.10%。两边只在最后一次转为文本答复时改变工具集合。公共前缀下界仅是本地序列化观测。模型会不会用建议、会不会少发请求、供应商是否命中缓存需要分别实测。

对照两次提交的原有 62 个场景，增加搜索恢复后，10 条轨迹中发生变化的字段只有提示和请求字节。短预算的搜索增加 57 字节，九个带多次重启的搜索回合各增加 364 字节。上一阶段的 121 条调查轨迹中，只有 `grep-deliberate` 的总字节各增加 368。两次都用相同的应答器选择。它们能度量多传了多少内容，能否抵消后续请求要由模型自己的选择决定。

### 长任务与已有能力的回归

| 入口 | 核验结果 |
| --- | --- |
| 动态上下文冷恢复 | 固定种子 `a65de974e91ac63b`。三组各经历 14 次热请求。未换版冷启 1 次，换版 2 次，答复时再次编辑 3 次。后两组只重读 `src/router.rs`，均交付且没有取回归档背景。 |
| 恢复与证据压力 | 25 条复核恢复中 8 条交付，17 条按预期保留拒绝。另 9 条压力场景中 7 条交付，两条临近答复时修改原件的场景均拒绝。 |
| 自主委派 | 6 条选择轨迹及 2 条预算轨迹。合成共享输入上限 24,200 时只发生 4 次父请求，30,000 时发生 4 次父请求和 2 次子请求。两组都结束了回合。 |
| 交接与预算 | 两档合成预算都发出 12 次请求。53,750 时未放入交接，54,200 时可放入。交接仍需与当前证据、版本和输入定价一致。 |
| 评价、查询与历史 | 121 条定向调查及 1 次晚换版拒绝，64 条自适应场景含 1 次预期拒绝，另有 25 回合历史检查。 |
| 兼容与成本 | 62 条行段导航、54 条学习、10 条调查经验、27 条询问轨迹。0 和 13 个干扰文件的成本对照各有 42 次任务，逐项核对来源、动作、回答和计数。 |

这些是本地协议与行为验证。合成用量、同动作的正文大小、供应商报告的缓存量和真实账单需要分开解释。

工作区还包含三项更长的回归。它们分别覆盖不同层次。

- [131 个顺序任务](../../../crates/agent-runtime/tests/autonomous_execution.rs#L2734)中，每个新任务的已用决策从零开始。两次检查点重启后，已完成任务的热记录数受限。这里由操作员完成任务，没有外部模型请求。
- [千轮对话](../../../crates/agent-runtime/tests/turn/directive_long.rs#L119)检查指令修订在回收和冷恢复后的适用范围，防止历史约束重新成为当前指令。
- [万轮工作集](../../../crates/context-simple/src/tests/distill.rs#L61)使用测试专用的语义切换阈值。每 50 轮回收后取样，要求驻留条目峰值低于 200。第 10,000 轮与第 2,000 轮相比，条目增量最多 20，正文字节增量最多为此前的 20% 加 4,096 字节。另查早期普通消息退出、必要决定可再次召回。这些是测试判定条件，不能推算实际部署的内存或模型表现。

## 生产接线和边界

上面使用的提示都经现有的装配和定价路径进入请求。目录、路径、搜索摘录、研究问题和模型意见保持为数据。没有增加并行的任务状态、调度器或第二个审批入口。

| 代码位置 | 负责的判定 |
| --- | --- |
| [ModelTransport](../../../crates/agent-contracts/src/model.rs#L1418) · [OpenAI](../../../crates/provider-openai/src/lib.rs#L520) · [重试](../../../crates/provider-openai/src/retry.rs#L786) · [记录器](../../../crates/agent-compose/src/model_request_log.rs#L130) | 用当前适配器的工具名生成提示。保留不改名的默认行为，调用时仍执行当前工具检查。 |
| [组装提示](../../../crates/agent-runtime/src/actor/model.rs#L4338) · [预算](../../../crates/agent-runtime/src/actor/project_memory/pace.rs#L28) · [可见路径](../../../crates/agent-runtime/src/actor/project_memory/pace/sources.rs#L157) | 在必需工具、已选证据和复核之后为可选提示计价。保留一次答复机会，取任务与已确认供应商额度中较紧的一项。有未决预留时不猜测。 |
| [子方目标](../../../crates/agent-runtime/src/research/review.rs#L69) · [父方缺口](../../../crates/agent-runtime/src/research/review.rs#L137) · [交接](../../../crates/agent-runtime/src/actor/research.rs#L38) | 单次收集按子方工具的起点和行数呈现。父方只有在检查结果实际出现时才能按缺行补查。保留原文与意见的差别。 |
| [开始观察](../../../crates/agent-runtime/src/actor/model.rs#L4920) · [绑定消费与交付](../../../crates/agent-runtime/src/actor/project_memory/outcomes.rs#L144) · [提交点](../../../crates/agent-runtime/src/actor/turn.rs#L3756) | 对齐任务、指令、操作、请求步数、可见页、调用与工具回执。只有通过原有提交边界的非空答复能更新统计。 |
| [滚动记录](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes.rs#L121) · [回到下一次选择](../../../crates/agent-runtime/src/actor/project_memory/investigation.rs#L413) | 从当前任务和同一会话保留的历史中查找唯一可比较组合。提示明确标记当前尚未检查来源。保留已停用、暂缓与多结果的边界。 |

本轮完整阅读了新模块和本轮差异，并按调用链核对了工具名称转换、搜索生产端、读取证据检查、消费、检查点与回合提交附近的实现及相关测试。其余模块由工作区编译、回归和有针对性的静态检查覆盖。没有对仓库每行源码重新作人工审查。


## 怎样复查

### 本地模型协议

使用 Python 3.12 和 Rust 1.97.1。每次使用独立合成项目和未使用的输出目录。下列 `binary` 对应当前 `agent-session`，`base` 对应 `baa18565` 的 `agent-session`。在隔离副本把 `scripts/fixtures/verification_cycle.rs` 临时复制为 `crates/agent-tui/examples/verification_cycle.rs` 并构建，`adapter` 指向生成的 `verification_cycle`。运行后移除临时例子，不需要在主工作区安装它。

```text
cargo build --locked --offline -p agent-tui --bin agent-session
cargo build --locked --offline -p agent-tui --example verification_cycle
python -B -X utf8 scripts/pace_loopback.py --binary <binary> --adapter <adapter> --base <base> --output <run>/pace
python -B -X utf8 scripts/deliberate_loopback.py --binary <binary> --output <run>/deliberate
python -B -X utf8 scripts/adaptive_history_loopback.py --binary <binary> --adapter <adapter> --output <run>/history
python -B -X utf8 scripts/adaptive_loopback.py --binary <binary> --adapter <adapter> --output <run>/core
python -B -X utf8 scripts/adaptive_cost_loopback.py --binary <binary> --decoys 13 --output <run>/busy
python -B -X utf8 scripts/adaptive_cost_loopback.py --binary <binary> --decoys 0 --output <run>/small
python -B -X utf8 scripts/long_context_resume_native.py --binary <binary> --context dynamic --seed a65de974e91ac63b --output <run>/long
python -B -X utf8 scripts/research_choice_loopback.py --binary <binary> --output <run>/research
python -B -X utf8 scripts/task_handoff_loopback.py --binary <binary> --output <run>/handoff
python -B -X utf8 scripts/context_evidence_native.py --binary <binary> --pressure --work <run>/pressure
python -B -X utf8 scripts/review_recovery_native.py --binary <binary> --work <run>/reviews
python -B -X utf8 scripts/inquiry_loopback.py --binary <binary> --output <run>/inquiry
python -B -X utf8 scripts/investigation_lesson_loopback.py --binary <binary> --output <run>/investigation
python -B -X utf8 scripts/transfer_loopback.py --binary <binary> --output <run>/transfer
python -B -X utf8 scripts/learning_loopback.py --binary <binary> --adapter <adapter> --output <run>/learning
```

这些命令只运行本地应答器。Ubuntu 使用 `python3`。从 [pace_loopback.py](../../../scripts/pace_loopback.py) 的 `before_after`、`searches`、`handoffs` 和 `cohort` 可复查提示、实际动作、拒绝、答复和重启后的行为。配对的 `base` 可省略，此时跳过开发前对照。统计以每个程序产生的结构化输出和会话事件为准。含额外通用测试的脚本不与本轮新增场景直接相加。

### 编译与检查命令

在 Windows 和 Ubuntu WSL 分别构建。使用 `RUST_MIN_STACK=8388608`，开发和测试的调试信息均为 0，关闭增量编译，使用独立目标目录。受影响的模块另跑定向测试，筛选后的通过数不重复累加到整包结果。

```text
cargo test --locked --offline -p agent-runtime -p agent-compose -p tool-runtime -p agent-contracts --lib -j 1 -- model_request_log project_memory research:: guide_history guide_outcomes guide_assessments task_notes::plan --test-threads=2
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -j 1 -- -D warnings
cargo test --locked --offline -p agent-contracts -p agent-workspace -p tool-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test read_only_research --test task_note_write_liveness --test input_budget_repacking --test reply_evidence_freshness --test context_retained_receipts --test cache_budget_restore --test context_pressure_gc --test fs_read_protocol_exposure --test autonomous_execution -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session --test named_sessions -j 1 -- --test-threads=2 --quiet
cargo build --workspace --locked --offline -j 1
cargo check -p agent-host --all-targets --locked --offline -j 1
cargo build -p agent-process --locked --offline -j 1
cargo test --workspace --locked --offline --no-fail-fast -j 1 -- --test-threads 2
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
uv tool run --offline ruff check --no-cache scripts/pace_loopback.py scripts/inquiry_loopback.py scripts/deliberate_loopback.py
uv tool run --offline ruff format --line-length 110 --no-cache --check scripts/pace_loopback.py scripts/inquiry_loopback.py scripts/deliberate_loopback.py
python -B scripts/ci_shard_consistency.py
python -B scripts/doc_consistency.py
git diff --cached --check
```

`agent-host --all-targets` 在 Ubuntu 运行。初版 Ubuntu 使用两个编译任务，最终版采用单任务编译。Ubuntu 先用 `cargo test --workspace --locked --offline --no-run --message-format=json-render-diagnostics` 校对测试程序，再运行完整工作区。两平台另按 [CI 配置](../../../.github/workflows/ci.yml#L104) 验证原生脚本入口。以仓库配置的参数运行，目录和二进制按隔离构建位置替换。两项已纳入上面脚本的同参数检查只计一次。滚动历史只启用本地 `--capture --holdout`。


### 平台差异与重试记录

实模版本的 Windows 定向 Rust 检查为 2,249 项通过、14 项忽略。Ubuntu 工作区为 4,815 项通过、33 项忽略。新增搜索结果与未执行拒绝的两个单元测试属于后续修复。下表只列后续修复对应的源码。

| 检查 | Windows | Ubuntu WSL |
| --- | --- | --- |
| 完整 Rust 工作区 | 4,784 通过，35 忽略 | 4,817 通过，33 忽略 |
| 模块定向检查 | 2,251 通过，14 忽略，覆盖 23 个测试程序 | 已在完整工作区中运行 |
| Python 四个测试集 | 753 通过，22 跳过 | 738 通过，37 跳过 |
| 工作区格式、Clippy 严格检查、构建 | 通过 | 通过 |
| 原生 CI 检查 | 23 个入口均有通过记录 | 23 个入口均有通过记录 |
| CI 分组核对 | 20 个工作区成员，无遗漏 | 20 个工作区成员，无遗漏 |

- 两平台分别按 149 个测试程序和 18 组文档测试的完整结果统计。嵌套子进程的筛选结果不重复计算。Windows 另有 52 项聚焦测试，已包含在较大范围中。完整工作区单独用官方发行的 Node 22.22.1，先核对压缩包和可执行文件摘要，再将它加入本次测试进程路径。其他 Windows 定向和本地原生检查使用原机 Node 24.14.0。Ubuntu 使用 Node 22.22.1。
- Windows 的 `decision_origin_native.py` 首次因 269 字符长的临时路径报 `FileNotFoundError`。同一检查点在扩展路径下可读，大小为 28,131 字节。新建较短的临时输出根目录后，原二进制、原脚本与相同参数通过。没有改系统路径策略。复查时建议使用较短的输出根目录。
- Ubuntu 首次缺少 CMake，`smoke_delivery_verification.py`、`suite_observation_native.py`、`conditional_verification_native.py` 未通过。临时解包 CMake 与 CTest 4.3.4 后用相同构建在独立目录重跑通过。没有修改系统安装。[验收数据](CONTROL.json)包含两套系统上首轮环境错误和独立复测的日志摘要。
- 同一构建下切换既有的背景压缩设置，`review_cache_trial.py --capture --holdout` 两组都使用 26 次热请求和 1 次冷请求。Windows 总字节从 1,120,404 降到 754,944，Ubuntu 从 1,120,458 降到 754,998。变化都发生在历史滚动后的 16 次请求。两边都在另一个要求早期信息的用例中取回了归档背景并交付。这是对已有功能的回归核对，不能作为新提示的节省量。
- 以上均为本地执行。没有触发远端托管 CI、桌面构建、发布或付费评测。没有用测试中的预定动作代替实模自主决策。

### 后续判断

保留默认关闭。下一次验证应先看真实模型在搜索命中后是否直接调用正确的工具，再看错误名称被拒绝时能否一次恢复。对有导航和无导航两组保留直接批读，按题目交替执行顺序，分开记录首次可见、检索、补齐、初稿和实际交付。子研究单列跳过委派、仅收集和独立挑战。优先比较答案质量、诚实说明缺口和未命中输入。未开始的旧组不自动续跑，受阻或用量未决的请求不重放。
