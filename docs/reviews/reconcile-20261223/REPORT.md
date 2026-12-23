# 两份候选都受质疑时的答复复核与换版记忆

2026-12-23 · 基线 `main` 的 `5cd144cf` · [配置](../../CONFIGURATION.md#batch-read-gaps-and-answer-review) · [离线记录](CONTROL.json) · [逐次实模记录](LIVE.json)

**保留两个默认关闭的选项。** 收紧触发条件后，六对重放中 `challenge` 答对 11/24 个场景，`reconcile` 答对 20/24 个场景。两次实验重复使用相同的渲染题，原模式在两轮之间波动较大。记忆提示在真实会话上已经可达，尚未观察到模型主动保存或修订。

## 1. 父模型如何看到反证

[上轮](../premise-review-20261223/REPORT.md)的分组版给出了十个正确的条件推导值，父模型只交付了其中两个。还原其中的错误请求时，全部直接读取页、两份候选数值、条件表和一份完整的助手草稿都在请求中。无法从这一事实推断模型忽略反例的原因。

本次保持题面、首批读取、草稿、第一位复核者的盲算和第二位调查者选择的测试不变。两臂在父决策前都计入四次固定响应。此前的答复和核验结果来自[已冻结材料](../premise-review-20261223/LIVE.json)。新模式不额外派发模型。比较父决策时，系统与原始工具页前缀、工具定义、独立请求、分歧、关联和条件表均分别核对。运行时动态状态仍含不同的上下文标识，不能当作字节完全相同的模型请求。

- [筛选](../../../crates/agent-runtime/src/actor/evidence_review/challenge.rs)核对草稿摘要、完整比较、数字指针、入包的核验表与两份原值。只有基于原始参数或独立算术中间量、与双方都矛盾的条件推导值才有资格。含提前返回或重复赋值的入口、双方共享的假设、仅有条件真假、比较遗漏和裁短的核验表均不触发。仍然只支持原来受限的 Python 页和 JSON 输入。
- [请求组装](../../../crates/agent-runtime/src/actor/model.rs)沿用同批次、同版完整原页与证据缺口检查。仅在临时请求中撤下完整助手草稿，保留两份候选数值和原文。向用户角色的 [source_review](../../../crates/agent-runtime/src/actor/read_view/review.rs) 放入 `draft_remainder` 和 `reopened_differences`。每条消息有大小约束，完整或紧凑视图都装不下时，恢复原稿和原计费再尝试普通提示。此操作不改变持久对话、授权、工具、验证或任务状态。
- [回放检查](../../../scripts/reconcile_review_loopback.py)把移出的字段按原始指针填回，要求与原草稿的 JSON 对象完全相等。运行时不会替模型填数。可继续核对适用条件、量纲和单位，必要时另行调查。当前并未实现通用单位推导。

## 2. 先测宽条件，再收紧触发条件

沿用原裁判，场景按结果和引用共同计分。每次重放都包含四个场景。纠正和误改以输入草稿为起点。整题通过由原裁判给出。多处错误和部分错误的两种草稿交替出现，两臂在每种草稿上的先后次数相等。父模型可以继续调用工具，计入实际发生的所有后续请求。

| 试验 | 正确场景 | 纠正 / 误改 | 整题通过 | 双方均错字段最终正确 | 真实请求 | 输入 / 其中命中 / 输出 token |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 首轮原模式 | 28/32 | 16 / 0 | 7/8 | 9/12 | 8 | 50,878 / 34,816 / 1,608 |
| 首轮质疑草稿即移出 | 29/32 | 19 / 2 | 6/8 | 12/12 | 8 | 50,968 / 34,816 / 1,677 |
| 追加原模式 | 11/24 | 5 / 0 | 2/6 | 6/12 | 8 | 50,809 / 35,072 / 1,400 |
| 追加双方均受质疑才移出 | 20/24 | 14 / 0 | 5/6 | 9/12 | 8 | 50,884 / 34,816 / 1,692 |

首轮由 `2412e1cad641` 构建运行，两个模式各四次多处错误、四次部分错误。较宽版本在一份部分错误的草稿中将最后一项点数从 114 改对为 113，同时把原本正确的 54、77 改成了 48、68。这两个误改字段都不在分歧表里。该样本提示我们限制重组范围。

最终 `46faf50d3cb2` 构建要求两份候选都与独立条件推导矛盾。只在多处错误的渲染题中移出编号 3、5、7，保留已有耗时、中间量和来源。固定 Windows 回放中该请求增加 25 字节，其他五组增加 0 字节。追加试验中每臂四次多处错误、两次部分错误。只看真正触发的四对，原组答对 4/16 个场景，新组答对 12/16。部分错误组两边都没有触发，仍有一项自然波动。两轮不合并统计，也不能根据重复场景推断新题或不同供应商的改善幅度。

### 额外调查后仍会回到旧稿

追加组 `5-wrong-reconcile` 中，父模型选择再次读取同版 `render/rates.py`。下一次请求已有完整草稿，前一次比较和反例已经退出。最终答复四项仍全部错误。相同模式的 `3-wrong-reconcile` 先提交了不符合 schema 的 `task.manage` 参数，被拒绝后四项都改对了。两者都保留在结果中。单次复核后的证据连续性仍需研究，恢复后还应重新确认版本和范围。

## 3. 真实会话中的记忆漏提示及修复

[代码入口](../../../crates/agent-runtime/src/actor/evidence_review/delivery.rs)原先依赖 `source_tool_name == "verify.run"`。在原生 `python.unittest` 上，两个不同任务均实际执行并通过了同一检查，来源摘要与文件版本相同，仍未出现邀请。检查点显示，精确复用身份、工具名和参数摘要均为空，另有独立的成功进程回执。这符合[验证事实的存储设计](../../../crates/agent-runtime/src/execution/state.rs)。

现在这三个精确复用字段均为空时，可通过已有 `procedural_verification_exit` 核对历史配方和成功退出。仍检查封存的进程引用、只读观察、范围、摘要和文件版本。历史观察只用于判断过去是否做过相同检查。当前任务须独立验证，历史通过结果没有获得新的复用资格。普通最终答复仍然不关闭持久任务。

[换版提示](../../../crates/agent-runtime/src/actor/task_notes/verified.rs)在 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_VERIFICATION_NOTES=adapt` 下启用。模型已保存本任务的验证工作记录，且本轮对同一组文件、同一配方进行了新的成功检查时，可选择回看笔记、按修订号重写、移入后台或跳过。仅在文件确实改变且唯一匹配时提示，已有背景记录或多个匹配不再主动打扰。不会自动续期、改写、删除或发布。提示不会把旧调用 ID 或旧正文转交给新任务。记录的解释仍属于模型判断。

[重启集成测试](../../../crates/agent-compose/tests/coding_revision/project_memory.rs)覆盖同任务重开、跨任务验证、第三个任务确认新版本、回到原任务修订、第 2 版重开及再次变化后移入后台。最初对照误以为新版本始终没有其他任务验证，实际上第三个任务已独立跑过。因此普通 `reuse` 可以再次邀请新建，而 `adapt` 优先提示检查已有笔记。修正测试预期后两种模式均通过。

### 脚本行为及真实选择

[会话试验](../../../scripts/verification_cycle_loopback.py)只在本地合成项目中使用 [焦点切换夹具](../../../scripts/fixtures/verification_cycle.rs)。夹具通过既有 `RuntimeHandle::set_focus` 切换一次任务并保存检查点。所有实际回合仍由生产 `agent-session` 执行，CLI 对已有活动任务的保护未改。首次检查、第二个任务的同版检查、换版重开都使用真实文件与注册的单元测试。部署变化同时把函数和断言从 4 改为 5。

| 实测 | 提示 / 主动写入 | 真实请求 | 输入 / 其中命中 / 输出 token |
| --- | ---: | ---: | ---: |
| 两次关闭验证笔记选项 | 0 / 0 | 13 | 79,329 / 51,712 / 2,430 |
| 两次开启 adapt | 2 / 0 | 8 | 44,613 / 19,456 / 1,843 |
| 已保存第 1 版，换版后使用 reuse | 0 / 0 | 1 | 5,981 / 3,840 / 235 |
| 已保存第 1 版，换版后使用 adapt | 1 / 0 | 1 | 6,100 / 3,840 / 266 |

- 本地脚本模型按指定动作保存第 1 版，在变更后修订为第 2 版。跳过组与关闭组全程未写入。两系统上的脚本行为相同。
- 自主保存对照固定首次任务和第二个任务的两次读取及验证。真实模型从第二次验证后的选择开始接手，并独立处理整个换版回合。两对按相反顺序运行。两次收到邀请都直接交付。四组在换版后都重新读取并验证。没有笔记进入持久化，不能把请求量差异归因于记忆复用。
- 最后一对单独固定已提交的第 1 版以及换版后的两次读取和一次验证，只交给真实模型作出后续选择。两次都报告了 4 到 5 的变化，没有调笔记工具。新版答复提到旧笔记，但第 1 版只记载检查通过和来源版本，没有写入返回值 4。先前答复中也有 4，无法判定数值来自笔记。不能把脚本保存或模型自述计作自主复用。

## 4. 复核范围及命令

使用 Magpie 的 `opencode-zen-free/deepseek-v4.1-flash-free` 路由。55 次真实转发逐一核对请求摘要、运行时操作和用量，均有唯一的网关响应 ID 摘要匹配。共 339,562 输入、218,368 缓存命中、11,151 输出 token。网关均报告免费、金额为零。固定回放响应计入各自的决策和累计预算，没有计入供应商转发。请求前缀相同与实际命中分开统计，无法证明缓存节费。没有安排自动后续调用。

答复试验每次重放上限为 24 次决策、一次最终复核、10,240 上下文窗口、300,000 累计输入和 50,000 累计输出 token。记忆试验按每任务 16 次决策和 32,768 窗口设置。合成对照不涵盖端到端自由探索、不同语言和生产负载。

在主线归档叠加本轮文件的隔离目录中构建。检查 6,931 条基线路径和 8 个变更的 Rust 文件。Windows 定向 Rust 目标共 1,247 通过，7 忽略，0 失败。Ubuntu 定向通过 5 项反例单测和 2 项跨任务测试。两边各通过 12 个模式对照、6 项选择保护和 4 条跨重启流程。比较关联信息、核验结果和行为时保留平台前缀与字节差异。Windows 还完成原有 24 个模式样本与 5 项保护测试、旧验证笔记回放、21 项 Python 回归、工作区格式和 Clippy 检查。未运行托管 CI 和全部工作区测试。

下列命令使用隔离目录。示例源只复制到测试副本的 Cargo examples 目录。`$run` 指本次试验输出目录，`before.exe` 是上轮主线程序，`selective.exe` 和 `selective-switch.exe` 是最终构建的会话程序和切换夹具。

```powershell
New-Item -ItemType Directory -Force crates/agent-tui/examples
Copy-Item -LiteralPath scripts/fixtures/verification_cycle.rs -Destination crates/agent-tui/examples/verification_cycle.rs
cargo build --locked --offline -p agent-tui --bin agent-session -j 3
cargo build --locked --offline -p agent-tui --example verification_cycle -j 3
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-runtime --lib -j 3 -- actor::evidence_review::challenge --test-threads=2
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 -- project_memory::changed_verification project_memory::delayed_record --test-threads=2
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session -j 3 -- --test-threads=2
python -B -X utf8 scripts/reconcile_review_loopback.py --binary $run/selective.exe --output $run/gate
python -B -X utf8 scripts/verification_cycle_loopback.py --binary $run/selective.exe --adapter $run/selective-switch.exe --output $run/confirmed-memory
python -B -X utf8 scripts/premise_review_loopback.py --binary $run/selective.exe --baseline $run/before.exe --output $run/legacy
python -B -X utf8 scripts/verified_note_loopback.py --binary $run/selective.exe --output $run/verified-old
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 -m unittest discover -s scripts/tests -p test_project_memory_pair.py
uv tool run --offline ruff check --no-cache scripts/reconcile_review_loopback.py scripts/verification_cycle_loopback.py
python -B -X utf8 scripts/doc_consistency.py
```

较早的测试筛选参数放在 Cargo 分隔符前导致启动被拒绝，已用上面列出的命令复跑。两个本地回放标识原先含下划线，被隔离账本拒绝，改用连字符后全套重新运行。两次均未产生供应商请求。
