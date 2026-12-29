# 一次纠错能怎样改变下一次调查

2026-12-29 · [工作方法 d3b0151f](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/d3b0151f4adceb24d3489bb89f6ad63d8a2408b8) · [直接补查 da4081ee](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/da4081ee7c424f63d34f483a9a38cdac025dd9b7) · [实际操作](../../AGENT_RUNTIME_SESSION.md#让模型从失败中提炼和修订工作方法)

有一种错误尤其容易被“效率提升”掩盖。模型读完了正确的文件，减少了调用次数，却没看清调用方覆盖默认值的分支。我们需要分开回答三个问题。这次到底漏了什么？再遇到相同条件，该查什么？如果后来的结果和这个判断冲突，谁能改掉它？

这轮实现让模型可以在原任务写下工作原则、检查办法和一个可能推翻原则的例外。后续任务只在匹配条件下看到可验证的做法。运行时根据实际消费的证据和提交后的结果重算建议。模型在原任务可以复核和撤回。开关默认关闭。现有实验能证明这条流程可以走通，尚无法判断实模是否能提高正确率。

## 先看两条有意做错的路径

| 本地命名会话 | 实际观察 | 可以得出的结论 |
| --- | --- | --- |
| 更快却答错 | 同样的原件及范围，工具批次从 3 批减到 1 批，模型决策从 5 次减到 3 次。第一次只答对 2 个字段。报告纠错后，旧路线出现反例，下一次按名称搜索并核实原件，答对 3 个字段。 | 纠错能压过节省记录。两次答复由脚本指定，不能把多答对的字段归因于模型学习。 |
| 子任务引用对了，结论仍有错 | 两个原任务分别建议追查调用方和合读。父方先查看两份原件，明确提供待核对的答案。子方两次请求完成读取和报告。父方看到错误意见后根据原文保留正确答案，3 个字段都对。 | 已验证出现分歧时能请求独立复核，私有草稿和标记没有发给子方。子方意见和父方答复没有凭这次交接得到方法成绩。 |

另一组对照先提交正确答案，再故意给出纠错意见。系统保留原件和评价各自的身份。评价可以触发调查，不能让错误说法变成已证实的结论。没有委派的普通答复仍遵守任务关闭策略。

## 把判断、使用和结果分开

**谁能提出。** 原始答复必须已有提交记录。原件、版本、问题中引用的名称、可见页面及必要的检查结果都要能核对。模型从本任务的单独清单中取得一次性候选，紧接着单独调用 `task.notes manage_learning`。写入前核对指令修订、当前工具和收到的两份清单，重新核验发布版和原件。带失败检查的依据还需要匹配注册配方与项目摘要。列出时全部方法最多共用一次项目扫描，等待上限 200 毫秒。超时显示暂时未确认，仍可退役已有经验。

**谁能看见。** 模型写下的原则和反例保存在原任务的检查点。清单为可选的用户角色消息，最多 3,072 字节。长期统计使用摘要、计数、检查类型和编辑身份。其他任务的可选提示最多 768 字节，只能使用新问题里已经出现的名称。私人文字、历史答案、旧问题和测试输出不会经这条提示送往其他任务。原任务仍有执行历史，退役和物理删除是两种操作。

**谁能贡献观察。** 只统计真正送达提示、读到两至四份不同且完整的当前原件、提交答复的匹配任务。原作者不能给自己的方法增加独立支持。搜索需要对应的字面量、完整可见结果和至少两份匹配正文。合读需要同一个工具批次。复查需要匹配的原生回执。出现一个名字仍不足以证明程序的真实调用关系。分批、错误搜索词、只读选区、没有预算和文件换版都有单独对照。

**怎样积累和停止。** 每个任务最多保留八条交付记录，聚合范围是本任务和最多 32 个其他任务。每个独立任务至多贡献一份结果，存在反例时优先保留反例。至少两个不同任务针对不同问题采用并收到有效评价，才会在已取得对应证据后建议及时回答。真实执行的检查成功单独计数。相同检查合并展示，新提议不能领取旧观察的正向成绩。不同优先级、后来的纠错或同条件复查失败都会停止定向建议。统计结果没有审批权限。

**怎么识别闲置。** 第一次实现把“曾经采用过”当成永久保留推荐的理由。用九个回合复现后，改为把当时可见的实际采用记录按身份排序并取摘要。只有同一组采用证据之后的合格机会才能共同触发复核。一个任务重复出现不会凑够两票，切换任务或重启也不会改变顺序。复跑保留了 1 次有效采用和 3 次历史闲置，其中只有采用后的 2 次触发暂停。原任务随后修订了方法。若贡献被移出可见范围，会按现有证据重算，不能据此推断真实世界的闲置时长。

**怎么修订。** 原任务可看到反例、重复、优先级冲突、闲置、来源撤回或未能确认的提示。选择新的依据、名称或检查可以提交修订。只换说法不能重置反例。撤回后重新评价不会让被撤回的旧版本自动生效。修订回执和事件记录关联的旧编辑，不复制私有解释。暂停、限本地、退役及忘记各自保持既有作用域。旧检查点无需迁移。写入新增字段后应继续使用兼容版本。

## 什么时候值得再花一次请求

每一步仍由 RuntimeActor 编排，审批、权限和提交由 Core 处理。预算上限来自当下可用的决策及已结算额度。第一批完整原件返回后，明确缺口优先。有具体的未查调用方时可提示查实际使用，存在匹配的失败检查时可提示考察同一配方。独立复核还需要合适的工具、路径、子方读取与报告所需额度及父方答复余量。没有可信额度时不推测还能调用几次。

**先读文件，也能继续追查调用方。** 在 `d3b0151f` 实际复现了一个问题。模型若跳过首轮搜索，直接批读两个原件，下一轮就没有 `search.grep`，尽管原先建议追查的名称仍在两份文件里。预算充足时界面甚至优先提示考虑委派。新增的 `read-first` 用例在这个二进制上因缺少可执行搜索选项而失败。

[后续修复](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/da4081ee7c424f63d34f483a9a38cdac025dd9b7)只给这次补查一次机会。条件包括已确认的追查提示、首批原件和版本一致、同一名称在至少两份正文出现，以及预留答复后至少两轮工具余量。工具规划可以优先保留已注册的只读搜索。给模型具体参数前，还要看装配后的实际正文和工具。明确的证据缺口仍优先。模型已经做过搜索或禁用搜索时，这条路径不会额外开放一次搜索。

| 准备阶段后剩余请求 | 读完后的选择 | 读完后首个请求的字节变化 |
| --- | --- | ---: |
| 2 | 留下最终答复，未计采用机会 | 6,747 → 6,747 |
| 3 | 还可做最后一次直接检查，`last_check` | 18,647 → 18,647 |
| 20 | `independent_if_needed` 变为 `inspect_uses`，附可用的字面量搜索参数 | 20,675 → 21,514 |

三个对照都没有发起子任务。宽裕组的工具清单在前两次请求都为 13,898 字节，后一次完整请求比修复前多 839 字节。再下一轮工具清单回到 12,995 字节。另一次实做检查的脚本依次调用两次 `fs.read` 和一次 `search.grep`。再次进入其他任务时只增加 1 次采用观察。禁用搜索的对照成功答复，没有贡献采用或闲置。

每轮新增回归都真实运行了两次需分别审批的 Python 注册测试。固定样例故意含有失败断言，两次均实际执行 1 条、退出码为 1。第二次的匹配失败让原建议进入反例状态。另在列出之后改动测试文件，保存被拒绝。换版后也没有把旧检查当成当前凭据。

## 交替顺序和请求开销

[请求明细](WIRE.json)来自两道新合成题。设置相反的先后顺序，比较只有纠错意见、已有一条指定追查方法两种条件。其他组还覆盖作者选择、条件式后继任务、误报和撤回。每次本地预演有 69 次建档和准备请求、27 次观察请求。脚本给出的答案已知，两个条件都能得到全对，不能从中推断采用率或质量收益。

| 组别 | 只有纠错的首包 | 带方法的首包 | 增量 | 后续调查总增量 | 建档和调查合计增量 |
| --- | ---: | ---: | ---: | ---: | ---: |
| oak，纠错组先 | 16,642 | 17,216 | 574 | 12,482 | 68,624 |
| pine，方法组先 | 16,645 | 17,221 | 576 | 12,500 | 68,652 |

单位均为发往本地中继的请求字节。后续调查包含首包。两个带方法的脚本都多花 1 次模型请求查找使用方，调查从 3 次增加到 4 次。前置的三次方法管理请求分别占 56,430 和 56,440 字节。准备阶段的余量提示也会变化，所以最后一列按各自全部请求相减。另一组独立的作者流程消耗 3 次请求、58,023 字节。它的跟进任务在相同命名会话中进行，未重复计算前序成本。

正序和逆序还分别用上版 `f5588910` 与本版比较未提议方法的请求，各 48 次调用。两次测得基线和新版本的三次首包均为 16,410、16,413、16,413 字节。仅纠错时第二次增加 137 字节，撤回后恢复。比较中的工具和设置一致，前四条消息相同。方法组与纠错组首包的工具列表摘要也相同。这些是字节级测量，不能换算成供应商的缓存命中或真实费用。

## 免费实模试验停在何处

[中断及核账摘要](LIVE.json)记录了一次全新试验。只使用已指定的 `opencode-zen-free/deepseek-v4.1-flash-free`，总计最多 34 次转发。先做本地预演，外发仅限脱离真实项目和历史的合成内容。

1. 通道检查发出 260 字节的短问题，无工具和项目。收到正确答复，状态 200，核对到唯一响应编号、指定路线、输入 650、缓存读取 0、输出 105 和现金 0。该请求不计作任务成绩。
2. 正式作者组第一条请求为 19,120 字节，收到上游 429。对应时间窗的网关状态行没有响应编号和费用。独立账本保留 23,216 输入及 3,072 输出的预留，实际用量未知。
3. 中继已关闭，无活动调用。共发两次，只有第一条能独立核账。没有重试、切换线路、退款推断或启动其他题组。没有实模正式题分数、采用率、缓存收益或总扣减结论。

实模停止后，修正了本地回归用例目录的下划线，使之符合中继账本的名称要求。`d3b0151f` 再做一次离线预演，脚本清单只差上述标签。试验入口和两个二进制相同，两次预演的八组观察请求长度逐条相同。[中断摘要](LIVE.json)分别保留这两份计划的摘要。后续补查改动使用独立构建另做本地预演，未继续实模试验。

## 实现和验证范围

| 入口 | 本次关注点 |
| --- | --- |
| [操作契约](../../../crates/agent-contracts/src/task_notes.rs) 和 [审计事件](../../../crates/agent-contracts/src/event.rs) | 操作参数互斥、字节上限、检查类型和版本关联 |
| [清单](../../../crates/agent-runtime/src/actor/project_memory/guide/methods.rs)、[决策关联](../../../crates/agent-runtime/src/actor/project_memory/guide/controls.rs)、[写入](../../../crates/agent-runtime/src/actor/task_notes.rs) | 双清单确认、单次使用、权限和来源复验 |
| [经验保留与重算](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/methods.rs) 和 [回归](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/method_tests.rs) | 绑定、退役、去重、冲突、反例和闲置 |
| [读取证据](../../../crates/agent-runtime/src/actor/project_memory/pace/methods.rs)、[决策](../../../crates/agent-runtime/src/actor/project_memory/pace/effort.rs)、[首轮提示](../../../crates/agent-runtime/src/actor/project_memory/methods.rs) | 搜索与原文的实际关联、预算和可用工具 |
| [回合记录](../../../crates/agent-runtime/src/actor/project_memory/outcomes.rs) 和 [请求装配](../../../crates/agent-runtime/src/actor/model.rs) | 仅记录实际送达和确认的提示，按最终请求预算加入可选消息 |

复核范围为上述新增模块、直接调用方、配置和相关测试。大型既有文件按相关调用路径与差异核对。下面的运行结果覆盖面更广，不表示逐行读完整个仓库。

## 怎样复跑

在 Windows 上用独立目录核对源码。Rust 1.97.1、Python 3.12.3、Node 22.22.1。工作区构建和测试使用 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0` 和 `CARGO_PROFILE_TEST_DEBUG=0`。测试解释器由 `AGENT_PYTHON` 指定。以下命令均为本地验证，不调用外部推理服务。

```powershell
cargo fmt --all -- --check
python -B scripts/ci_shard_consistency.py
cargo check -p agent-runtime --lib --offline --locked -j 1
cargo test --offline --locked -j 1 -p agent-runtime --lib guide_ -- --test-threads 2
cargo clippy --workspace --all-targets --offline --locked -j 1 -- -D warnings
cargo check -p agent-host --all-targets --locked --offline -j 1
cargo build --workspace --locked --offline -j 1
cargo test --workspace --no-fail-fast --locked --offline -j 1 -- --test-threads 2
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
python -B scripts/doc_consistency.py
```

`$binary` 为对应修订的 `agent-session.exe`，`$focus` 为同修订的 [核验适配器](../../../scripts/fixtures/verification_cycle.rs)。把该文件作为临时 Rust 2024 包的二进制入口，使用同一份源码的 `agent-compose`、`agent-runtime`、`agent-core`、`agent-workspace`，以及 `anyhow` 1 和 `tokio` 1.53 的 `rt-multi-thread`、`macros`、`net`。基线二进制 `$base`、`$baseFocus` 来自 `f5588910`。每次使用未用过的短目录 `$fresh`。

```powershell
python -B scripts/working_method_loopback.py --binary $binary --helper $focus --base $base --output "$fresh/methods"
python -B scripts/working_method_trial.py --binary $binary --helper $focus --output "$fresh/rehearsal"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $focus --base $base --base-helper $baseFocus --output "$fresh/forward"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $focus --base $base --base-helper $baseFocus --output "$fresh/reverse" --reverse
```

[本地行为汇总](CONTROL.json)列出两次执行一致的 14 组场景，每次 128 回合、430 次请求，其中 2 次为子方请求。关闭自主记忆或改用其他决策模式后，原任务和其他任务都没有收到方法提示。恢复开关时，旧经验仍在，停用期间没有增加采用或闲置。较早的 `d3b0151f` 也跑了两次 12 组场景，每次 114 回合、383 次请求。两个版本只在各自版本内核对汇总，次数没有叠加。

[完整本地矩阵](VERIFICATION.json)保留两次源码修订、输入清单摘要和各组运行摘要。每版重新从提交取出 7,382 个输入，与隔离构建逐文件一致。共享工作区原有 60 份改动均未进入提交。两版各运行 27 组既有原生脚本，包括两次请求对照。逐组核对结果中实际使用的二进制，并对原始汇总文件取摘要。运行命令对应 `python -B scripts/<名称>_loopback.py --binary $binary --output $fresh/<名称>`。`wire` 和 `wire-reverse` 对应上面的正序和逆序调用。其余脚本按以下方式传参。

- `guide_result`、`guide_stewardship`、`guide_learning`、`memory_choices`、`route_trial` 增加 `--helper $focus`。
- `agency`、`adaptive_history`、`adaptive`、`pace` 增加 `--adapter $focus`。
- `guide_result` 和 `visible_line_choices` 还分别传入各自历史比较版本的 `--base`，具体二进制摘要见验证矩阵。

两个版本各自的 Rust 工作区测试均为 4,857 项通过、35 项忽略、0 项失败。每版只统计 167 份无过滤的测试汇总，排除 9 份过滤后的嵌套汇总。每版四组 Python 套件合计通过 770 项，另有 22 项因平台、可选服务环境和 Harbor SDK 条件跳过。补查版定向运行的 42 项运行时测试通过。另用带原有改动的共享工作区执行 `cargo check --workspace --locked --offline -j 1` 通过。上述数值只反映本地运行。

## 还需要什么证据

目前缺少的是实模在什么情况下会自行提出、拒绝或修订方法，以及这样做能否减少后续错误。下一轮应使用全新合成题，保留“没必要记”“相同名称用法变化”“引用原文但解释错了”等情况。分别观察证据覆盖、最终答案、维护成本和实际扣减。持续可用的通道还需能处理含工具的实际请求，并有独立且可唯一归属的账单。短问题通过不足以确认这些条件。
