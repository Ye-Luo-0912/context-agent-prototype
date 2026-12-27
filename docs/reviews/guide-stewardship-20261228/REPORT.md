# 模型怎样管理经验、找回证据并复核独立判断

2026-12-28 · 直接在主线开发 · 默认关闭

## 结果和边界

这次优先解决一条经验该继续影响谁，以及页面变短后模型还能凭什么回答。三个方向共用一条原则。模型可以选择使用或放弃，运行时负责确认来源、版本、实际送达、剩余预算和持久化结果。

- 在受控的命名会话里，模型可以把一份导航的使用统计限制在本任务，暂停收集，移除活动样本，或恢复学习。对照验证了后续任务的变化、保存新范围、单独批准发布、再按新指针读取，以及换版后重新核对。
- 四对独立合成题只使用模型请求里真实可见的原文。两版各答对 12 个字段。额外补读由 2 次降至 0 次，留给答复复核的机会从 2 次增至 4 次。两边的请求次数相同。
- 父方未交暂定答案时，也能在现有草稿复核中比较已完整核对的子方意见。对照包含父方判断错误、子方判断错误和没有有效结论的情况。
- **本轮没有真实模型成绩。** 新计划的第一个请求收到上游 HTTP 429，转发层返回 HTTP 502，保留一次未知用量。没有执行模型发起的工具操作。剩下 16 个场景未启动，没有重试、替换供应商、转付费或续跑上轮未决案例。

[本地对照数据](CONTROL.json) · [中断核对记录](INTERRUPTION.json) · [模型可见的管理入口](../../AGENT_RUNTIME_SESSION.md#怎样管理本任务留下的导航经验)

## 1. 经验由贡献它的任务管理

### 要解决的问题

对某个项目版本，两个任务都多读了一行，可能使下一任务看到扩读选项。如果其中一个任务只是训练、探索或一次特例，贡献者需要一种办法让这次经历不再替其他任务投票。隐藏一个公开入口仍然无法处理已经进入统计的样本。

在开启记忆自主性与 `deliberate` 且有检查点时，单独执行 `task.notes list`。如果可用，模型能看到一个有界的 `guide_learning` 清单，含发布标识前缀、修订、学习状态、查阅次数、经导航与直接调查交付次数，以及每行的一次性候选。只有当前任务、当前指令、下一次单独操作、实际消费过的清单可以用于 `manage_learning`。控制项始终绑定完整身份、修订和来源摘要。名单没有原文、问题或答案。

| 选择 | 本任务能否参考保留样本 | 其他任务能否借用 | 新样本 | 旧样本 |
| --- | --- | --- | --- | --- |
| 正常或 `resume` | 能 | 能，在同一命名会话的有界统计内 | 记录 | 仅恢复仍保留的部分 |
| `local` | 能 | 不能 | 只在本任务积累 | 保留 |
| `pause` | 不能 | 不能 | 不入账 | 保留，原滚动上限继续生效 |
| `forget` | 不能 | 不能 | 不入账 | 从活动样本移除 |

同一任务最多八个非默认控制项，八条查询记录、八条答复样本各自滚动。跨任务提取仍只考察最多 32 个其他保留任务。被排除的任务不会使扫描继续向前多取一个旧任务。暂停期间仍可核实导航或单独给出任务偏好，当前查询所需的临时数据不进入这两组学习记录。遗忘不会改写普通笔记、独立评价、历史检查点、发布或审计，不能用来完成存储层数据擦除。

- 两个任务独立采纳同一扩读位置后，第三个任务有建议。把第二个任务转为 `local` 后，它自己仍能使用并积累记录。第三个任务只能看到另一个贡献者的查询，无法再达到推荐阈值。
- 暂停后没有新增记录。恢复后保留记录重新可用。遗忘后即使再恢复也不会重建已经移除的样本。发布者撤回共享条目后，原贡献者仍能管理自己的记录。
- 两个不同问题连续选择原范围后，下一次仍有扩读选项，但会提醒优先使用原位置，并暂停主动提议保存这份扩读。一次整页读取不会被解读成拒绝。
- 模型刚看过同版扩读建议，紧接着在同一批次读到全部完整原件时，才有机会收到 `observed_extension`。可选择是否保留，也可扩大行段。合并相邻指针时须保留双方全部行。缩小、换文件、超出原件或保存前换版均被拒。
- 在一组本地流程中，第 3–4 行的指针经核对先扩到第 3–5 行，模型再选第 2–5 行。明确批准前新读者仍看到第 3–4 行。批准发布后，另一个任务按新身份实际读到第 2–5 行并取得正确值。文件内容变化后触发维护。此处发布动作由隔离的测试操作者批准。

控制变更沿用 Runtime 的工具身份校验、取消边界、Core 持久事件和检查点。只有刚完成匹配的单独列举与设置、确有持久回执、没有未决义务且只剩一次已结算请求，才为该设置保留文字答复机会。还有余量、参数被拒或供应商没有反馈时，测试中仍提供工具。普通答复保持持久任务开放。

旧检查点升级后可读原记录。**旧版本无法读取含新控制字段的检查点。** 旧读取器在测试中拒绝了新格式，随后用新版再次读取仍得到原有本地设置。部署时应一起升级参与同一会话的运行时和读取器。

主要实现见 [动作契约](../../../crates/agent-contracts/src/task_notes.rs)、[学习控制与存储](../../../crates/agent-runtime/src/execution/task_notes/guide_learning.rs)、[控制入口](../../../crates/agent-runtime/src/actor/project_memory/guide/controls.rs)、[查询与使用](../../../crates/agent-runtime/src/actor/project_memory/guide/usage.rs)和[持久化接线](../../../crates/agent-runtime/src/actor/task_notes.rs)。

## 2. 回答前看清证据

### 原件与补充摘录

用户在问题里点出多个字段时，运行时可以汇总完整原件中有哪些字面命中。每条命中都要对应当前原生读取、版本、调用身份和实际装入的完整正文。只报告批次中的位置。注释可能有同名字段，计算结果也可能没有同名变量，因此不自动判定能否交付。

整页缩成片段时，先保留原有的短读位置。只有模型确实收到过当前指令下的整页、内容摘要和版本仍匹配、当前片段连续，才检查片段前后各两行。最多两个文件。含多个位置的歧义匹配、陈旧版本、未完成的窗口都不能填补缺口。

当缺失位置明确时，`untrusted_source_lines` 可提供一至两行先前已消费的原文，每段不超过 256 字节。提示含摘录合计不超过 768 字节，还要通过实际装包定价。放不下时退回较小的位置提示。若紧接着提交普通草稿，已有复核机会可在重新核对版本和范围后再次得到摘录。新调用、指令改变或缺失原草稿都会结束这次机会。

这里的短摘录是带来源的非可信数据，只绑定答复对版本的依赖。它不会增加 `file_body_windows` 中的直接读取覆盖，不授予权限，不填充独立子方的证据，也不能替代必须执行的工具或验证。原件在模型收到提示后发生变化的测试中，旧摘录没有出现在后续复核，提交旧答复被拒。

位置见 [visibility.rs](../../../crates/agent-runtime/src/actor/project_memory/guide/visibility.rs)、[coverage.rs](../../../crates/agent-runtime/src/actor/project_memory/pace/coverage.rs)、[model.rs](../../../crates/agent-runtime/src/actor/model.rs) 和 [reply_evidence.rs](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)。

### 相同预算的独立本地题

另建四组项目。先用五个相同的本地决定形成整页缩短的条件，再留两次请求。响应器只能从当前请求的编号原文、可追溯到此前原文的短摘录和用户给出的数量推导答案。缺少区域字段时才使用当前提示里的补读参数。判分在交付后进行。无须从历史草稿、文件系统或目标答案补值。

下表的数对按主线起点和最终提交排列。统计的是两次决定各自的序列化请求字节，包含工具定义。没有真实缓存命中、费用或供应商吞吐量的含义。

| 场景 | 线索 | 先执行 | 后两次额外读取 | 第一包字节 | 最后一包字节 | 正确字段 |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| larch | 字段在选区上方 | 新版 | 1 / 0 | 21,145 / 21,177 | 10,237 / 9,571 | 3 / 3 |
| cherry | 现有信息充足 | 基线 | 0 / 0 | 20,995 / 20,972 | 9,246 / 9,246 | 3 / 3 |
| maple | 字段在选区下方 | 基线 | 1 / 0 | 21,143 / 21,157 | 10,208 / 9,551 | 3 / 3 |
| willow | 现有信息充足 | 新版 | 0 / 0 | 21,001 / 20,978 | 9,253 / 9,253 | 3 / 3 |
| 合计 | 四对 | 各两次 | 2 / 0 | 84,284 / 84,284 | 38,944 / 37,621 | 12 / 12 |

“减少读取”与“减少模型请求”要分开看。新版在两道确实缺行的题里省下补读，既有复核拿到对应摘录。两版最终调用次数相同。该响应器按预先约定的策略行动，不能由此推断真实模型能否自主做出同样选择。

## 3. 独立判断与收尾

1. 只在文件齐全、处于仅报告轮次、编号与行号副本一起通过预算检查时，子方可以提交 `[文件编号,行号,发现]`。单行引用只覆盖该行。多行仍用四项格式。文件编号从 1 起按文件清单顺序映射，答案中的引文编号按声明顺序解释。非法编号、超长范围和未读行都不会被自动纠正成有效证据。
2. 父方可以不先提交预测。若当前指令中确实发生了独立委派，父方收到每份核实过的摘录，子方显式报告无未决问题，普通草稿和同一核对表都在已有复核中，才比较同名标量。不同数据类型分别处理。无分歧时保持安静，不额外调一次模型。
3. 模型在 `research_draft_check` 中看到冲突的字段、草稿值、子方意见和可回看的目标。可以坚持原结论、按证据修改，或者在额度容许时补查。测试中既包含有意写错的草稿，也包含引用真实但意见错误的子报告。确认交接只说明证据来自哪里。
4. 未列出 `open`、仍有未决问题、引用损坏、草稿字段重复或消费确认不匹配时，受影响的结论不能通过这条新路径展示。已有父方预测继续使用原有对照。仅从检查点恢复的交接不会补造一次新的独立判断。

位置见 [research.rs](../../../crates/agent-runtime/src/actor/research.rs)、[independent.rs](../../../crates/agent-runtime/src/research/review/independent.rs) 和 [fields.rs](../../../crates/agent-runtime/src/research/review/fields.rs)。

## 4. 新实模计划与中断

独立生成了 17 个合成项目场景，分别检验管理个人贡献、更新与再次查询、修订扩读、独立委派、已有草稿的两种分歧方向，以及四对调换顺序的页面题。只允许 `opencode-zen-free/deepseek-v4.1-flash-free`。上限 54 次真实转发，预演零转发。先锁定二进制、脚本、场景、答案、顺序和预算，再核对预演摘要。

- 实际计划摘要为 `eec39d27413cf543be147c34cc90edeebf19efa06f70fad3c80c38c3897f9a3d`。预演全部完成。首个案例先执行 13 个本地决定，模拟一次批准发布和两个独立任务。它们都不进入实模成绩。
- 第一条真实请求的本地账本和供应商转发记录指向同一请求摘要，输入体 18,788 字节。上游返回 429，转发层回报 502。两层账本均已关闭，保留未知用量，运行时没有收到完整的供应商用量记录。没有模型触发的设置变更、工具操作或交付。
- 因此本轮没有可报告的实模正确率、缓存命中率或费用。未知费用不写成零。未启动的题目、先前试验和未决预留保持原状。可用 `python -B scripts/stewardship_cases.py $runDir --output $newFile` 对本地中断证据做只读核对。公开的 [INTERRUPTION.json](INTERRUPTION.json) 仅含核对结果，不含凭证、源文件正文、模型答复或完整请求。

## 5. 源码与复现

| 用途 | 主线提交 | 本地 agent-session 的 SHA-256 |
| --- | --- | --- |
| 上轮基线 | `1dc0a1d705c148d580cb217b1e83b611db770f1a` | `47c9fe7d370cc63d4feecc2c0d3847b965e207b9a1e37fe021b6d36d9227d50c` |
| 实模中断时的运行时 | `4950d8bb0f3855a8b2efba6387c3d9904b552f13` | `503365961e8831e2ece8fb891812c5bc3cc1d2dd5335443eecafd894cf286f1c` |
| 最终本地验证 | `91081100d7c123bdad1777f3190c5ce1039f27b0` | `7e4e304129e8e5275c47f7aa730682b7309b2b7c505a5fcd4c72b6427f420170` |

提交前发现新回归脚本与原有算术检查同名。已按基线原始字节恢复 `grounded_review_loopback.py`，新脚本使用 `source_reflection_loopback.py`。中断时的 Rust 源码与对应提交一致。当时计划记录的脚本清单使用更名前的名称，按该名称映射核对过全部摘要。原始摘要只用于审计，不作为新版本的转发凭据。后续降权、管理收尾与独立合成题只做本地验证。

验证在 Windows 上使用独立构建目录，关闭增量编译与开发和测试调试信息，保留默认线程栈。用 `cargo build --locked --offline -j 1 -p agent-tui --bin agent-session` 构建本地入口。高并发构建遇到一次 LLVM 内存不足，改用单作业。焦点夹具来自 [verification_cycle.rs](../../../scripts/fixtures/verification_cycle.rs)，作为临时 Cargo 包依赖对应提交的 agent-compose、agent-runtime、agent-core、agent-workspace、anyhow 与 Tokio。它只切换当前任务，实际决策均由会话入口运行。各机器的构建路径和工具链会影响文件摘要。

下列命令中 `$base` 与 `$final` 分别是基线和最终二进制，`$focus` 与最终版本一致，`$fresh` 是全新的输出父目录。最后一项仅作零转发预演。

```powershell
python -B scripts/guide_stewardship_loopback.py --base $base --binary $final --helper $focus --output "$fresh/guides"
python -B scripts/source_reflection_loopback.py --base $base --binary $final --output "$fresh/reflection"
python -B scripts/visible_line_choices_loopback.py --base $base --binary $final --output "$fresh/visible"
python -B scripts/grounded_review_loopback.py --baseline $base --binary $final --output "$fresh/arithmetic"
python -B scripts/guide_outcomes_trial.py --stewardship $focus --base $base --binary $final --output "$fresh/rehearse"
```

## 6. 验证矩阵

- 本地验证了 **22 组命名会话脚本**。新增的记忆生命周期 106 次，证据与草稿复核含对照 47 次，独立页面选择 8 次，共 161 次调用。它们包括准备数据、预期拒绝和未交付的保护性场景，不能用作成功交付率。另行运行的原有算术检查含 6 组基线与现行模式对照和 5 个边界场景，均通过。
- 其余 19 组入口为 `scripts/<名称>_loopback.py`，依次覆盖 `evidence_choices`、`memory_choices`、`final_opportunity`、`child_selection`、`guide_learning`、`independent_comparison`、`guide_discovery`、`selection_outcomes`、`context_choices`、`decision_paths`、`selection_transfer`、`save_reply`、`agency`、`adaptive_history`、`adaptive`、`pace`、`judgment`、`deliberate`、`transfer`。各传入最终二进制和独立输出目录。记忆学习和选择脚本传入 `--helper`，agency、adaptive_history、adaptive 和 pace 传入 `--adapter`，都使用对应二进制的焦点夹具。
- 固定的子报告预算测试里，新操作的初始方案把父方首包从 18,026 字节增至 18,250 字节，使原本能用的编号失效。缩减重复工具说明后，首包为 18,003 字节。输入上限 57,500 时可以编号，56,500 时可以按路径核对并拒绝未提供的编号，55,500 时保留父方机会。这些边界只属于本地指定的转发器、文本和合成用量。
- 在独立检出的最终提交上，核对了 7,362 个源码和测试输入文件，清单摘要与构建目录一致。原工作树保留另外 60 个文件的全部原有改动，重叠文件仅提交本轮差异。原工作树另用隔离目标目录执行 `cargo check --offline --locked --workspace -j 1` 通过。
- Windows 构建使用 Node.js 22.22.1，未放大 Rust 测试线程栈。执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked --offline -j 1 -- -D warnings`、`cargo build --workspace --locked --offline -j 1` 和 `cargo test --workspace --no-fail-fast --locked --offline -j 1 -- --test-threads 2`。全部通过。按 167 条未过滤的结果记录统计，4,828 项通过、35 项忽略、零失败。9 条带过滤条件的子进程输出未重复计算。
- 长程回归还覆盖[千轮指令经回收与冷恢复](../../../crates/agent-runtime/tests/turn/directive_long.rs)、[千个已完成任务的检索](../../../crates/agent-runtime/tests/instance/completion.rs)、[未知用量跨重启保护](../../../crates/agent-tui/tests/named_sessions.rs)和[万轮长任务工作集上界](../../../crates/context-simple/src/tests/distill.rs)。最后一项使用测试专用分段阈值，不能推断生产环境的固定空间上限。
- 执行 `python -X utf8 -B -m unittest discover -s <目录> -v`，覆盖 `scripts/tests`、`scripts/package_endurance_v3/tests`、`scripts/package_endurance_v4/tests` 和 `scripts/billing_endurance`，合计收集 791 项，769 项通过、22 项跳过、零失败。
- 最终代码的本地预演再次通过 17 个案例，确认外部转发为零。原始中断用最终脚本离线复核的结果与首次核对逐字节一致。没有更新历史冻结证据。
- `python -X utf8 -B scripts/doc_consistency.py`、`python -X utf8 -B scripts/ci_shard_consistency.py` 和 `git diff --check` 通过。以上为本机结果，托管 CI 按最终推送的提交号单独核对。
