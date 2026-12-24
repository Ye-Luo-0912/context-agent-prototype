# 模型如何选择记忆、调查入口和子任务

**继续保持实验模式默认关闭。** 在受控任务中，模型可以调整一条导航在当前任务里的推荐方式、用自己选中的源码提出新导航，并选择只取原文或让子模型独立挑战假设。补救第一次目录误读和省掉不必要的子方总结都能减少一次请求。已知路径、普通搜索和已有导航查询都增加了少量输入。

实模观察只启动了一组。模型没有及时使用目录入口，最后一个名额花在读取文件上，没能交付。根据这次失败增加的目录恢复和只读收尾保护经过本地回放。仍没有实模自主评价、主动委派、自然纠错或节费的正向证据。

[配置和操作示例](../../AGENT_RUNTIME_SESSION.md#让模型评价导航和指定调查目标) · [本地验证数据](CONTROL.json) · [早期版本的实模记录](LIVE.json)

## 本轮的选择与边界

直接从本地 `main` 的 `dadd2d24d4670de724f084dc278c9339727693e1` 开发。使用 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`。沿用命名工作区、现有任务、Core 授权和 RuntimeActor 的调度。没有增加额外模型评委、后台任务或独立记忆服务。

完整核对了新增的[导航管理](../../../crates/agent-runtime/src/actor/project_memory/guide/management.rs)、[调查入口](../../../crates/agent-runtime/src/actor/project_memory/startup.rs)、[定向研究](../../../crates/agent-runtime/src/research/review.rs)及[原生场景](../../../scripts/deliberate_loopback.py)。对工具契约、读取窗口、任务笔记、模型打包、预算、自主收尾和检查点沿变更及调用路径核查。全仓测试和静态阅读范围分别记录，没有逐行审阅整个仓库。

### 评价不会成为证据

| 模型选择 | 实际效果 | 不能得到的能力 |
| --- | --- | --- |
| `useful` | 所指行段都已在当前请求中可见，随后可在同版线索里看到先前评价 | 无法证明当时的解释正确 |
| `defer` | 线索说明优先考虑已知入口或直接搜索 | 不改变共享索引排名 |
| `retire` | 隐藏当前任务对该公开版本的主动推荐 | 不会删除项目记录，不影响手动查询 |
| `reset` | 清除一项任务本地偏好 | 不会撤销其他任务的选择，也不恢复已撤回的发布 |

[工具契约](../../../crates/agent-contracts/src/task_notes.rs)要求使用本次候选与类型化评价。候选只在父方实际消费提示后有效，必须紧接着单独使用。保存时检查同一任务、指令、操作、工具参数、可见范围和当前发布。对新增评价及新导航候选还复验来源版本。重置只解除既有本地选择，允许通过 `task.notes list` 的一次性候选清理已撤回的条目。卡片放不下或未消费时没有对应的操作机会。

[保存路径](../../../crates/agent-runtime/src/actor/task_notes.rs)复用原有的写入门、Core 持久事件和检查点回执。记录含公开身份、修订、方案与来源的绑定、当次统计和所选评价，不额外保存文件正文或提问。每个任务最多八项明确选择，和[滚动使用历史](../../../crates/agent-runtime/src/execution/task_notes/guide_history.rs)分别管理。新版评价替换同一公开身份的旧选择，容量满时不自动移走停用项。

原生脚本把同一导航标为有用、降级、停用。接着九次重新打开同一任务并手动查询，停用仍生效，独立会话仍能看到推荐。重置后自动提示恢复。另一个场景中，同一发布者把导航从第 1 版改成第 2 版，新版没有继承旧评价。撤回后仍可列出并重置本任务的选择。旧候选、跨任务候选、未看全就标为有用、同批夹带其他操作和写入前换版均未获得评价回执。

### 修订与合并的原件

当模型明确查过公开导航，随后又从本回合完整原件中选出新的行段，才尝试生成修改建议。保留最近两份已消费的不同公开记录的身份和位置。合并要求两边都贡献对方没有的文件，且模型自己选出的页覆盖两边。相关检查在[选段与消费](../../../crates/agent-runtime/src/actor/project_memory/guide/usage.rs)和[候选接收](../../../crates/agent-runtime/src/actor/project_memory/learning.rs)完成。

脚本用两份单文件导航生成一份双文件候选，保存的两份依据均为父方自己的 `fs.read`。另一次只改原导航中的一个范围，也能选择保留、修改或忽略。只读局部、相同范围和保存时来源变化的对照没有创建新记录。保存得到普通任务本地导航。旧发布继续存在，更新公开内容仍走原有修订与审批流程。

## 如何开始和结束一次调查

### 真实失败

新建了一个完全合成的海报排版项目。问题要求模型从当前代码查出普通列数、紧凑列数、紧凑模式配色。预先固定六组，每组最多七次真实请求。所有组先用本地响应器演练。正式试验只启动了第一组，使用 Windows 上收尾修复前的程序。

第一组刻意预置一次错误的目录文件读取，其余选择交给模型。七次真实请求的顺序如下。

| 实模请求 | 行为 | 结果 |
| ---: | --- | --- |
| 1 | 查找能力 | 目录工具已经可用，模型仍选择查能力，返回零条 |
| 2 | 请求 shell | 工具未开放，未执行 |
| 3 | 把用户指定的目录当文件读 | 原生读取明确报告目标是目录 |
| 4 | 查找列目录工具 | 找到描述 |
| 5 | 加载列目录工具 | 下一请求可用 |
| 6 | 列出目录 | 返回三个文件 |
| 7 | 同批读取布局与默认设置 | 两次工具读取均完整成功，但没有剩余请求把结果交给模型 |

消费记录里没有本次读取的文件正文。没有独立草稿，也没有交付。按固定判分规则计 **0/3**。不能据此认定模型看到证据后仍然答错。后五组未启动，预置查询和预置发布均未当成自然采用。

网关为 `opencode-zen-free/deepseek-v4.1-flash-free`。停止后按响应 ID 摘要逐条比对内外层请求和网关账本。7 条已全部匹配，输入 39,973 token，其中缓存输入 25,856，输出 402。预置的首次脚本请求不计入实模用量。网关记录免费路由、零金额，没有独立的账户扣款证据。本轮无新增未知用量。上轮独立账本的未决预留保持不动。没有重放或启动后五组。

### 本地复现和修复

- [调查入口](../../../crates/agent-runtime/src/actor/project_memory/startup.rs)只处理当前用户明确指定的单个相对文件或带尾斜杠的目录。没有精确入口时，首次误读工作区根目录可得到一次列目录机会。短暂的能力查找或明确的目录类型错误后，允许再次呈现用户原先指定的目录。既不推荐猜测出来的路径，也不凭提示授权。已成功读取、重复搜索或权限拒绝会限制继续提示。
- 在新的本地项目复现了两次请求的小预算故障。第一轮读取成功，第二轮已经写出答案，旧流程又申请复核，最后因 `run_budget` 拒绝交付。修复在[组装请求](../../../crates/agent-runtime/src/actor/model.rs)前识别已结算且只剩一次的当前额度，用[独立的工具省略原因](../../../crates/agent-runtime/src/surface.rs)保留文本答复。[自主停止](../../../crates/agent-runtime/src/actor/autonomy.rs)将其计入供应商额度边界，不修改任务验收状态。
- 这条保护只适用于已进行只读调查的自主任务，要求当前指令仍匹配、默认操作员关闭策略、没有必须执行的验收和工作循环。未决预留、账本不可用、变更类工具、需要执行验证、审批拒绝等不通过此路径提前收尾。既有复验、任务权限和恢复规则继续生效。仅剩一次时，模型可以说明证据不足，不能靠收尾标记获得验证结果。
- 本地新脚本走完了首次目录误读、一次能力查找、目录列举、批量读取和最后答复，共 5 次请求，最后一次没有工具。两次请求的小预算也能交付。独立的换版反例中，答复生成时文件从旧值改成新值，运行时仍拒绝交付。没有拿该回放覆盖实模原成绩。

## 让父模型指定调查目标

普通的 `research.request` 仍然可用。新字段 `review` 明确需要核查的一到四个文件，每个文件一段 1–3 行的目标。文件仍须属于操作员允许的范围，子模型每次读取仍经 Core。目标行约束取证与停止条件，不能用来授权新的路径。

| 场景 | 父方选择 | 实际结果 |
| --- | --- | --- |
| 已知决定性位置，只需取原文 | `collect` | 子方读齐且无失败时直接交接，省去总结。提前返回的文字不代替目标原文。 |
| 需要反例 | `challenge` 和单行假设 | 独立阅读并提交判断、短引文和未决项。不能与 `gaps_only=true` 混用。 |
| 只余一次子决策 | 限定一次批读 | 在 4 次总请求中，父方发起委派、子方批读、父方答复和复核各占一次。3 次总额度时不再给出入口。 |
| 父方已看过一份 | `collect` 配合 `gaps_only` | 5 次额度中先由父方读一份，只把另一份送给子方。超出文件末尾的目标仍是缺口。 |
| 重启或换版 | 同一任务继续 | 仍获授权并能核验时，父方一次请求复用交接，零新增子请求。来源变化后旧交接退出。 |

第一版试验还发现，首轮工具定义可以早于额度刷新，导致提示只够一次取证时工具仍允许完整调查。新模式在需要时提前执行现有的有界账本刷新，并在同一轮重新组装时避免重复刷新。余量、工具参数、实际准入及每次子请求分别检查。输入或输出额度不足时，单次取证仍可能被拒绝。

[核验逻辑](../../../crates/agent-runtime/src/research/review.rs)区分原文是否完整、子方是否实际引用、结论是否有引文覆盖。引文必须逐行覆盖全部目标，且没有无效引文、未决问题或读取失败，才会出现 `cited_verdict=true`。该字段不校验语义。测试中故意给出引用齐全但判断相反的结论，脚本只从核过的原文中抽取答案，仍能返回正确字段。它不能证明实模会做同样的判断。

[交接复验](../../../crates/agent-runtime/src/research.rs)在工作线程上重建授权过的页边界，可从大于 8 KiB 的原件提取指定短行。每个摘录最多 256 字节，检查提示正文最多 2,048 字节，超限时降级为位置或省略。截断行、未读行和换版内容不会取得覆盖。交接没有父方直接读取的资格，也不能凭一条有引文的挑战意见创建长期经验。

### 最后一个请求的严格配对

两个本地程序均使用 `deliberate`、相同问题、相同文件内容和相同的首轮双文件批读。响应器只解析请求中实际出现的编号源码行。测试核对两份文件的输出摘要。第二次请求里两版都已具备提取全部三个字段的依据。下表给出 Windows 数字。

| 请求上限 | 程序 | 第二次请求字节 | 全部请求字节 | 实际复核 | 交付 |
| ---: | --- | ---: | ---: | ---: | --- |
| 2 | 收尾修复前 | 17,754 | 33,600 | 已排入复核但没有名额 | 未交付 |
| 2 | 最终版 | 6,408 | 22,254 | 0 | 3/3 |
| 3 | 收尾修复前 | 17,754 | 51,424 | 1 | 3/3 |
| 3 | 最终版 | 17,754 | 40,078 | 1 | 3/3 |

两次上限时，最终版只在第 2 次移除工具。三次上限时，只在第 3 次移除工具。原先能完成的复核仍然完成。该测试使用本地模型，不能代表模型在同样预算下一定会自行选择正确的文件。

## 相同问题下的额外开销

以下数据来自 `costs` 组。固定源文件和目标答案，使用原生工具、检查点、权限和传输组装流程，控制模型的操作。前后模式均运行在最终 Rust 版本上。计入所有父子请求以及实际出现的最后答复、复核和工具定义。数字是 Windows 本地请求体的字节数，未换算成模型 token 或收费。

| 选择 | 父请求 | 子请求 | 合计请求字节 | 其中工具定义 |
| --- | ---: | ---: | ---: | ---: |
| 已知入口，`adaptive` | 3 | 0 | 48,900 | 33,222 |
| 已知入口，`deliberate` | 3 | 0 | 49,751 | 33,831 |
| 目录误读后恢复，`adaptive` | 6 | 0 | 100,836 | 67,434 |
| 目录误读后恢复，`deliberate` | 5 | 0 | 85,234 | 57,375 |
| 就近搜索，`adaptive` | 4 | 0 | 68,066 | 46,102 |
| 就近搜索，`deliberate` | 4 | 0 | 68,908 | 46,914 |
| 检索后补读，`adaptive` | 4 | 0 | 70,204 | 45,199 |
| 检索后补读，`deliberate` | 4 | 0 | 71,729 | 46,011 |
| 上一行再提交一次评价 | 5 | 0 | 91,728 | 57,288 |
| 普通独立研究，批读 | 3 | 2 | 59,751 | 37,152 |
| 定向收集，批读 | 3 | 1 | 56,074 | 36,677 |
| 独立挑战，批读 | 3 | 2 | 61,719 | 37,152 |

在目录误读对照中，旧模式明确加载目录工具，新模式直接使用已提供的工具，少传 15,602 字节，约 15.47%。这组不包含实模曾走过的全部弯路。已知入口时多传 851 字节，直接搜索多传 842 字节。记忆查询前在独立会话生成并批准一次合成导航，共 5 次请求、98,570 字节，两组共用这一设置，表中查阅成本没有重复计入设置。额外提交一次评价多传 19,999 字节。没有任何实测依据要求每次查阅都打分。

相对普通批量研究，定向收集少 1 次子请求和 3,677 字节，约 6.15%。挑战假设没有少用请求，增加 1,968 字节。父模型需要独立解释的场合不能只为了降低请求数就改用取证。另有逐文件串行读取的对照，见机器结果。

### 缓存观测

本地响应器的 token 用量为模拟值。[最终请求测量](../../../scripts/terminal_bench_pilot/credential_relay.py)按完整 1,024 字节块统计相邻请求的公共前缀下界，排除父子角色切换，不跨任务累加首请求。对照中目录恢复从五对同角色相邻请求变为四对，工具变化次数从两次变为一次，前缀下界合计从 9,216 降到 6,144 字节。请求数量本身也影响合计，不能解读为命中率下降。

实模输入中的缓存读数只能说明该组的已报告用量。这次试验没有第二个完成的对照臂。没有证据支持提升供应商缓存命中、减少实际扣款或将该模式设为默认。

## 复验方式与范围

两套系统都从开工时的提交导出源码，叠加本次修改，保持其他工作树内容隔离。先运行实模观察所用的版本，再验证收尾修复后的版本。记录了 24 个最终变动 Rust 文件和 2 个脚本的 SHA-256。打包原生测试时对照 Git blob 和测试清单，运行后再次核对范围内文件。Windows 与 Ubuntu 的字节数分别保留。未启动托管 CI，未重放冻结付费实验。

### 新模式

每个平台都有 121 条受控成功交付轨迹，另有 1 条必须拒绝交付的末轮换版反例。成功交付包括正确指出资料不足的场景和工具拒绝后的正常答复，不能当作逐题准确率。

| 组别 | 数量 | 核对内容 |
| --- | ---: | --- |
| 启动 | 14 | 文件和目录入口、首次读错、隐蔽及越界路径、旧模式 |
| 偏好 | 16 | 有用、降级、停用、九次重开、独立会话、恢复推荐 |
| 修订与撤回 | 9 | 同身份不同修订、撤回后列出并重置、冷恢复旧候选失效 |
| 评价限制 | 9 | 证据不足、错误候选、同批其他动作、跨任务和换版 |
| 修改方案 | 7 | 放弃、保留、手改、完整原件与局部页 |
| 合并方案 | 7 | 两次明确查询、直接证据、旧发布不变、保存前换版 |
| 独立研究 | 6 | 普通、收集、父方已读、挑战、带正确引文的错误判断 |
| 研究边界 | 18 | 授权范围、截断、漏读、缺失引文、大文件和预算 |
| 交接恢复 | 3 | 首次、同版恢复和变更后退出 |
| 单次额度 | 8 | 总请求上限 3、4、5，拒绝无法容纳的独立判断 |
| 末轮保护 | 8 | 目录查找绕路、保留最后一次、无需保护、旧模式、退出条件 |
| 成本 | 16 | 十五次同题对照和一次公开导航预置 |

收尾修复前的 113 条共同轨迹在两系统各自对比。只有四条涉及目录提示的请求字节数改变，其余计入表格的数值与结果均相同。对照原始文件只保留摘要，工作区和真实请求记录没有加入仓库。

### 构建与脚本

下列命令使用占位路径。`binary` 指向对应系统的 `agent-session`，`adapter` 是仅在隔离树中临时编译的 `verification_cycle`，源码来自 `scripts/fixtures/verification_cycle.rs`。它只通过 Runtime 切换焦点。编译时将测试例子放入 `crates/agent-tui/examples`，之后移除该临时副本。所有脚本都需要新的输出目录，Ubuntu 运行 `python3`。这里的脚本不会连接外部模型。

```sh
cargo build --locked --offline -p agent-process -j 2
cargo build --locked --offline -p agent-tui --bin agent-session -j 2
cargo build --locked --offline -p agent-tui --example verification_cycle -j 2
python -B -X utf8 scripts/deliberate_loopback.py --binary "$binary" --output "$run/deliberate"
python -B -X utf8 scripts/adaptive_history_loopback.py --binary "$binary" --adapter "$adapter" --output "$run/history"
python -B -X utf8 scripts/adaptive_loopback.py --binary "$binary" --adapter "$adapter" --output "$run/core"
python -B -X utf8 scripts/adaptive_cost_loopback.py --binary "$binary" --decoys 13 --output "$run/busy"
python -B -X utf8 scripts/adaptive_cost_loopback.py --binary "$binary" --decoys 0 --output "$run/small"
python -B -X utf8 scripts/long_context_resume_native.py --binary "$binary" --context dynamic --seed a65de974e91ac63b --output "$run/long"
python -B -X utf8 scripts/research_choice_loopback.py --binary "$binary" --output "$run/research"
python -B -X utf8 scripts/task_handoff_loopback.py --binary "$binary" --output "$run/handoff"
python -B -X utf8 scripts/context_evidence_native.py --binary "$binary" --pressure --work "$run/pressure"
python -B -X utf8 scripts/review_recovery_native.py --binary "$binary" --work "$run/reviews"
python -B -X utf8 scripts/inquiry_loopback.py --binary "$binary" --output "$run/inquiry"
python -B -X utf8 scripts/investigation_lesson_loopback.py --binary "$binary" --output "$run/investigation"
python -B -X utf8 scripts/transfer_loopback.py --binary "$binary" --output "$run/transfer"
python -B -X utf8 scripts/learning_loopback.py --binary "$binary" --adapter "$adapter" --output "$run/learning"
```

最后两次请求上限配对由同一个本地响应器运行，分别向前后程序传入 `scripts/transfer_loopback.py` 的 `FOLLOW` 和两份同批 `READS`，`derive=True`，模式均为 `deliberate`，分别把 `cap.max_requests` 固定为 2 和 3。配对中较早的程序、题目、两份输入的摘要与结果均列于机器记录。实模预演和试验单列，不能用脚本结果代替。

### 回归与计数

Rust 1.97.1，使用隔离的 `CARGO_TARGET_DIR`，`RUST_MIN_STACK=8388608`。构建时关闭增量和开发、测试调试信息。Ubuntu 为 WSL，Node 22.22.1，`AGENT_PYTHON=/usr/bin/python3`。整仓测试先核对各可执行文件，再逐目标计数，不加总内部子进程重复输出。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -j 1 -- -D warnings
cargo build --workspace --locked --offline -j 2
cargo check -p agent-host --all-targets --locked --offline -j 2
cargo test --locked --offline --workspace --no-run --message-format=json-render-diagnostics -j 2
cargo test --locked --offline --workspace --no-fail-fast -j 2 -- --test-threads=2
```

Windows 上使用以下聚焦与目标级回归。最终统计不重复计算聚焦测试。

```sh
cargo test --locked --offline -p agent-runtime -p tool-runtime -p agent-contracts --lib -j 1 -- project_memory research:: guide_history guide_assessments task_notes::plan --test-threads=2
cargo test --locked --offline -p agent-contracts -p agent-workspace -p tool-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test read_only_research --test task_note_write_liveness --test input_budget_repacking --test reply_evidence_freshness --test context_retained_receipts --test cache_budget_restore --test context_pressure_gc --test fs_read_protocol_exposure --test autonomous_execution -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session --test named_sessions -j 1 -- --test-threads=2 --quiet
```

两系统各跑四组 Python 单测。在仓库内执行脚本格式、文档、分片和提交差异检查。

```sh
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
uv tool run --offline ruff check --no-cache scripts/deliberate_loopback.py scripts/inquiry_loopback.py
uv tool run --offline ruff format --check --line-length 110 --no-cache scripts/deliberate_loopback.py scripts/inquiry_loopback.py
python -B -X utf8 scripts/doc_consistency.py
python -B -X utf8 scripts/ci_shard_consistency.py
git diff --cached --check
```

### 兼容性与长程结果

原有 `adaptive` 模式的 64 条场景、两组共 84 个成本回合、25 个历史与预算回合，均在两系统上复验。另有 `transfer` 62 条、`learn` 54 条、`inquiry` 27 条和 `investigate` 10 条。核对了工具选择、请求、交付及写入计数。脚本批准的发布和限定操作的成功不能算作实模自主选择。

- 使用同一个种子的长上下文测试，每组先运行 14 次请求。原件未变、重开前换版、答复时再次换版，冷阶段分别需要 1、2、3 次请求。均能交付，没有取回归档背景。
- 25 个答复恢复场景中 8 次按预期交付，17 次按预期拒绝。已读取、已确认消费和进入最后答复是三个不同的边界。
- 既有共享输入额度 24,200 的场景保留了父方，没有子调用。30,000 的场景完成两次子请求和父方交接。这些数字仍是本地合成用量。新增的单次取证分支不会替代独立复核。
- 原有交接和研究模式没有因为新设置自动开启。偏好不进入公开发布，不转到另一个任务。来自其他任务的既有历史汇总仍只能按相同公开身份、修订和来源绑定参与。

[CONTROL.json](CONTROL.json) 中成对的数值依次为 Windows 和 Ubuntu，`null` 表示没有该项观测。文件只收录结果、摘要和合成输入。托管 CI 状态、模型是否自然采用以及供应商实际收费均由独立证据判断。

### 最终结果

| 范围 | 通过 | 失败 | 忽略或跳过 |
| --- | ---: | ---: | ---: |
| Ubuntu 本地 Rust 全工作区 | 4,810 | 0 | 33 |
| Windows 本地 Rust 定向目标 | 2,244 | 0 | 14 |
| Windows Python 四组 | 753 | 0 | 22 |
| Ubuntu Python 四组 | 738 | 0 | 37 |

Ubuntu 结果来自 149 个测试程序和 18 组文档测试，含千轮对话回收和冷恢复、千个已完成任务检索、万轮任务工作集上限。Windows 计入 23 个未过滤的测试目标，分别为契约、工作区和工具 942 项，Runtime 单元 986 项，Compose 和缓存 175 项，恢复与交付 108 项，一致性与依赖 8 项，会话入口 25 项。40 项聚焦回归没有重复计入。工作区格式、Clippy 严格警告、脚本格式、文档与分片检查通过。

实模观察所用的早期版本单独跑过 Ubuntu 4,808 项和 Windows 2,242 项 Rust 测试。随后调整目录恢复和最后一次请求的保护，前后两次独立执行的统计不相加。上述最终版只使用本地验证，没有再次调用实模。

## 后续验收重点

用新题检查模型是否实际利用目录提示，在预算倒数第二次请求之前取得关键原文，以及它能否区分有引文的错误判断和真正有用的反例。记忆评价应以之后是否减少无效工作、是否仍能拒绝失效版本来检验。继续保留不评价、不委派和直接查找的对照。没有安排自动外部续跑。
