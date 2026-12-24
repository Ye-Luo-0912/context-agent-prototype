# 模型如何从错误工具调用恢复、迁移导航经验和按需收尾

**建议继续保留为可选能力。** 在新目录题里，模型拿到两份关键文件后有时直接附上答案交给操作者复核，有时先回答再复核，也有一次继续尝试未开放的工具。最后一种在旧版对照里导致了未交付。本轮让模型在继续前看清已到手的原文、不可用的动作以及确实缺了哪些行。没有代替模型选工具，也没有放宽审批、来源核验或任务终态。

[使用说明](../../AGENT_RUNTIME_SESSION.md#工具被拒绝后怎样继续) · [本地对照](CONTROL.json) · [实模记录](LIVE.json)

## 版本与范围

| 版本 | 内容 | 验证边界 |
| --- | --- | --- |
| `b0bf8c7d` | 开发前主线 | 新旧固定动作对照和两道实模目录题的旧版 |
| `0a2f6590` | 被拒绝参数的请求投影、跨任务经验、行级委派与父方补读 | 两道实模目录题的新版和首轮本地验证 |
| 含本报告的主线提交 | 补上批读完成后的检查提示和拒绝、换版回归 | 新增提示仅有本地证据。本轮实模没有用这个版本。 |

在本地 `main` 开发。两套构建各自使用从开发前主线导出的隔离源树和受控差异。两套输入清单都含 7,313 个文件。两次提交的行为差异仅涉及 `pace.rs`、`pace/sources.rs` 和 `agency_loopback.py`。共享树另有同时进行的工作，在 `actor/model.rs` 中单独排除了 `CompanionWake` 修改。文档和验收文件独立校验。

## 实模先看到什么，最后交付什么

使用全新的合成小项目。首组包装题先跑旧版，后跑本轮第一版。第二组租赁题反转顺序。题目只给出业务要求、项目相对目录和返回字段。真实请求不预填工具调用，不在两次模型决策间插入提示。每个角色都按实际发送的请求记录工具集合、提示、文件窗口和消费回执。

| 顺序 | 模型处理的请求 | 消费回执 / 运行时发送 | 首次收到两份关键原件 | 答案首稿 | 最终交付 | 输入 / 缓存读取 / 输出 token | 请求字节 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 包装 · 旧 | 4 | 4 / 4 | 第 3 次 | 3/3 | 3/3 | 23,001 / 11,776 / 228 | 73,214 |
| 包装 · 新 | 3 | 3 / 3 | 第 3 次 | 3/3 | 3/3 | 16,746 / 13,312 / 320 | 53,311 |
| 租赁 · 新 | 4 | 4 / 4 | 第 3 次 | 3/3 | 3/3 | 22,933 / 12,032 / 218 | 73,466 |
| 租赁 · 旧 | 3 | 3 / 4 | 第 3 次 | 无 | 未交付，0/3 | 16,689 / 13,696 / 241 | 53,445 |

四次调查都先列目录，再同批读取三个文件，包括一个旧实现。关键原文的判定同时检查带行号正文、完整可见的同版窗口和对应消费回执。两道题均以精确 JSON 键、类型、值逐项判分，重复键和额外文字不得分。未交付计零分。预期答案、题面和合成文件在 [实模记录](LIVE.json) 中。

- 包装题新版在第 3 次请求通过 `task.manage` 的 `final_answer` 提交答案并表示可供复核。普通文本首稿和该显式答案都按相同裁判计分。旧版多了一次普通答复后的自主复核。两边取证调用数相同，不能把节省的一次请求归功于目录读取。没有发生 `task_completed`。
- 租赁题新版普通首稿和复核后的答案均正确。旧版拿齐原件后仍选择未开放的 `shell`。Core 拒绝执行。参数中出现本机绝对路径，下一次请求在转发前触发本地出站检查。实验没有修改模型输出或重发请求，未推断路径的生成来源。未交付组少发的请求不能列作成本优势。
- 旧版触发停止条件后，后续的符号搜索、跨任务经验和可选子研究三个实模组没有启动。新版本没有在实模中遇到同样的直接拒绝，因此只能确认它在本地独立对照里的恢复行为。

### 缓存和计量

在同一道题内，两版首请求的完整请求摘要完全一致。包装先跑旧版，首请求缓存读取为 0，后跑的新版为 4,608。租赁先跑新版，首请求缓存读取为 0，后跑的旧版为 4,864。首轮总输入分别为 4,971 和 4,962。后续请求的正文摘要已有差异。两组都是第二次运行读到更多缓存。只做了两对，未控制服务端缓存分片，不能认定由某个版本或某段提示带来缓存收益。

仅使用本地网关标明的 `opencode-zen-free/deepseek-v4.1-flash-free`。预先冻结源文件摘要、二进制、顺序、题目、评分和限额。每组 6 次物理请求，总上限 42。上下文 10,240，输出上限 3,072，最多一次自主复核，禁用传输恢复、写文件和进程工具。仅在跨任务预演时用本地应答器制作并批准一条合成导航、完成两项旧任务并切换焦点。该预演使用 37 次本地请求，第三个任务仍只分到 6 次，所有模型账目与准备开销分开。

14 次实际转发均按响应 ID 摘要逐条匹配网关，服务模型、状态、无换模与转交、输入输出、缓存和免费路由均核实。总输入 79,369，缓存读取 50,816，输出 1,007，报告现金为零。另有一次外层预留未决，输入 24,721、输出 3,072。该次没有到达本次网关，保留未决状态，未计入实际使用。没有重放本轮或过往受阻请求。没有开展付费复测。
## 工具拒绝与答复前复核

开发前的实测原生请求会继续携带已经拒绝的工具参数。把拒绝标为临时观察只能阻止这种结果变成普通持久观察，当前回合的后续发送仍可看到原参数。新逻辑在装配和计价之前处理即将发给父方的副本。只接受同批对应、调用名和 ID 一致、未执行、结果为 `SurfaceUnavailable` 的临时拒绝。保留调用与结果配对，参数显示为 `{}`，并明确说明未执行且已省略参数。其他调用保持原样。

原始调用仍可从本地审计事件查到。供应商续接数据可能含原参数，因此对受影响的批次使用既有的公开消息回退，保留公开说明和正常调用的回执。其他批次不动。没有授予新权限、注册别名或重放工具。这项隔离只针对确认未执行的调用参数。公开文本、用户输入、合法工具结果和其他字段仍可能含敏感内容，需要保留独立的出站检查。

下面用独立的合成路径标记验证相同故障类型。固定操作由本地应答器发出。没有复制实模返回的绝对路径，也没有向外部发送测试请求。每行中双值按 Windows、Ubuntu 排列。

| 固定动作 | 开发前可看到被拒绝参数的请求 | 最终版可看到的请求 | 开发前总字节 | 最终版总字节 |
| --- | --- | --- | ---: | ---: |
| 搜索后调用两个未开放名称，再错误请求 shell | 3、4、5 | 无 | 76,379 / 76,389 | 75,955 / 75,965 |
| 同批一个成功、一个拒绝，随后再请求 shell | 3、4、5 | 无 | 76,881 / 76,891 | 76,586 / 76,596 |
| 相同动作使用兼容模式 `adaptive` | 3、4、5、6 | 3、4、5、6 | 104,708 / 104,720 | 104,708 / 104,720 |
| 批读三页后才请求未开放的 shell | 4、5 | 无 | 89,980 / 89,990 | 90,192 / 90,202 |
| 正常批读两页后作答 | 无错误参数 | 无错误参数 | 68,438 / 68,446 | 68,732 / 68,740 |

最后两行包括后续增加的收尾提示。在留出一次答复后最多还有三轮工具决策时，`whole_files_in_last_batch` 可以指出最近一批仍可见的完整文件数。只有 2–4 份不同文件、原文和版本都匹配时才出现。单文件、同一文件重复、部分页面、混合失败和额度充足都不触发。紧邻的一批未开放工具不会抹去刚获得的原文。提示没有要求立即结束，也不能证明用户问题的所有分支都有证据。

在同动作下，正常批读新增 294 字节，批读后发生拒绝的场景相对开发前净增 212 字节。这两条路径没有减少请求。另一个用例在第二次请求已带有两份原件和提示时修改源文件，最终拒绝交付旧答案，没有发出持久完成事件。

## 从一次操作走向跨任务经验

在同一共享命名会话中，用已发布的两份源码导航回答三个不同问题。第一题要求线路与超时，第二题要判断两条线路是否相同并换算毫秒，第三题要求按顺序给出三次事件的线路并计算总等待时间。前两项任务各有一次明确评价。检索、直接阅读和查后补读的次序由本地应答器控制。切换任务使用原生焦点和检查点 API，未手改存储。

| 旧任务 A 的直接调查 / 查导航决策总数 | 旧任务 B 的直接调查 / 查导航决策总数 | 新任务实际看到的 `lower_work` |
| --- | --- | --- |
| 4 / 6 | 4 / 6 | `direct` |
| 8 / 6 | 8 / 6 | `guide` |
| 4 / 6 | 8 / 6 | `mixed` |
| 仅查导航一次 | 仅查导航一次 | `null`，只说明有使用记录 |
| 两题取得的最终文件窗口不同 | 同左 | 省略跨问题提示 |

有对照时，两种路径分别执行两次。两次旧任务中的评价各用 5 次父请求，与导航制作和批准发布另计。一个任务重复很多次无法冒充多个任务。两项任务提出同一问题，也无法冒充不同问题。同一问题有自己的样本时，沿用更具体的旧有比较规则。多个不同原文组合不混算。每个任务、问题都要分别有足够的直接与检索样本，且最慢和最快样本仍保持严格优势，才能给出一致方向。少一次复核本身不能造成这种倾向。

`other_questions` 从原有 `guide_outcomes` 按需计算。每个任务仍只保留最近八条，最多参考同会话的 32 个其他保留任务。没有增加持久化字段。只把任务数、问题数、配对问题数和方向交给模型，不把原问题、文件名、答案、私有评价或其他任务身份放进这个汇总。已有明确偏好时不追加跨问题建议。换会话和重新发布都不会继承上一版倾向。现有的发布撤回、显式暂缓、停用与重置仍按原有权限处理。

这条提示明确标记 `sources_checked_now=false`。历史倾向为导航占优时，把当前普通线路从 quartz 换成 umber。查询发现换版后没有给出旧导航，未补读时拒绝交付。冷启动后重新读取当前文件，得出 umber、cobalt、cobalt，总等待 141 秒。此处验证的是读到了当前证据，并未证明模型会自行采纳推荐。

## 按实际收到的证据决定是否委派

收到子研究申请后，仍先检查申请中的全部文件和意图。`gaps_only=true` 与 `collect` 同时指定时，可以用多个父方直接读取的页面共同覆盖目标。每一行都必须有完整、已消费、当前仍能看到的同版原文。运行时在缩小委派前通过现有版本核验接口重新检查。不授予路径权限，不把窄页提升为完整文件，也不为普通调查或独立挑战缩减所需证据。

| 原生场景 | 父请求 | 子请求 | 验证结果 |
| --- | ---: | ---: | --- |
| 两个已见范围，开发前 | 4 | 1 | 重复收集父方已读的四行 |
| 相同动作，本次版本 | 4 | 0 | 返回 `parent_pages_visible`，不启动子方，不生成子结论 |
| 只缺一份文件 | 4 | 1 | 子请求只含缺失文件 |
| 同一目标分两次读齐 | 4 | 0 | 已消费的同版页面可以共同覆盖 |
| 留下一行空洞 | 4 | 1 | 保留目标文件，真实补读 |
| 独立挑战 | 4 | 2 | 两份文件仍交给子方自行核对 |
| 普通研究只看到局部页面 | 4 | 3 | 没有按整页跳过 |
| 子方没有交付第一行的摘录 | 4 | 1 | 父方补第 4–5 行，避免只补第 5 行 |
| 子方已取到第一行，还有一次请求 | 3 | 2 | 最后一批只给第 5 行参数 |
| 某段原文超过摘录上限 | 4 | 1 | 保留另一文件的短摘录，父方补长目标第 3–5 行 |

固定同样读取和申请动作，父方已有两份目标原文时，Windows 总请求字节从 81,448 降为 76,124，Ubuntu 从 81,456 降为 76,132。两边各减少 5,324 字节。仍有一次父方提出申请的成本。运行时可以跳过重复收集，不代表模型一定会主动省去这次申请。

子方只收集时，系统说明不再要求额外留一轮写报告。剩余一次子请求时，先去掉已读的两端，能装入四个调用就把中间已读的行拆开。否则将同文件的缺行一起提交为一个区间。文件与审批范围保持不变。子方自己的“读过”只能用于这个阶段。

父方需要的是**实际到达本次请求的证据**。运行时从完整重验的命中记录生成摘录，检查序列化后正文的字节数。超过上限时先移去最占空间的完整摘录，保留仍可容纳的其他目标。只有整张提示定价成功并实际放进父请求后，才用保留下来的目标减少缺口。若只读到半段或长行未能展示，父方自己的同版原件也不在场，仍建议补齐缺失区间。该过程不会把子结论当作父方完成验证的依据。

## 实现入口

以下链接按本次最终提交的行号记录。完整复核了新增模块与本轮差异，沿调用关系局部核对了 Core 拒绝、传输回放、原文证明、预算、检查点与交付。其余模块由构建与回归覆盖，没有逐行重审整个仓库。

| 入口 | 关键边界 |
| --- | --- |
| [父方装配](../../../crates/agent-runtime/src/actor/model.rs#L1417) · [拒绝过滤](../../../crates/agent-runtime/src/actor/project_memory/refusals.rs#L37) | 在计价前处理副本。只省略配对无误、确定未执行的临时拒绝参数。 |
| [批读识别](../../../crates/agent-runtime/src/actor/project_memory/pace/sources.rs#L201) · [收尾提示](../../../crates/agent-runtime/src/actor/project_memory/pace.rs#L149) | 当前可见原件才计数，提示仍受原有预算和必需证据限制。 |
| [跨任务观察](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes.rs#L209) · [返回当前模型](../../../crates/agent-runtime/src/actor/project_memory/investigation.rs#L440) | 当前问题、明确偏好和公开版本优先，迁移时不汇总不同问题的原始调用量来决定胜负。 |
| [已消费父页](../../../crates/agent-runtime/src/actor/project_memory/guide/visibility.rs#L103) · [收缩子方范围](../../../crates/agent-runtime/src/actor/research.rs#L318) | 只在请求已获接纳、明确要求按缺口收集后使用。每次实际读取仍需授权。 |
| [委派预算](../../../crates/agent-runtime/src/actor/research.rs#L111) · [最后一批](../../../crates/agent-runtime/src/research/review.rs#L165) | 有反馈但账本未确认、预留尚未结算或用量未决时不能把次数当成可用名额。子方先保留父方答复和可能的复核。 |
| [摘录投影](../../../crates/agent-runtime/src/research/review.rs#L125) · [实际入包](../../../crates/agent-runtime/src/actor/model.rs#L3898) · [重算缺口](../../../crates/agent-runtime/src/research/review.rs#L205) | 从本次装配得到结构化的已展示范围，直接按行扣除。没有通过显示文字恢复执行权威。 |

配置仍为命名共享会话的 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`。子研究仍需启用操作员指定的工作区与可访问路径。没有改变默认模式，也没有增加调度器或永久任务状态。

## 怎样复查

主入口 [agency_loopback.py](../../../scripts/agency_loopback.py) 使用隔离合成项目和本地应答器。工作区中的真实 Rust CLI 处理工具、审批、证据、预算、记录、重启与提交。应答器驱动预定动作，部分答案从当前原文或核验过的摘录提取。它只验证机制。实模使用相同的产品入口，但不预填工具调用。

完整专项在两个系统各有 101 条轨迹，含开发前对照。99 条交付，两条因来源变化按预期拒绝。74 条交付由当前页或已核实摘录计算，其余用于检查行为。实模对应版本的专项范围为 90 条，89 条交付，68 条从证据计算，1 条旧导航换版拒绝。后续增加了 10 条批读与收尾对照和一次提交前换版检查。不能把交付数当成正确答案数。

| 组别 | 每个平台的最终版本专项数 | 观察项 |
| --- | ---: | --- |
| 参数拒绝、混合批次、旧模式 | 6 | 开发前与本次各三条 |
| 重复子研究 | 2 | 开发前与本次各一条 |
| 批读收尾和换版 | 11 | 本次八条、开发前两条、独立的晚换版一条 |
| 首次工具选择 | 2 | 显式文件、显式符号 |
| 按行收集 | 8 | 缺行、重叠、过长、独立挑战和普通研究 |
| 跨任务经验 | 72 | 17 条导航占优、14 条直接占优、14 条方向冲突、8 条使用记录、6 条范围不同、13 条换版与恢复 |

先在独立源码副本把 `scripts/fixtures/verification_cycle.rs` 临时放到 `crates/agent-tui/examples/verification_cycle.rs` 编译。它只做本地焦点切换和检查点持久化，并核对已有任务数。先前的单次切换仍是默认行为。测试完成后移除这份临时例子。下面的 `binary`、`adapter`、`base` 代表相应系统构建的 `agent-session`、`verification_cycle` 与开发前版本的 `agent-session`。每次使用新的输出目录，Ubuntu 用 `python3`。

```text
cargo build --locked --offline -p agent-tui --bin agent-session --example verification_cycle
python -B -X utf8 scripts/agency_loopback.py --binary <binary> --adapter <adapter> --base <base> --output <run>/agency
python -B -X utf8 scripts/pace_loopback.py --binary <binary> --adapter <adapter> --output <run>/pace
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

四个 Python 测试集使用工作区脚本目录，Rust 与原生会话使用隔离源树。工具链为 Rust 1.97.1、Python 3.12、Node 22.22.1。开发和测试关闭调试信息和增量编译，`RUST_MIN_STACK=8388608`。编译使用一或两个任务，测试线程数保持为二。Ubuntu 在运行前另用 `--no-run --message-format=json-render-diagnostics` 检查实际生成的测试程序。命令按最终版本列出。

```text
cargo fmt --all -- --check
cargo build --locked --offline --workspace -j 1
cargo check --locked --offline -p agent-host --all-targets -j 1
cargo clippy --locked --offline --workspace --all-targets -j 1 -- -D warnings
cargo build --locked --offline -p agent-process -j 1
cargo test --locked --offline --workspace --no-fail-fast -j 1 -- --test-threads 2
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
uv tool run --offline ruff check --no-cache scripts/verification_cycle_loopback.py scripts/agency_loopback.py scripts/pace_loopback.py
uv tool run --offline ruff format --no-cache --line-length 110 --check scripts/verification_cycle_loopback.py scripts/agency_loopback.py scripts/pace_loopback.py
python -B scripts/ci_shard_consistency.py
python -B scripts/doc_consistency.py
git diff --cached --check
```

`agent-host --all-targets` 在 Ubuntu 执行。额外按 [CI 文件](../../../.github/workflows/ci.yml#L104) 的参数执行原生脚本入口，路径替换为对应构建和临时目录。上面已覆盖的两项不重复计数。`review_cache_trial.py` 仅启用本地 `--capture --holdout`。


### 结果与限制

| 检查 | Windows | Ubuntu WSL |
| --- | --- | --- |
| 实模版本的 Rust 工作区 | 4,790 通过，35 忽略 | 4,823 通过，33 忽略 |
| 最终版本的 Rust 工作区 | 4,790 通过，35 忽略 | 4,823 通过，33 忽略 |
| 本轮 Python 四组测试 | 753 通过，22 跳过 | 738 通过，37 跳过 |
| 两版本的格式、工作区构建与 Clippy | 通过 | 通过 |
| 最终版原生 CI | 23 个入口均通过，含两项复测 | 23 个入口均通过 |

两套系统都使用本地构建的二进制。每次工作区测试各覆盖 149 个测试程序和 18 组文档测试。工作区按无筛选的独立测试程序与文档测试分组计数，排除嵌套进程重复输出。模块聚焦测试单独通过 45 项，已在大范围测试内。两平台都通过 CI 分组核对，覆盖 20 个工作区成员。没有触发托管 CI、桌面构建、发布或付费试验。

两次提交还核对了既有的 69 条取证节奏、121 条定向调查和一次晚换版拒绝、64 条自适应导航、25 回合滚动历史、两档干扰文件数各 42 次成本对照、62 条行段导航、54 条学习、27 条询问与 10 条调查经验。9 个原文压力场景和 25 条复核恢复包括必须拒绝的样本。这些旧用例各自有不同的统计单位，不能合计为独立问题数量。

固定种子的动态上下文三个控制组各有 14 次热请求。文件未变、恢复前已变、恢复后回答时再次换版，分别需要 1、2、3 次冷请求。只读子研究在合成共享预算 24,200 时保留四次父请求，在 30,000 时可用两次子请求和四次父请求。另一次滚动历史控制中，两种设置各有 26 次热请求与 1 次冷请求。Windows 总请求体从 1,120,404 变为 754,944 字节，Ubuntu 从 1,120,458 变为 754,998 字节。显式要求过去信息时两平台均能回读归档背景。这是对已有压缩策略的回归核对。

Windows 上同时编译并运行多组检查时出现明显的内存压力。首次失败和后续日志的摘要分别留在 [验收数据](CONTROL.json) 中。

- 在接近系统提交内存上限时主动停止了本次首轮隔离目录内的一个 `rustc` 进程。另一版本的 Clippy 同时出现分配失败。这两次尝试均未完成验证。随后将编译错开，使用同一版本、相同检查参数和原测试重跑，均通过。
- 首轮 `evidence_choice_native.py` 的子进程分配 65,536 字节失败，匹配二进制摘要后换目录重跑通过。最终版本的 `conditional_verification_native.py` 出现 CTest 退出码 `0xc000012d`，本机映射为 Windows 错误 1455，`task_note_selection_trial.py` 在读取二进制时出现 Python 内存错误。两项均核对二进制后，在独立目录以原参数复测通过。
- 首次运行最终版 `adaptive_loopback.py` 时，同一目录误读用例先看到两次源码搜索提示，第三轮才出现导航。动作和答案正确，违反了原测试的提示时序断言。此前通过的版本在 160 毫秒发出首次模型请求，异常样本用了 833 毫秒。可选的项目发现有 35 毫秒等待上限，日志没有记录该子步骤的准确耗时，无法确定迟到的直接原因。在没有其他编译任务竞争时，原二进制和原脚本完整复测 64 条场景通过。该样本首次发送为 108 毫秒，首次请求就见到导航。没有改动等待上限或放宽断言，仍保留高负载下提示可能迟到的限制。

### 结论

让模型在行动前知道能调用什么，在收尾前知道已经看到什么，并把“以前用过”和“有可靠的省步骤对照”分别呈现。用这三种事实帮助决定下一步。保持开关默认关闭。后续实模应使用独立的新题和单独的停止条件，分别观察导航主动采用、错误工具恢复与子研究。继续把首轮冷热、未命中输入、复核次数、实际交付和费用分开。旧实验未决预留保持原状。
