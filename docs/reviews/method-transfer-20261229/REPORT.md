# 模型怎样整理经验，并判断另一道题能否采用同一做法

2026-12-29 · [运行时改动](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/3c646363caa7e7bac6ec82269fea41e22fb2bd8b) · [原生回归和成本脚本](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/33f2d327069b8a95196a07d913a579fe5b47b93e) · [使用方法](../../AGENT_RUNTIME_SESSION.md#按问题范围整理方法并尝试跨题复用)

有时模型已经知道要读哪些文件，却反复搜索。有时它以为熟悉一段代码，恰好漏掉了改变结果的调用方。让模型管理这种经验，需要知道什么情况下可以参考旧方法，遇到什么证据应该放弃它，以及维护这条经验到底花了多少。

本轮允许模型把一条工作方法拆成多个适用范围，暂存重复项，在有相同证据支持的其他问题上试用不同的调查顺序。模型仍可选择原件、搜索或有必要的独立复核。所有实际修改都沿用原任务的清单、一次性候选、Core 提交和检查点流程。默认关闭，只适用于当前命名会话保留的任务。

## 先看六道新题的成本

对同一个全新合成项目，原件中有正常分派、周末分派和三件货物的总价。三组先各自建立相同导航、一次错误答复和纠错记录，再回答两道对照题。每道对照题都有两个独立任务，一个先搜再批读，一个直接批读，两者都得到操作者的有效评价。之后测试另外六个问题。四题明确给出文件位置，一题不知道入口，一题明确要求追查调用方。

| 脚本选择 | 六题请求 | 六题工具调用 | 六题请求字节 | 全程请求 | 全程请求字节 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 只保留反馈，已知位置就读 | 20 | 14 | 388,814 | 43 | 825,734 |
| 仅同题复用，新题逐一搜索 | 24 | 18 | 476,191 | 52 | 1,016,584 |
| 跨题试用，按需要搜索 | 20 | 14 | 396,481 | 48 | 937,201 |

[完整成本记录](COST.json)包含准备阶段、对照、建档、后续读取和复核。每个顺序使用 40 回合、143 次请求。正序与逆序输出的各组计数、单包大小、字段范围及答复检查一致。脚本从模型实际收到的带行号正文中提取分派值、计算总价，核对三个字段。三组共 18 份新题答复，全部满足预设检查。发现入口的脚本还要求搜索结果中确实出现了两个待查文件。

相对逐题搜索，跨题试用在六次调查中少发 4 次请求、79,710 字节。全程少发 79,383 字节。相对可以直接按入口取证的对照，全程多了 5 次请求、111,467 字节。后者说明准确知道入口时，先读原件可能更经济。这个实验固定了选择规则，不能预测真实模型的选择分布、正确率或实际费用。

## 方法由谁整理

[整理与兼容性记录](SCOPE.json)包含 47 个原生回合、152 次本地请求。案例均通过命名会话在进程间切换，只在有当前候选的原任务里写入。

- **拆分。** 模型可以将聚焦名称和精确字段集合组合成至多三组。示例使用 `BreakwaterCost`，只问 `total` 时合读。同时问 `base`、`weekend`、`total` 时可以查调用方。字段顺序不影响匹配。只问其余某一个名称时不触发。分组要求来自原纠错问题和当时完整可见的原件，无法对失败检查偷偷改用另一种阅读方法。
- **保留反例。** 给第一组加入一次纠错，再改第二组。第一组仍显示反例，新组没有历史支持。只改措辞或顺序不能消掉反例。开启或关闭跨题试用不会抹掉原检查的结果，重新开启后也不能把旧对照当成新试用的支持。
- **合并与暂存。** 当只有一个等价的可见修订且没有冲突或未解决的反例时，原任务能用 `merge_method` 暂存本地重复项并保留对该修订的引用。这个操作保留两份来源，各自仍由原作者管理。另一份方法退役后，暂存项没有自动复活。重新核实后才恢复。原任务也能单独暂停一条方法，或按原规则忘记自身的活动贡献。
- **重新核实。** 列出之后改变源文件、使用旧候选、在暂停中尝试改写、撤回原反馈后要求恢复，均未得到新的有效写入。重新启用只核实原依据、发布、版本和适用的检查配置。实际执行测试仍需按既有流程授权。
- **恢复。** 兼容端能继续使用旧的无分组方法。写入分组后，上一个版本的读取端拒绝了新检查点。再用新版打开时，分组仍然生效。

每个任务仍最多保留八条交付记录，聚合只看自身和至多 32 个其他任务。分组不创建独立任务、调度器或共享知识库。模型写下的原则与反例属于原任务的私有判断。其他任务得到的是本次指令已有的名称、检查类型和计数。

## 从同题对照到跨题试用

[策略回归](TRANSFER.json)覆盖 91 个回合、320 次请求，包括两次子方请求。将“原检查有支持”和“跨题试用有支持”分开统计。两个层次可能同时处于不同状态。

1. 模型在一组 `trace_uses` 上明确选择 `try_related`。每道对照需要同一个问题、同一发布和输入、同版完整原件、相同范围与可比的收尾过程。只有确实减少决策、批次和调用且两边都获肯定的对照才参与跨题判断。至少要有两道文字不同的问题、四个独立任务。
2. 新问题引用的名称集合必须完全匹配。先出现 `candidate`。模型要判断当前目的是否相同，有没有例外，是否需要查调用方。若先读，再按当前实际看到的版本、页面和缺口决定下一步。仅凭词语相似、历史评分或模型自己的判断，不能把这道题当成原来的同题。
3. 两个新的独立任务分别针对不同问题直接读取相同原件，少用决策并获得肯定，才进入 `supported`。如果两个新问题都实际选择搜索并得到肯定，直接读取又缺乏相应支持，之后继续提示搜索。跨题答复不反过来生成同题对照。
4. 在一条故意出错的路径上，前三个直接读取的答复各答对三个字段，第四个漏了例外，只答对两个。操作者纠错后暂停这组的跨题建议。随后搜索并回到原件核实，三个字段重新正确。未被采用的原搜索检查没有因此背上一条失败记录。
5. 撤回关键评价会让对照失效。重新评价后，使用新的对照身份，早先跨题试用的好评不会转入新对照。多问一个原件中缺失的字段时，实际给出 `check_gap`。修改文件后，旧建议停止出现。

## 直接补查和独立复核

首次批读后发现的明显缺口优先。预算紧到只够读一次再回答时，不登记未获资助的试用。只多一次检查时显示 `last_check`。余量充足、相关性仍在试用时，可选择 `weigh_transfer`，从已知页面回答或查找实际使用位置。这三种脚本路径都没有自动启动子任务。

另一次试验中，先前的跨题直接读取发生错误。当前问题仍有实质分歧，且工具、路径和父子双方的预算都允许独立复核。子方没有看到父方预拟答案。子方引用了真实原文却给出一个错误结论，父方核对后保留了三个正确字段。该次委派没有计入直接读取的节省。这里也使用了固定的模型动作。

## 反序试验暴露的问题

- **对照先后顺序。** 初版把有评价的两次直接读取也算入连续闲置。先搜两次再读两次时，正常的同题复用会停掉。现在只将已组成有效对照的直接路径排除在闲置判断之外。完全反过来，如果两次直接读取先发生，普通新题仍暂停。只有显式允许跨题试用、另一任务重问唯一一条已获肯定的直接读原题时，才提供一次 `compare_only` 机会。
- **支持之后仍可拒绝。** 初版在新问题得到支持后，读取原件的下一轮失去直接搜索工具。修复后保留一次有预算的追查机会。实际收到的第二个请求从 23,004 变为 23,890 字节，增加 886 字节，第三个请求仍为 22,522 字节。单独脚本先读两份原件再搜索，核对这次搜索没有被算作省掉的调用。

[请求和工具清单对照](WIRE.json)还保留了两种顺序的普通入口对照，每种 48 次请求。没有触发新方法管理时，两版的三个匹配首包分别为 16,410、16,413、16,413 字节。只加入纠错时第二个增加 137 字节，撤回后恢复。这是本地请求前缀条件，不能据此推算供应商的缓存命中。

旧的八次重复试验还测出一个开销。与 `417114e3` 的同题对照记录相比，只保留反馈组的请求长度逐项相同。使用方法的两组分别只在建档和复核的第二次请求增加 746 和 768 字节，合计各增加 1,514 字节。这两次都是列出之后允许管理的决策。八次重复调查本身的请求长度和调用次数均未改变。

## 实模证据边界

开工时只读核对了指定免费路线过去 24 小时的状态。三条正式请求为 429，唯一能按响应编号核账的成功记录是较早的短问题，未能证明连续带工具请求可用。本轮没有新外发，没有接续或重放未结算请求，未切换到付费路线。本地行为验证不能替代真实模型的自主迁移、拒绝、有害经验识别和完整费用测量。

## 实现位置与复现

| 入口 | 复核内容 |
| --- | --- |
| [方法契约](../../../crates/agent-contracts/src/task_notes.rs) 与 [持久事件](../../../crates/agent-contracts/src/event.rs) | 字段互斥、原因和结构修订身份 |
| [范围与暂存](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/methods/organization.rs) | 规范化字段集合、分组延续、重新核实、等价目标选择 |
| [当前观察](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/methods.rs)、[精确配对](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/value.rs) 与 [跨题判断](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/related.rs) | 匹配版本和范围、排除重复证据、区分原方法与迁移成绩 |
| [作者清单](../../../crates/agent-runtime/src/actor/project_memory/guide/methods.rs)、[候选检查](../../../crates/agent-runtime/src/actor/project_memory/guide/controls.rs) 与 [写入](../../../crates/agent-runtime/src/actor/task_notes.rs) | 清单消费、写入前核对、检查点与回执 |
| [首次提示](../../../crates/agent-runtime/src/actor/project_memory/methods.rs) 与 [取证后的选择](../../../crates/agent-runtime/src/actor/project_memory/pace/effort.rs) | 原件、搜索、预算和独立复核 |
| [定向单元测试](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/method_tests/scope_tests.rs) | 无效证据、反例保留、权限变更和恢复 |

新增模块与修改的调用路径按源码和实际回执复核。现有大型模块按关联函数和差异读取。全工作区测试覆盖范围更广。

本地使用 Windows、Rust 1.97.1、Python 3.12.3 和 Node 22.22.1。设置 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`，复用已有的临时 Cargo 缓存。保持单个 Rust 编译作业。每次原生测试使用新的输出目录。

```powershell
cargo fmt --all -- --check
cargo test --offline --locked -j 1 -p agent-contracts --lib task_notes:: -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib guide_ -- --test-threads 2
cargo clippy --workspace --all-targets --offline --locked -j 1 -- -D warnings
cargo check -p agent-host --all-targets --locked --offline -j 1
cargo build --workspace --locked --offline -j 1
cargo test --workspace --no-fail-fast --locked --offline -j 1 -- --test-threads 2
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
python -B scripts/ci_shard_consistency.py
python -B scripts/doc_consistency.py
```

`$binary`、`$helper` 为当前 `agent-session` 和同版[测试辅助程序](../../../scripts/fixtures/verification_cycle.rs)，构建方法沿用[上次约定](../working-methods-20261229/REPORT.md#怎样复跑)。`$base` 和 `$baseHelper` 来自 `417114e3`，`$prior` 来自 `153f554f`，`$legacy` 来自 `f5588910`。以下命令均走本地回环。每次使用未用过的 `$fresh`。

```powershell
python -B scripts/method_scope_loopback.py --binary $binary --helper $helper --base $base --output "$fresh/scope"
python -B scripts/method_transfer_loopback.py --binary $binary --helper $helper --output "$fresh/transfer"
python -B scripts/method_transfer_cost_loopback.py --binary $binary --helper $helper --output "$fresh/forward"
python -B scripts/method_transfer_cost_loopback.py --binary $binary --helper $helper --output "$fresh/reverse" --reverse
python -B scripts/method_value_loopback.py --binary $binary --helper $helper --base $prior --output "$fresh/value"
python -B scripts/working_method_loopback.py --binary $binary --helper $helper --base $legacy --output "$fresh/practices"
python -B scripts/method_cost_loopback.py --binary $binary --helper $helper --output "$fresh/old-cost"
python -B scripts/method_choice_trial.py --binary $binary --helper $helper --output "$fresh/old-choice"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $helper --base $base --base-helper $baseHelper --output "$fresh/wire"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $helper --base $base --base-helper $baseHelper --output "$fresh/wire-reverse" --reverse
```

[验证矩阵](CHECKS.json)保存具体版本、测试结果和脚本摘要。原生脚本共有 27 次常规调用，除两次请求前缀比较外，其他 25 组使用[既有参数约定](../working-methods-20261229/REPORT.md#怎样复跑)。从提交独立取出的 7,393 个输入与构建输入逐文件匹配。另在带有原有 60 份未提交改动的工作区执行 `cargo check --workspace --locked --offline -j 1` 通过，这些改动没有进入提交。

## Windows 并发清理复核

第一次运行上述完整 Rust 命令时，`agent-process` 的 `windows_tree_cleanup::concurrent_recovery_keeps_the_existing_helper_deadline` 有一次失败。四组并发清理之一在约 32 毫秒时返回 `Unconfirmed`，根进程当时尚未确认退出，底层显示 `os error 5`。保留了未确认结果。这个错误发生在退出确认之前，不能由日志推断清理已经完成或是超时所致。

使用同一个测试程序和 `--test-threads 2 --nocapture` 连续运行完整的四项检查 24 次，全部通过。96 个并发清理计时为 56–99 毫秒。另行执行 `cargo test -p agent-process --test windows_tree_cleanup --offline --locked -j 1 -- --test-threads 2 --nocapture` 也通过了全部 4 项。检查了对应进程树和已持有句柄的退出判断，本轮未改动 `agent-process`。首次错误的确切原因尚未确认，未调整断言、身份验证、退出确认规则或时限。

## 验证结果

保留首次失败结果后，在同一源码上使用原命令完整复跑。Windows 本地 Rust 工作区复跑共 4,877 项通过、35 项忽略、0 项失败。按 167 份完整结果统计，排除 9 份过滤后的嵌套汇总。四组 Python 共 770 项通过，22 项因 Linux、Harbor SDK、符号链接或可选服务条件跳过。契约定向 11 项与运行时定向 60 项均通过。格式、Clippy、构建、分片检查和 27 组常规原生回归均通过。

三组新增回环按每个顺序合计 178 回合、615 次请求。整理和迁移回归分别重跑，汇总文件逐字节相同。成本对照按相反顺序复跑，每组记录相同。另跑过 128 回合的原有方法检查、54 回合的价值与撤回检查，以及原有的成本与选择预演。各项有重叠，不跨套件累加测试数。以上均为本地验证。

## 还有哪些不确定性

精确字段集合能排除一部分误用，但同一组字段也可能代表不同目的。脚本证明模型有选择和改正的机会，尚未验证真实模型能否自行识别这种变化。下一轮需要在可核账的环境中用全新任务观察主动拆分、拒绝、直接取证和委派，保留建议导致结果变差的案例。
