# 后续交付怎样改变下一次读取和复查

2026-12-28 · 共享命名会话 · 默认关闭

## 这版能做什么

一次答复交付后，后续任务可以遇到三种不同的事实。读完原范围又回来补读了哪一行，注册测试实际怎样退出，操作者后来是否认为答复解决了问题。运行时分别保管这些事实。模型可以据此更换调查路径、修改自己保留的导航，或暂停这份经验对未来任务的影响。

这里改变的是下一次决策能看到的证据与可执行选项。模型权重没有变化。项目发布、验证、权限、任务完成各自保留原有流程。使用方法见[会话操作说明](../../AGENT_RUNTIME_SESSION.md#交付之后怎样让结果影响下一次选择)。

**已验证的范围。** 在 Windows 上用本地脚本充当模型和操作者，经实际的 `agent-session`、工具、审批、检查点及恢复路径执行。新增对照共 54 个回合、206 次本地模型请求（204 个父请求、2 个子请求），包含 4 次真实的 `python.unittest` 进程执行。另做正反两轮首包对照，每轮 48 次本地请求。没有调用外部模型，没有续跑旧试验或结转未知用量。这里的结果能验证模型是否真的看到了选项、选择能否被执行，以及执行结果是否影响未来请求。真实模型会不会主动采取这些行动，仍需独立评价。

[行为和回执汇总](CONTROL.json) · [请求大小与前缀对照](WIRE.json)

## 一条具体的学习过程

合成项目的公开导航指向策略文件第 3–4 行和分派文件第 4–5 行。超时值在策略文件第 5 行。脚本从实际传给模型的带行号文件内容提取正常通道、告警通道和超时值。为检验纠错，专门安排了一次拿齐依据后仍然答错的回合。

| 阶段 | 实际动作 | 工具批次 | 父模型请求 | 后续可观察结果 |
| --- | --- | ---: | ---: | --- |
| 第一个问题 | 查导航，批读原范围，再补第 5 行 | 3 | 5 | 只有一次补读，没有建议 |
| 第二个问题 | 新任务重新取证，同样回来补第 5 行 | 3 | 5 | 两个独立问题支持同一补读 |
| 第三个问题 | 采用第 3–5 行的合并读取，脚本故意答成 5 秒 | 2 | 4 | 记录实际采纳，交付本身没有好评 |
| 操作者纠错后 | 新任务看见纠错，改用一批直接读取 | 1 | 3 | 从原件提取出 47 秒，操作者随后报告有效 |
| 再次查看 | 仍可查原导航，读齐后选择暂缓 | 3 | 5 | 显示一次改变路径后得到的好评，不再推荐那段被纠错的扩读 |
| 撤回纠错后 | 换任务，重新提供原来的合并选项 | 2 | 4 | 先前的两次独立补读仍在，后来跟随建议的读取不增加支持 |

这些回合的问题和脚本动作不同。批次和请求数记录发生了什么，不能用它们推算平均提速或答对率。把同一批次拆成多个窗口、重复原请求、跨过缺口以及整页重读，都没有被计为回来补读。另一组中，两个任务独立获得好评后出现优先查导航的提示。收到建议后照做并获好评，再撤回一个独立好评，提示消失。

**怎样变成可复用的记忆。** 在下一个任务中脚本先看合并选项，再完整读回两份原件。模型侧收到可编辑的 `observed_extension`，将第 3–5 行另改为第 2–5 行后保存在本任务。独立会话此时看到的仍是原发布的第 3–4 行。单独批准并发布新记录后，用新发布标识进入的另一个会话确实读取了第 2–5 行并交付。随后文件版本改变，旧指针退出，进入重新核实流程。全程没有把本任务的评价写进共享正文。

## 为什么需要区分测试和评价

| 真实命令结果 | 后续任务实际收到的内容 |
| --- | --- |
| 一项实际执行并通过 | 保留这次退出事实。没有当前通过声明，也没有自动好评。 |
| 一项断言失败 | 新任务明确点名相同配方且来源一致时，可见 `recheck_test`。 |
| 收到提示后再次执行，同一断言还在失败 | 记录两次失败，其中一次发生在提示后。下一任务收到 `inspect_failure`，脚本改读测试和实现，没有第三次执行。 |
| 一项执行、一项跳过，进程退出码为零 | 不采纳为完整检查。 |

同一配方和项目输入上，若同时有通过和失败，聚合逻辑选择 `compare_checks`，建议先核对环境与依赖。这项分支由 Rust 单元测试覆盖，未在实进程中制造随机失败。新任务没有点名该配方，或只改测试文件、两份导航原件未变，旧失败都不再作为当前建议。原生检查与操作者的 `worked`、`needs_correction` 和 `withdrawn` 分开计数。

## 如何防止误学

- 只在父请求真正装入线索、消费得到确认、文件版本与可见范围可核对、答复非空且回合提交后记录。额外读取必须发生在原短页已经消费之后，单独、连续、无缺口，最多扩展 1–2 行。比较所需的原始窗口摘要仍保留。建议不能支持自己。
- 当前任务及最近至多 32 个其他保留任务按贡献设置参与。路径评价按同一发布、修订、来源绑定和文件版本集合筛选。每个任务每条路径最多一票。明确纠错优先于历史成本。采用后得到的效果可单列观察。没有评价的答复不会自动变成正例。
- 每任务最多保留八条交付样本。日常流量优先淘汰没有评价且没有失败检查的记录，随后才轮换好评和测试失败。仍需纠正的样本保留到操作员改评、撤回或通过管理操作腾出空间。全是待纠错记录时会停止向该窗口追加。任务退出保留范围后，其历史不再参与聚合。
- 现有 `local`、`pause`、`forget`、`resume` 作用于该任务贡献的样本。主动列笔记才看得到自己的结果小计，暂停时隐藏。忘掉活动样本不会改写历史审计文件或删除已发布导航。未完成的保留任务可以在空闲时被评价，包括已挂起任务。操作员用回合标识及当前评价修订号提交，重复、过期、错归属和暂停期间新增评价被拒绝，暂停时可撤回。测试在命令返回时核对检查点，再等事件流结束核对持久事件。事件的显示顺序与回复到达顺序可能不同。
- 只有独立调用的注册 `verify.run` 具备只读项目输入、当前调用身份、原生退出事实、完整封存及全部已分类且无跳过的非零执行数，才会作为检查样本。复查建议还要求当前实际提供该配方并重算项目摘要。版本核对和项目扫描在等待超时或缺证时放弃相应建议。没有正文、路径或任意模型文字进入这份统计。
- 检查点增加的是可选字段。已有样本缺少版本集合时仍能用于原有统计，不能追评。旧程序不能安全读取新增字段，回退前需备份。对照验证了旧程序明确拒绝，以及新版重新打开后评价仍在。默认关闭的配置不能通过新增入口写评价。

## 对上下文和缓存有什么影响

执行顺序为旧版、无评价新版、有评价新版，第二轮倒序执行。每组都重新建立合成项目，发布导航，交付一次回答，再用三个新任务提出相同问题。只有评价组在第二次询问前报告需要纠正，第三次前撤回。两轮各有三个组、九个被测首包，结果一致。

| 首包的实际字节数 | 首次 | 中间一次 | 最后一次 |
| --- | ---: | ---: | ---: |
| 原主线 | 16,410 | 16,413 | 16,413 |
| 新版，无评价 | 16,410 | 16,413 | 16,413 |
| 新版，添加再撤回纠错 | 16,410 | 16,550 | 16,413 |
| 评价组相对新版无评价的增量 | 0 | 137 | 0 |

各组的系统消息、工具表及相应的前四条消息相同。第 5 条是用户角色的 `project_memory_lead`。各组独立发布会得到不同的标识，所以内容比较只归一化查询编号。字节计量保留实际编号，未替换任何内容。提示正文从 586 增到 707 字节，整包增加 137 字节。撤回后提示内容和大小均恢复。若完整建议超过剩余窗口或线路预算，先尝试装回未加统计的原查询，实际未展示的建议不计为采纳。精确字节边界由双视图定价测试覆盖。

这里的用量字段由本地响应器生成。没有供应商缓存读取、实际未命中 token、扣费或权重训练的证据。

## 父任务能得到纠错，独立子任务需要什么

隔离用例先给一份实际交付标记需要纠正。新任务的父模型收到 `recheck_guide`，再发起不提供暂定答案的独立调查。子方在一次读取和一次报告中都没有收到上一任务的私有标记、任务编号、回合编号、公开导航检索编号、纠错或策略字段。父方脚本只从核验过的返回摘录提取三个字段，结果均与当前原件一致。没有写入或新审批。这项对照检查实际发送的两份子请求，无法推广到所有提示组合。

## 复现

在不同的干净目录分别使用基线 `ce788be5` 和实现提交 `452857bf`。运行入口使用 Rust 1.97.1，Python 3.12.3，Node 22.22.1。Windows 本机采用独立的 `CARGO_TARGET_DIR`，`CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`，未覆盖线程栈。

1. 两份源码分别执行 `cargo build --locked --offline -j 1 -p agent-tui --bin agent-session`。以下用 `$base` 和 `$binary` 代表两份可执行文件的绝对路径。
2. 分别将 [verification_cycle.rs](../../../scripts/fixtures/verification_cycle.rs) 作为独立临时 Cargo 包的二进制入口。包使用 2024 edition，依赖对应源码的 `agent-compose`、`agent-runtime`、`agent-core`、`agent-workspace`，以及 `anyhow = "1"` 和启用 `rt-multi-thread`、`macros`、`net` 的 Tokio 1.53。用各自的构建产物作为 `$baseFocus` 和 `$focus`。夹具只负责切换任务，不编辑检查点，也不生成模型选择。
3. 在本次交付的脚本目录所属仓库根执行下面的命令，`$fresh` 为全新的临时输出目录。所有模型请求都进入本地响应器。测试命令只在合成项目获准运行注册的单元测试。

```powershell
python -B scripts/guide_result_loopback.py --binary $binary --helper $focus --base $base --output "$fresh/guide-results"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $focus --base $base --base-helper $baseFocus --output "$fresh/order1"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $focus --base $base --base-helper $baseFocus --output "$fresh/order2" --reverse
```

### 实现位置

| 位置 | 负责的行为 |
| --- | --- |
| [actor/project_memory/outcomes.rs](../../../crates/agent-runtime/src/actor/project_memory/outcomes.rs) 和 [guide/usage.rs](../../../crates/agent-runtime/src/actor/project_memory/guide/usage.rs) | 核对父请求消费、原短页、紧接的补读及提交屏障 |
| [actor/project_memory/outcome_check.rs](../../../crates/agent-runtime/src/actor/project_memory/outcome_check.rs) | 绑定真实配方调用、返回内容、证据和提交时仍然有效的原生事实 |
| [guide_outcomes/results.rs](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/results.rs) 和 [guide_outcomes.rs](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes.rs) | 版本摘要、修订检查、分开统计、反例保护和策略选择 |
| [actor/project_memory/results.rs](../../../crates/agent-runtime/src/actor/project_memory/results.rs) 和 [actor/model.rs](../../../crates/agent-runtime/src/actor/model.rs) | 本地评价、来源复核、提示预算和原始选项回退 |
| [guide/controls.rs](../../../crates/agent-runtime/src/actor/project_memory/guide/controls.rs) 和 [guide/management.rs](../../../crates/agent-runtime/src/actor/project_memory/guide/management.rs) | 当前任务的清单、评价候选和暂缓选项 |
| [agent-session.rs](../../../crates/agent-tui/src/bin/agent-session.rs) 和 [command.rs](../../../crates/agent-runtime/src/command.rs) | 操作者专用的查询与评价入口 |
| [回合与恢复](../../../scripts/guide_result_loopback.py) 和 [首包比较](../../../scripts/guide_result_wire_loopback.py) | 实际工具调用、重启、写入、旧版兼容、请求内容及开销核对 |

## 验证记录

主线实现为 `452857bf`。后续提交只改测试与说明。干净检出的 7,367 个验证输入和构建时的副本逐字节一致。最后的脚本与代码快照为 `38f43c31`，包含新增的首包对照和长路径测试，Rust 源码、依赖锁和工作流文件与实现提交一致。摘要清单按路径排序，每行是文件 SHA-256、两个空格、仓库相对路径及换行。范围为 `Cargo.toml`、`Cargo.lock`、`rustfmt.toml`、`crates/`、`scripts/`、`.github/workflows/ci.yml`、`docs/TOOL_INVENTORY.json`、`docs/experiments/terminal-bench-pilot/selection.lock.json` 和 `docs/reviews/core-verification-audit-20261125/zero-ack.ndjson`。可核对的摘要和各组回执总计随 [CONTROL.json](CONTROL.json) 保存。未收录原始会话或任何用户项目内容。

### 本地检查

| 检查 | 结果 |
| --- | --- |
| `cargo test --locked --offline -j 1 -p agent-runtime --lib guide_ -- --test-threads 2` | 22 项通过，含反馈、保留、跟随建议、版本、原生检查聚合与预算回退 |
| `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline --locked -j 1 -- -D warnings` | 通过 |
| `cargo build --workspace --locked --offline -j 1` | 通过 |
| `cargo test --workspace --no-fail-fast --locked --offline -j 1 -- --test-threads 2` | 4,836 项通过，35 项忽略，0 失败。按 167 条未过滤结果统计，另 9 条带过滤条件的子进程结果不重复计算 |
| `python -B -m unittest discover -s <目录> -v` | `scripts/tests` 运行 692 项，跳过 22 项。其余三组分别通过 40、31、29 项。合计 770 项通过，22 项跳过 |
| `python -B scripts/ci_shard_consistency.py` | 覆盖 20 个工作区成员 |
| `python -B scripts/doc_consistency.py` 和提交差异检查 | 文档一致性与所选文件的空白检查通过 |

Python 另三组使用 `scripts/package_endurance_v3/tests`、`scripts/package_endurance_v4/tests` 和 `scripts/billing_endurance`。新增的隔离场景单独走完完整的 54 回合入口，随后再跑长路径单测和正反顺序的首包对照，确认两份首包汇总文件与原测逐字节一致。包含原有本地改动的工作目录还使用单独构建目录执行了 `cargo check --workspace -j 1 --offline --locked`，通过。上述完整 Rust 回归使用只含本次实现的主线输入。

两项既有长程回归也通过。[一万回合的记忆测试](../../../crates/context-simple/src/tests/distill.rs) 在测试专用的轮换阈值下每 50 回合采样，要求回收后常驻条目峰值小于 200、常驻内容字节峰值小于 80,000，早期普通消息退出常驻区，重新提到相关对象时仍可取回最初决策。这些是断言上限，不能解读为生产环境的内存占用。[任务关闭与恢复测试](../../../crates/agent-runtime/tests/autonomous_execution.rs) 依次关闭 131 个任务，中途两次重启恢复，检查新任务没有继承旧任务已用决策数，恢复时热区保留的已完成记录数为 64。两项测试与新反馈策略的有效性分别计算。

### 关联场景与发现的问题

原有 22 组均有成功记录。首轮 19 组通过，另外三组的路径故障和复验如下。 使用 `python -B scripts/<名称>_loopback.py --binary $binary --output <全新目录>`。带附加参数的组如下。

| 选项 | 组 |
| --- | --- |
| `--helper $focus` | `guide_stewardship`、`guide_learning`、`memory_choices` |
| `--adapter $focus` | `agency`、`adaptive_history`、`adaptive`、`pace` |
| `--base` 指定此前的本地摘录基线 | `visible_line_choices`，基线文件 SHA-256 为 `47c9fe7d370cc63d4feecc2c0d3847b965e207b9a1e37fe021b6d36d9227d50c` |
| 无附加参数 | `selection_outcomes`、`decision_paths`、`source_reflection`、`selection_transfer`、`evidence_choices`、`final_opportunity`、`child_selection`、`independent_comparison`、`guide_discovery`、`context_choices`、`save_reply`、`judgment`、`deliberate`、`transfer` |

首次运行的 `decision_paths`、`selection_transfer` 和 `evidence_choices` 出现 `FileNotFoundError`。本机输出路径为 `$fresh/release-loops/<名称中下划线换成连字符>`。报错文件的绝对路径分别长 262、261、262 个字符。使用 Windows 扩展路径能读到原文件，并核对三个目录中的 32、78、5 份检查点。首次仅缩短目录即可通过 `decision_paths`。随后在脚本公共入口统一处理 Windows 路径，保留全部业务断言，在同一层次再加 `-long` 复测，三组分别通过 51、32、37 个场景。另有长路径单测覆盖同样条数下按检查点序号读取撤回结果。运行时存储格式未因这个问题改变。

### 还不能由这些结果推出什么

- 操作者报告属于对一次答复的评价，检查退出只反映特定进程的结果。两者都不能单独证明一条导航本身正确，也不能代表其他任务已经完成。
- 记忆调整目前集中在同一命名会话内的保留任务及可核验导航。没有通用的跨用户策略库，没有自动重写公开记录。长期任务需要考虑保留上限与操作员关闭任务的时点。
- 下一轮独立评估应比较自发选择、错误反馈后的自我纠正、主动拒绝建议、任务真正交付和完整未命中输入。不得从单条提示的字节数推算缓存或费用。
