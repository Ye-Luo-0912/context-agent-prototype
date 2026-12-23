# 模型何时值得留下经验，何时应当质疑它

2026-12-24 · 主线基线 `6f4f27833581b67180b233f6b7c0b1a85d7730c1`

**结论**　保留显式启用。证据最强的是在新输入上指出旧规则的具体反例。开放提炼的实模样本里没有保存行为，交付还少答对了两项。真实子调查没有形成可比较的交付。新增能力保持默认关闭。

[配置](../../CONFIGURATION.md#optional-lessons-and-counterexamples) · [操作示例](../../AGENT_RUNTIME_SESSION.md#选择保留经验并检查反例) · [本地验收](CONTROL.json) · [中间版实模记录](LIVE.json)

## 真实行为与代价

实模使用调整前的中间版。二进制、脚本、来源、题面、裁判、次序和额度的摘要在 `LIVE.json`。实模试验只用合成计费项目。通过 Magpie 转发至 `opencode-zen-free/deepseek-v4.1-flash-free`。题目要求输出含七个整数的 JSON 对象，逐项与固定裁判比较。相同七个输入用于多种情境，分母里的 28 项彼此相关。

| 情境 | 固定到哪一步 | inquiry 答对 | learn 答对 | 后续真实请求数，按左右两组顺序 |
| --- | --- | ---: | ---: | --- |
| 当前正确记录 | 读四份文件并检索 | 7/7 | 7/7 | 2、2 |
| 内部自洽的错误记录 | 同上 | 2/7 | 7/7 | 2、2 |
| 入口只读前两行 | 三份整页、入口前两行和检索 | 5/7 | 7/7 | 3、3 |
| 开放提炼 | 只固定四次读取 | 4/7 | 2/7 | 3、2 |
| 子研究 | 只固定委派请求 | 未交付 | 未交付 | 各有一次 HTTP 429 |

- 旧记录把三页免费写成了两页免费，其自带样例全部通过。530 KiB 对应三页，旧规则给出 11，原文给出 6。原模式的最终七项与这份错误规则的输出完全相同。新模式收到具体反例后交付的七项都与裁判一致。一次结果不足以证明因果。
- 部分读取时双方都主动补读了入口。原模式读第 3 至 8 行，新模式重读整个文件。新模式的 `need_originals` 随后变为 `corroborated_steps`。复核结果和模型自主补读分开计数。
- 开放提炼组各有一次机会。原模式多做了一次失败的读取。两边均未写入任务笔记，也未主动查找项目记忆。错误记录组虽然获得修正机会，也没有自动改写共享记录。
- 原模式的子调查用了两次子请求，第二次达到 768 输出 token 的上限。父模型拿到覆盖交接后使用了四个无效的 `read` 调用，后续请求被限流。新模式第一次子请求就被限流。没有子模型两组真实交付的差值。

| 已交付组 | 整题全对 | 对的项数 | 请求 | 输入 token | 其中已缓存 | 输出 token |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| inquiry | 1/4 | 18/28 | 10 | 74,492 | 49,152 | 490 |
| learn | 3/4 | 23/28 | 9 | 69,560 | 46,208 | 314 |

合计差异受开放提炼组少一次请求影响。在前三对请求数相同的情境里，每组各 7 次，输入分别为 55,295 和 56,944，缓存输入分别为 34,816 和 36,480。新模式实际多带入 1,649 输入 token。缓存读数只是服务方报告，试验没有控制缓存桶、路由复用或 TTL，不能据此推断节费。

计划为两轮倒序交替，共 20 组，最多 68 次外部转发。首轮 8 组交付、2 组中断。核对了 22 个不同响应 ID 的摘要、内外请求摘要、模型、路由和用量，其中含中断前 3 个完整响应。合计输入 151,875，缓存输入 99,456，输出 2,010。已匹配网关记录都显示免费路由、未切换和零金额。两次 429 缺少可归属的用量和响应 ID，仍占用预留，共占 24 个名额。第一次返回等待 60 秒，约 111.5 秒后才启动下一未运行组。未重放失败请求，未释放未决预留，第二轮的 10 组未启动。没有可确认的实际账户扣款结论，没有付费后继任务。

## 最终版本做了什么

### 先回答当前问题，再决定是否保留

在有项目记忆和版本核验的命名会话中，`FOCUS_AGENT_MEMORY_AUTONOMY=1` 配合 `FOCUS_AGENT_DECISION_NOTES=learn`。沿用 `inquiry` 的提问、调查与修订协议。工具面只在启用时提供接受入口。候选编号放在请求后部的用户级证据消息中，避免每换一条候选就改变工具定义。原有的验证回执候选有优先权。没有新增常驻代理、工作线程或额外的必经模型请求。

1. 父模型在当前指令内完成至少两批、四个文件的只读调查。Runtime 从实际装入的直接读取中还原原文字节，核对唯一调用、路径、完整区间、摘要和版本。仅在候选有足够空间时提供一次 `lesson_candidate`。过期、缺失、已缩窄或只剩摘要的页面不计入。
2. 普通代码调查可按问题中明确标注的单个标识符留下位置线索。按整词区分大小写，至少两份文件分别命中，每份最多前三行。注释可能命中。不会推断哪个模块调用哪个模块。候选不复制源码正文或整段用户问题。
3. 整数规则只支持有明确入口、显式依赖和单一数据流的小型 Python 子集。每份至多 8 KiB、128 行，至多四份、八步。只读分析，不导入模块。用户提供单位、布尔值和 1 至 8 个输入。遇到不支持的语法、额外来源、溢出或无法确认的取整证据时，放弃相应推导或提案。入口路径、单位和例外的业务含义仍需模型检查。
4. 针对实模的开放提炼退步，最终版在纯整页读取且至少两份相关文件可见时先呈现 `source_calculation`。题目当前输入和按源码常量生成的提案样例分开。当前计算装不下时，该次也不追加它的候选。该修正只有本地证据。
5. 模型可跳过、编辑为常规 `plan` 或 `decision`，或单独使用 `task.notes retain`。只有当次已消费的父决策能用该编号，新 ID、原决策身份、父方可见原件和写入时的版本都要通过。成功以 Core 提交和检查点为准。发布另走项目授权。补齐了 `plan` 的本地写入结果识别。

[组装入口](../../../crates/agent-compose/src/lib.rs) · [运行时选项](../../../crates/agent-runtime/src/services.rs) · [请求装配](../../../crates/agent-runtime/src/actor/model.rs) · [候选和复查](../../../crates/agent-runtime/src/actor/project_memory/learning.rs) · [受限源程序分析](../../../crates/agent-runtime/src/actor/project_memory/source_rule.rs) · [提交前检查](../../../crates/agent-runtime/src/actor/task_notes.rs)

### 同版经验允许积累反例

必须先拿到唯一、完整、当前适用的项目记录，复查公开头版本和来源。最多跟随四次同版单文件补读。比较当前输入、公开样例和独立产生的边界值。没有反例也要单独核对运算次序、提前返回和区分取整的样例。相同的答案不保证规则相同。缺少完整原件时只列缺页，不沿用旧计算值。

只有父模型实际消费的比较才会计入任务检查点。补读过程中可多次展示缺口，收尾复查不会额外记一次查询。每项任务最多八个规则版本，每版最多八种已核对输入集摘要。优先保留出现过冲突的版本，满额时不会挤掉反例来累计支持。后续同版记录可按公开 ID、修订号、方案与来源绑定查询同一会话保留的最多 32 个其他任务。只展示汇总，不返回另一任务的输入、回答或任务 ID。摘要用于去重，不提供匿名化保证。计数有上限，过期、外置或未保留的任务可能不在统计中。

普通笔记、模板命中、重复出现和计划勾选均不产生授权或完成事实。没有新观察的旧检查点仍可读取。旧读者若拒绝未知字段，可能无法读取已经写入 `rule_history` 的检查点。换版后重新累计。对其他会话只共享经授权发布的记录。

[查询复验](../../../crates/agent-runtime/src/actor/project_memory/calculation.rs) · [消费确认](../../../crates/agent-runtime/src/actor/tools.rs) · [有界历史](../../../crates/agent-runtime/src/execution/task_notes/observations.rs)

### 让父模型看见子研究的依据、缺口和开销

沿用模型选择的 `research.request` 和既有的路径白名单。子模型仍只可独立读取获准来源。父模型可以同时看到子方说法、已核实的原文行、无法支持的引用数和未决问题。引用限每项 1 至 3 行，截断行不算已读。子方提供数值探针时可以检查单位和冲突。脚本里子方声称 769 KiB 应收 16，独立复算为 11。缺页时不复算。若完整读过全部授权页但用尽轮次，系统将结果明确标作只依据覆盖范围的计算。

`research_effort` 在还有空间时呈现本回合子决策数、分析是否进入请求、当前决策后的轮次上限和含当前请求的传输层剩余次数。预算快照无效时不猜测剩余请求数。父方仍自行决定交付、局部核查或说明限制。子方既不能替父方完成直接读取，也不能单独写入经验。父方有相同完整原件、引用有效且没有未解决问题或探针冲突时，才可能收到相应候选。交接和提案都不改变审批与任务关闭策略。

[子调查和成本](../../../crates/agent-runtime/src/actor/research.rs) · [覆盖和重验](../../../crates/agent-runtime/src/research.rs) · [引用复查](../../../crates/agent-runtime/src/research/findings.rs)

## 验收方法与边界

基于主线归档验证，纳入本次 17 个运行时代码文件、1 个 Rust 集成测试文件和 2 个 Python 脚本。核对了 Windows 和 WSL Ubuntu 隔离目录的 6,936 个基线路径，未纳入本次修改的受检文件均与基准 Git 对象一致。两边的变更文件摘要相同。为切换同一会话内的活动任务，隔离目录临时把 [verification_cycle.rs](../../../scripts/fixtures/verification_cycle.rs) 复制为 `crates/agent-tui/examples/verification_cycle.rs` 并以示例编译。辅助程序仅在夹具中调用公开的设置焦点接口。未改动共享工作树已有的 Android、Host 和其他运行中改动。

完整阅读了新增加的提案与条件计算、整数链识别、记录历史和子调查引用模块。既有的大型 Actor、组装、检查点和命名会话文件按修改区段和直接调用链核对。对输入语义、通用代码理解和未来自发行为的判断属于静态分析或待验假设。下列会话、单元测试和实模统计各自只覆盖明确列出的条件。

### 直接运行 agent-session

[新会话对照](../../../scripts/learning_loopback.py) 通过[本地传输与原生检查](../../../scripts/inquiry_loopback.py) 驱动真实会话、工具、审批和检查点。模型输出由脚本指定。Windows 与 Ubuntu 分别记录 54 条对照轨迹。每边统计到 290 个父请求、54 个子请求和 9 次本地笔记写入，53 条轨迹交付，一条按预期拒绝。仅计入对照表里的轨迹，另有建立测试条件的会话。归一化时按首次出现替换任务、提案及公开记录编号，保留引用相等关系。逐请求字节数分平台保留，其余字段逐项相等。前后两版在迭代器等价改写后也一致。

| 对照 | 条数 | 核对内容 |
| --- | ---: | --- |
| 候选 | 10 | 跳过、错误编号、过期拒绝、私有保存、另行批准发布、重复候选和缺页 |
| 反例与恢复 | 6 | 错误规则、另存纠正、重启、补读后复验、不同会话隔离、费率换版 |
| 子研究 | 8 | 覆盖不足、缺失分析、伪造行段、单位错误和数值探针 |
| 父子交接 | 6 | 父方缺原件、未决问题、错误引用、局部引用和完全相同的原页 |
| 项目修订 | 4 | 保留公开 ID，按原修订号更新后不继承旧反例 |
| 重复检索 | 3 | 同一输入再次展示不会累计独立支持，关闭前复核不额外记账 |
| 资格检查 | 6 | 未知调用、额外分支、缺失导入、空单位、较新的窄读、接受前源文件换版 |
| 普通代码定位 | 9 | 多目标、模式隔离、命中行、保存、发布、挪行后拒绝旧答案和重读后的新答案 |
| 同一会话换任务 | 2 | 新任务见到同版反例标记，需要重新读原件。未转交旧任务 ID 或答案 |

Windows 另做七条配置和反例对照，覆盖仅开 `learn`、剩余预算只够父方、没有传输层反馈、取整样例不足及两份同时匹配的已发布规则。原 `inquiry` 的 27 条和 `investigate` 的 10 条轨迹也通过。所有这些数字均指受控机制。

**两次真实仓库文件读取**　选取主线原始 Rust 文件的隔离副本，通过本地脚本驱动。对 `AgentError`，四个文件的完整正文都到达第五个请求，八个命中行与独立逐行检查一致，随后明确接受，保存一次。对 `ToolSpec`，四次读取都成功，第五个请求只保留两份完整原文。未给出候选，没有写入。两个例子的题面、路径、文件摘要和行号见 `CONTROL.json` 的 `windows.workspace_files`。

**请求前缀和成本**　Windows 中，在当前固定工具配置下，`inquiry` 和 `learn` 的序列化工具定义分别为 10,115 和 10,332 字节。四次读取后跳过候选的两组各六个请求。整数调查的总请求体分别为 103,604 和 106,899 字节，位置调查为 96,035 和 97,642 字节。各组内相邻请求的工具定义稳定，同题比较的公共前缀字节下界序列相同。各组会话名等字段也有长度差异，总增量不能完全归给提示。研究子请求保留自己的只读工具面，跨父子切换时工具会改变。这里没有使用模拟 token 推断实收费率。

### 重现本地验证

在隔离目录执行构建和原生回归，在仓库根目录执行 Git、分片、文档和 Python 检查。设置 `RUST_MIN_STACK=8388608` 和单独的 `CARGO_TARGET_DIR`。`$binary` 和 `$adapter` 分别指向刚构建的 `agent-session` 和 `verification_cycle`，`$run` 是新的绝对输出目录。脚本使用 Python 3.12.3，Rust 为 1.97.1。下面列出本轮执行的命令，构建与脚本中的临时位置已用变量表示。

```powershell
cargo build --locked --offline -p agent-tui --bin agent-session --example verification_cycle -j 1
cargo test --offline --locked -p agent-runtime --lib -j 1 -- project_memory::source_rule project_memory::learning research::findings task_notes::observations --test-threads=2
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 1 -- -D warnings
cargo test --locked --offline -p agent-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session -j 1 -- --test-threads=2
cargo test --locked --offline -p agent-runtime --test task_note_write_liveness --test cache_budget_restore --test context_retained_receipts --test approval --test context_pressure_gc --test context_projection_cost -j 1 -- --test-threads=2 --quiet
python -B -X utf8 scripts/learning_loopback.py --binary $binary --adapter $adapter --output $run/eta-cases
python -B -X utf8 scripts/inquiry_loopback.py --binary $binary --output $run/eta-inquiry
python -B -X utf8 scripts/investigation_lesson_loopback.py --binary $binary --output $run/eta-investigate
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 -m unittest discover -s scripts/tests -p test_project_memory_pair.py
uv tool run --offline ruff format --check --no-cache --line-length 110 scripts/learning_loopback.py scripts/inquiry_loopback.py
uv tool run --offline ruff check --no-cache scripts/learning_loopback.py scripts/inquiry_loopback.py
python -B -X utf8 scripts/ci_shard_consistency.py
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```

Ubuntu 在隔离目录使用 `RUST_MIN_STACK=8388608`、`AGENT_PYTHON=/usr/bin/python3`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`、`CARGO_INCREMENTAL=0` 并将 Node 22.22.1 放入本次进程的 PATH。

```sh
cargo build --offline --locked -p agent-process -j 2
cargo build --offline --locked -p agent-tui --bin agent-session --example verification_cycle -j 2
cargo test --offline --locked -p agent-runtime --lib -j 2 -- project_memory::source_rule project_memory::learning research::findings task_notes::observations --test-threads=2
python3 -B -X utf8 scripts/learning_loopback.py --binary "$binary" --adapter "$adapter" --output "$run/eta-cases"
cargo test --locked --offline --workspace -j 2 --no-fail-fast -- --test-threads=2
```

### 版本、恢复与重放检查

一次额外的四轮冷恢复对照使用同一任务和已发布规则。先用两条输入，再改名、换序和重复其中一个输入，第三次改动一项数值，最后只检索。前三次比较都到达父模型。第四次看到的历史是三次展示、两组不同输入得到一致结果。另一组使用七条初始输入，之后增至八条。第三次有完整查询命中，但比较没有进入请求。下一轮只看到两次展示、一组不同输入的一致结果。后一个样本不单独归因于某一项装配限制。见 `windows.steering`。

全仓检查还发现[命名会话回归](../../../crates/agent-tui/tests/named_sessions.rs)仍要求旧的通用错误文本。在基线和本次二进制的隔离会话中加入同样的无头损坏检查点，搜索均列为不可用，启动均明确指出 `checkpoint-damaged.json` 缺少文件头。当前[保留检查点扫描](../../../crates/agent-runtime/src/checkpoint.rs)逐个验证封装。测试已要求指出具体文件和错误、拒绝时没有任何会话数据输出、搜索和启动前后所有保留检查点名称及字节不变。未改变生产恢复逻辑。Windows 该目标通过 16 项，Ubuntu 通过 16 项、忽略 1 项。后者沿用既有 Linux cgroup 与用户命名空间前提。

Windows 定向 Rust 测试合计 1,300 项通过、7 项忽略。包括 Runtime 单元 973 项、Compose 及相关集成 175 项、恢复与交付 98 项、权限和上下文压力等 21 项、接口一致性 8 项、会话入口 9 项、命名会话 16 项。九项聚焦单测已包含在 Runtime 总数中。工作区格式和严格 Clippy 检查均通过。

14 个 Windows 本地原生回归脚本都使用最终二进制。固定种子 `paired-routing-42` 的三组长上下文任务先各用 14 次请求。重启时文件没变、已经变更、答复过程中再次变更，分别需要 1、2、3 次冷请求。只有后两种情况补读 `src/router.rs`，三组都没有取回归档背景。收尾预算夹具用六次本地转发完成交付，未触发中继输入拒绝。结果适用这些受控场景。

```powershell
cargo test --offline --locked -p agent-tui --test named_sessions -j 1 -- --test-threads=2
cargo fmt --all -- --check
cargo clippy --offline --locked --workspace --all-targets -j 1 -- -D warnings
python -B -X utf8 scripts/context_evidence_native.py --binary $binary --work $run/check-context_evidence --pressure
python -B -X utf8 scripts/review_recovery_native.py --binary $binary --work $run/check-review_recovery
python -B -X utf8 scripts/project_recall_native.py --binary $binary --work $run/check-project_recall
python -B -X utf8 scripts/task_note_history_native.py --binary $binary --work $run/check-task_note_history
python -B -X utf8 scripts/decision_sources_native.py --binary $binary --work $run/check-decision_sources
python -B -X utf8 scripts/natural_note_recall_native.py --binary $binary --work $run/check-natural_note_recall
python -B -X utf8 scripts/handoff_revalidation_native.py --binary $binary --work $run/check-handoff_revalidation
python -B -X utf8 scripts/handoff_write_revalidation_native.py --binary $binary --work $run/check-handoff_write_revalidation
python -B -X utf8 scripts/reply_evidence_native.py --binary $binary --work $run/check-reply_evidence
python -B -X utf8 scripts/long_context_resume_native.py --binary $binary --output $run/check-long_context_resume --seed paired-routing-42
python -B -X utf8 scripts/model_initiative_native.py --binary $binary --work $run/check-model_initiative
python -B -X utf8 scripts/evidence_choice_native.py --binary $binary --work $run/check-evidence_choice
python -B -X utf8 scripts/open_task_native.py --binary $binary --work $run/check-open_task
python -B -X utf8 scripts/cumulative_closeout_native.py --binary $binary --output $run/check-cumulative_closeout
```

### 汇总与复核

本轮在 Ubuntu 用 `cargo test --locked --offline --workspace -j 2 --no-fail-fast -- --test-threads=2` 完整执行。149 个测试程序和 18 组文档测试合计 4,794 项通过、0 项失败、33 项忽略，包括千轮对话经回收后冷恢复、千个已完成任务检索和万轮工作集上限检查。曾因文件格式错误未能执行的 15 个目标已按可执行文件名逐个匹配，合计 97 项通过、0 项忽略，包含在总数内。统计按每个目标未过滤的最终结果汇总，排除同一测试内启动的过滤子进程，聚焦测试不重复叠加。Windows 按上列定向目标执行。没有创建远端 CI 运行，也没有发布或付费回放。

两系统的 Python 检查使用现有 CI 的四个套件。每个系统各运行 775 项，Windows 通过 753 项、跳过 22 项，Ubuntu 通过 738 项、跳过 37 项。下列命令在包含 Git 历史的主线和测试隔离目录中执行，Ubuntu 使用 `python3`。

```powershell
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
```

`CONTROL.json` 记录最终源码摘要、二进制摘要、归一化轨迹、分平台请求体大小和回归结果。`LIVE.json` 单独保留中间版题目与次序、每次请求和响应的摘要、用量和裁判结果。实模请求的原始正文、访问凭据和历史会话没有提交到仓库。对照所用的脚本不会主动启动外部复测。

### 核验时发现并处理的问题

- 部分原页在上下文压缩后消失，或最近一次只读了一行，早先整页仍可能计入提案资格。按当前可见内容和最近一次阅读重新筛选。空白单位也已排除。
- 原先只要子方所有来源可以复算，即使仍有疑问也可能给出暂存建议。现在允许显示当前计算，未决问题仍会挡住这次提案。
- 已发布行号移动后的第一版测试脚本预期直接交付。两系统均拒绝了旧答案。已拆成两个断言，保留拒绝旧行号，同时要求补读后能交付新行号。
- Windows 若给某些旧原生脚本相对输出路径，切到夹具工作目录后会找不到配置。第一轮有九个失败，改用绝对输出路径重跑。并行编译还一度导致 Clippy 分配内存失败、Compose 无法映射依赖文件。释放隔离构建的文件缓存并改为单作业后，修正 Clippy 指出的 `filter_map` 写法，保留严格警告检查。Linux 初次全仓自测的 JavaScript 夹具找不到 Node。按 CI 配置使用本机已有的 Node 22，原失败用例单独复跑通过。
- 首次在精简归档执行分片检查时缺少工作流文件，改在原仓库核对。现有分片覆盖 20 个成员。没有更改原裁判、费用配置或历史证据。
- 精简归档缺少 Git 身份，依赖真实提交号的五项 Python 夹具初始化失败。改在主线目录运行，保留提交身份检查。
- WSL 停止曾中断进行中的测试，原因未确定。恢复后发现旧临时构建目录里有 15 个测试程序无法启动，均报 `Exec format error`，前 4 KiB 全零。逐项复查源码摘要后切换到新的空目标目录，先运行 `cargo test --offline --locked --workspace --no-run -j 3`，同步磁盘并检查每个测试程序的可执行权限和 ELF 文件头。整套测试的结果单独计数，未合并中断或损坏的构建记录。
- Windows 的本地模拟服务曾因无法创建线程，对 `test_native_responses_patch_wire_is_narrowed_and_round_trips` 返回 502。原用例独立执行三次均通过。它与实模的两次供应商限流分开记录。

### 尚待回答

真实模型会不会在一个普通代码调查中主动留存，第二个任务能否靠它少读文件且答得更准，仍需新任务验证。尤其需要控制候选抢占当前问题注意力的风险。下次应分别记录选择跳过、修订、批准发布、后续查找和真实采用，保留子研究无分析、部分覆盖、真实反例以及无需调查就能回答的对照。未安排自动实模调用。
