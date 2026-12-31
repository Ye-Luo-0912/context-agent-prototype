# 从分散读取提出假设并为下次调查保存证据

本阶段处理三个可复现的问题。同一任务收起一条方法后，后来第八条需要纠正的答复无法再被评价。模型把两份完整资料拆成两轮读取后，缺少针对这一做法的试验入口。跨回合留下文件前部的几行，也可能漏掉末尾覆盖原有行为的分支。

实现提交 `32761e75b21e6df76dd3d10a0ce98a336a9f4854`，原生会话脚本 `b5581aeac33545c4fe22213e3f10bff62e7c446d`，补充预算对照 `4c7e2a4d55ab23e378a800fd7c6a15788fd3ad89`。基线为 `474450979955a6d5c7bb16ca9c398d8000f33cde`。所有工作直接在 `main` 上进行。实现和验证都保持原有默认配置。

## 两个保留位置如何工作

在同一任务收起一个已纠正的方法，再连续交付八个缺少例外条件的答复。每次都从独立恢复的空闲操作者入口尝试查找交付，只有找到对应回合才提交评价。

| 对照 | 仍可查到的原始纠正 | 可评价的后续交付 | 合计 |
| --- | ---: | ---: | ---: |
| 原实现 | 1 | 7 | 8 |
| 加入保留区 | 1 | 8 | 9 |

- 活跃区仍是八条。按顺序最多把两条已收起的方法或基于纠正的退役决定放进保留区。作为在用路线试验基准的记录仍占活跃位置。对外只有一份按时间排列的交付事实，撤回、暂停、忘记和反例检查仍指向同一条记录。运行时根据已提交的操作计算位置，快照对私有方法采用写时复制。
- 保护全部八条后续纠正时，列表返回 `active_history_full`。强行提交未列出的恢复动作时，运行时拒绝操作并保留原记录。退役移除私有方法后，原始反馈仍可单独撤回。另有测试验证允许轮换一条未评价普通记录的路径、重复回合、容量越界和保留位置的恢复。
- 这属于同一检查点内的容量分配。没有迁移私有正文到外部数据库，也没有减少检查点大小的测量。旧数据不会被推断为新试验。新字段或超过旧容量的检查点需要兼容的读取器。

以下运行时代码均以 `crates/agent-runtime/src/` 为根目录。入口为 `execution/task_notes/guide_outcomes/reserve.rs` 的 `dormant`、`activation_slot` 以及 `guide_outcomes.rs` 的 `record`。列表在 `actor/project_memory/guide/methods.rs` 检查同一恢复条件。操作者在 `GuideResultView.in_method_reserve` 查看位置。

## 模型提出判断后怎样推翻它

`actor/project_memory/outcomes.rs` 只在非空回复提交后记录满足条件的分开读取。要求同一指令下完整收到 2 至 4 份不同原件，引用名全部落在原文中。混合搜索、其他工具、登记检查或者受已有策略指导的读取不能建立这个起点。不会把工具成功、词法匹配或模型自述转成答复分数。

在 `project_memory_lead.review_route` 提示或自行打开笔记列表后，模型可以选择 `test_batch_related`，也可以通过 `skip_batch` 拒绝。只有当前真实工具表和已经消费的列表允许的候选才能修改记录。保存时再次检查来源。关闭配置后停止主动邀请，作者仍然能撤回已有试验。作者的原始问题、答复、私有原则和配置摘要不发送给其他任务。

| 阶段 | 本次动作前的状态 | 实际读取批次 | 模型请求 | 收尾复核 |
| --- | --- | ---: | ---: | ---: |
| 起点 | 尚无试验 | 2 | 4 | 1 |
| 不同任务和问题 A | proposed | 1 | 3 | 1 |
| 不同任务和问题 B | observed | 1 | 3 | 1 |
| 再次分开读取 | supported | 2 | 4 | 1 |
| 随后自行读取 | counterexample | 1 | 3 | 1 |

最后一行没有批量建议和试验标识，不能算作新的支持票。发起者得到复盘提示，查看记录并撤回。三个可比较的试用合计少两次决策。发起试验最少要列出、编辑各一次，另外还有复查和撤回成本。没有证据证明整个过程净省钱或净省请求。

另外三个反例分别覆盖质量、工作量和真实进程结果。

- 在不同问题上用相同两份原件合批读取后，故意答错例外字段。外部纠正会推翻判断，撤回该评价会重新统计。相同问题、作者自身、不同字段和关闭配置的任务未提供支持。
- 第一批已读齐两份文件，再读同一版本同一页。交付仍答对三项，却实际用了三次读取。早期实现把失去合批证明误归为换页。修复后，相同最终证据且多读的交付计为未节省。缺失合批证明仍无法提供正向支持。
- 在单独获准的合成项目中，通过 `verify.run` 实际执行 `python.unittest`。一条测试实际执行，预期单价与样例不同，退出码 1。没有操作者评价。下一条建议停止，独立记录 `check_failed=1`、`corrected=0`，该次检查从普通成本比较中排除。

比较逻辑见 `guide_outcomes/trials/batch.rs` 的 `for_reader`、`classify_batch` 和 `batch_effort`。实际决策差值按尝试计算，支持票按独立任务和问题限制。用量和结果来自不同来源。详见[学习对照](INITIATIVE.json)。

## 首批决定下次需要什么

模型可以在所有首批原件上使用 `keep_lines=["plan","charge_basis"]`。仅当原件和引用名满足要求才建立回合内的临时选择。通过已消费的请求证明完整原件确实送达。`revise` 可以更改区间。`also` 允许一个相隔至少一行的第二段。

模型随后在单独的 `context.manage` 调用上明确选择 `remember_selection=true` 和相同名字。可选的 `question` 记录未来需要解决的问题。只有正常提交的回合能把这组引用写入命名视图。命中跨度超过九行时拒绝计划，只在外围补充行过多时缩短。每个区间最多 1,536 字节，同一原件上两个区间合计须小于文件的一半，整组选行仍受 64 行和 4,096 字节限制。

### 同一份 88 行调用方文件

普通赋值在文件头部。末尾的另一段实现改变了周末取值。评分脚本仅从恢复请求的原文提取三个字段。它不读取历史答复、临时计划的问题文字、旧评分或工具摘要作为答案。表中每项恢复都使用一次模型请求。

| 恢复方式 | 原文窗口 | 正文字节 | 完整请求字节 | 命中字段 |
| --- | ---: | ---: | ---: | ---: |
| 基线或候选，每文件一段 | 2 | 750 | 22,224 | 2/3 |
| 候选，调用方保留 1–9 和 85–88 行 | 3 | 1,335 | 22,804 | 3/3 |
| 明确索取两份完整文件 | 2 | 5,778 | 27,653 | 3/3 |

分段比单段在恢复时多用 580 字节，保住了例外条件。建立单段计划花了 4 次请求、100,572 字节，建立分段计划包含额外一次新文件读取，花了 5 次请求、124,673 字节。第一轮准备和第一次恢复的合计分别为 122,796 与 147,477 字节。显式索取全文的请求发生在同一任务的下一步，只用来检查必要正文是否依旧优先，不能直接当作同起点成本对照。

### 最重要的反例在中间

61 行样例的两段原文都已恢复，改变结论的 `rush = False` 在间隔内。`between_not_fully_visible` 标记 10–57 行。模型按脚本选了一次补读，才从本次实际可见的原文得到三个字段。普通两段情形不触发这次补读。另一个测试把调查推迟到八轮无关读取和两次任务切换之后，同一任务重新点名仍可取回原有两段。新任务无法取得这个视图。文件换版后，两段旧正文均不再出现。

模型没有确认、要求不同名字、混用两种保存操作、发起残缺读取或清空计划时，检查点不会留下新的命名计划。另有一次先暂存再在写入批准前取消，目标文件没有写入，恢复请求和检查点都没有出现暂存区间。

### 独立复核的时机

同一预算下，在首批完整原件后直接提出中立的独立复核，子任务用两次请求读取和报告，父任务用五次请求。实际核过的两个区间和独立意见均可定位。子任务没有收到父任务的候选答案、计划名或确认参数。意见也没有自动扩大父任务保留的范围。

若先读取另一份日志再提出相同问题，父任务预留空间不足，记录 `context_window_exceeded`。子请求为零，未产生子任务证据或用量，父任务仍完成自己的答复。研究机会、派发、完成和可以使用的证据是四个不同事实。

对应代码在 `actor/read_view/plan.rs` 的 `observe_plan`、`confirm`，`actor/project_memory/pace/preview.rs` 的 `planned_span`，`actor/project_memory/pace/effort.rs` 的 `planned_branch`，以及 `actor/view_evidence.rs` 的 `separate_row` 和 `describe`。检查点约束在 `execution/read_views.rs`。详见[证据计划对照](PLANS.json)。

## 实验范围和失败记录

- 本地 HTTP 响应器按脚本选择动作。使用真实 `agent-session`、任务切换、工具分派、检查点、输入组装和本地 Python 验证进程。脚本知道测试路径，未测真实模型是否会自发采用这些选择。普通答复和工具成功不会改变持久完成策略。
- 首次组合运行在 `scope/ambiguous` 中止。运行时因 `provider_input_budget` 省略了 `context.manage`，脚本仍然要求该操作，本地响应器拒绝了请求。单独复跑原流程得到相同结果。修正测试后保留了原有压力场景，要求检查工具省略原因、不调用、无提交。另外在工具确实可见的独立会话内发起相同冲突，核对运行时明确拒绝且重启后没有计划。修正仅涉及测试脚本。此前失败运行未混入最终两轮。
- 正序和逆序各 20 组，共计每轮 119 个会话回合、339 次请求。其中父请求 337 次、子请求 2 次。父请求均能绑定消费回执。每轮刻意取消 1 次，其他 118 回合交付。记忆组 14 次学习变更均有耐久检查点。正序的两组测试请求体共 7,163,322 字节，逆序 7,163,318 字节。两次验证进程输出中的本地临时目录名相差一个字符。总量差异仅出现在验证结果后的两次请求，每次相差 2 字节。原始计数分别保留。
- 每轮同一传输内有 319 对相邻请求，316 对测到至少 1 KiB 的共同前缀下界，213 对工具定义发生变化。这里包含跨回合、父子切换及管理操作。不能用这个比例估算服务端实际命中率。用量为响应器固定的 1,100 输入和 110 输出 token，没有提供缓存读写数字。没有新增外部推理、付费请求、真实费用或模型质量结论。此前[通道资格检查](../memory-lifecycle-20270101/QUALIFICATION.md)的未知用量保持原状。

### 定位请求前缀的变化

按每个本地传输的请求顺序，将 `model_started` 的时间、请求体大小和 `trace.json` 的父子标记与发送记录逐一核对。按 `turn_id`、`model_round` 和 `surface_revision` 找到 `tool_surface_planned` 中的工具名集合，再对照 `wire_prefix.tools_changed` 及共同前缀下界。两轮分组计数一致。

| 相邻请求位置 | 对数 | 工具定义变化 | 其中名称集合变化 | 共同前缀至少 4 KiB |
| --- | ---: | ---: | ---: | ---: |
| 同一回合的父请求之间 | 217 | 123 | 97 | 46 |
| 换回合 | 99 | 88 | 80 | 4 |
| 父子切换或子任务内部 | 3 | 2 | 2 | 0 |

同回合父请求里，`search.grep` 出入列表 93 次，`context.manage` 出入 55 次。一个请求对可以同时发生多项变化。另有 26 对工具名没变，定义大小发生了变化。在工具定义稳定的 94 对中，有 31 对共同前缀下界达到 4 KiB。定义发生变化的 123 对中有 15 对达到这个长度。这里的相关性同时受到回合阶段、可用预算、证据和任务类型影响。

既有的 `guide_result_wire_loopback.py` 正反序对照也覆盖了未启用新选择的请求。此前、已报告和已撤回三个位置，基线和候选的请求体分别同为 16,410、16,413、16,413 字节。带反馈的一组只在报告后多 137 字节，撤回后恢复。三个位置的工具定义摘要和系统消息摘要在各组间一致。这个结果只适用于该组对照。

优先检查搜索工具何时被移出，以及确认操作何时需要出现在工具表里。后续比较要固定任务、证据范围和预算，并区分工具缺失、参数改变和正文位移。材料失效、权限变化和需要补查时必须允许输入变化。

## 复现与核验

定向检查通过 124 个导航学习用例、18 个独立复核用例、3 个调查状态用例和 14 个笔记契约用例。工作区格式、严格 Clippy 检查、CI 分组、宿主全目标检查和工作区构建均通过。最终脚本目录的 Python 回归通过 770 项、跳过 22 项。工作区 Rust 测试通过 4,944 项，失败 0 项，忽略 35 项。统计 167 份未过滤测试汇总，排除 9 份过滤运行的重复计数。已再次核对本轮 11 个新测试、千任务检索、千轮对话、万轮任务、预算释放和两项截止时间用例。

### 既有场景

48 组历史命令通过。872 份本地传输记录共计 9,884 次请求，没有未结算的本地传输。其中 2,582 个带回合摘要的样本包含 9,493 次父请求和 349 次子请求，另外 42 次请求来自单独的原生边界检查。八个带回合摘要的样本没有交付，另有九个只有原生停止事件的失败样本。逐条核对这 17 个场景，结果无法重新确认占 11 个，累计预算用尽占 3 个，取消占 3 个。它们用于验证停止行为，不能从这些人工设置的样本推算正常任务失败率。

既有场景中有 2,342 条带发现诊断的派发记录，都有对应的接收回执。项目导航实际进入请求 1,488 次，随后有 431 次显式搜索调用。其余 854 次未提出导航，其中有 12 次显式搜索调用。出现提示和模型实际使用是两件事。这些数字没有衡量语义正确性。

完整命令、运行环境、基线散列、停止原因和前缀分组见[核验记录](CHECKS.json)。

### 本地命令

`$binary` 为当前 `agent-session`，`$base` 为前一轮留存且经[上次记录](../memory-lifecycle-20270101/CHECKS.json)核对的程序。`$helper` 以 `scripts/fixtures/verification_cycle.rs` 为入口，按[原有构建方式](../self-calibration-20261230/REPORT.md)创建辅助包，通过公开接口切换任务。`$fresh` 是新的独立输出目录。正序使用受控源码目录，逆序使用从提交重新取出的、逐文件核对的目录。两边运行相同的程序与辅助包。测试使用 Windows、Rust 1.97.1、Python 3.12.3 和 Node 22.22.1。单独设置 Cargo target，禁用增量编译和开发、测试调试信息。

```powershell
cargo test --offline --locked -j 1 -p agent-runtime --lib guide_ -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib research::review -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib investigation_status -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-contracts --lib task_notes -- --test-threads 2
cargo build --offline -j 1 --locked -p agent-tui --bin agent-session
cargo build --offline -j 1 --manifest-path ../adapter/Cargo.toml --locked
python -B scripts/method_initiative_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-initiative" --base $base
python -B scripts/evidence_plan_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-ahead" --base $base
python -B scripts/method_initiative_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-initiative" --base $base --reverse
python -B scripts/evidence_plan_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-ahead" --base $base --reverse
cargo clippy --workspace --all-targets --offline --locked -j 1 -- -D warnings
cargo fmt --all -- --check
python -B scripts/ci_shard_consistency.py
cargo check -p agent-host --all-targets --locked --offline -j 1
cargo build --workspace --locked --offline -j 1
cargo test --workspace --no-fail-fast --locked --offline -j 1 -- --test-threads 2
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
python -B scripts/doc_consistency.py
```

## 仍需实测的判断

下一次应保留未提示动作的并行和顺序读取问题、长间隔恢复、跨文件例外和明确要求运行核验的任务。按独立盲评统计正确性、遗漏、未交付和实际管理成本。在可连续使用工具且逐次账单可核查的环境里，再比较缓存读写和净费用。保留反例，不把本次脚本的分支选择写成默认策略。
