# 什么时候值得把一次纠错记成经验

2026-12-29 · [选择与对照实现](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/7c2db4ed22534f94bfda673c602c30ff6cabf377) · [操作说明](../../AGENT_RUNTIME_SESSION.md#判断一条经验是否值得保留)

一条用户纠错值得核实，未必值得写成长期方法。新版本允许模型直接回答而不做额外记录，也可以说明为什么暂时不记、给旧方法缩小适用范围，或者根据后续交付决定是否还要查调用方。默认仍关闭，在有检查点、可确认来源的共享命名会话中沿用 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_DECISION_NOTES=deliberate`。

最重要的结果来自两种不同的比较。八次重复调查后，按后续结果调整比每次都搜索少用了 8 次模型请求。已知应该读哪些原件时，直接读取又比自适应流程少了 5 次请求。所有选择和评分对照均使用本地脚本。真实模型在作出第一次选择前就遇到了限流。

## 模型如何参与

| 选择 | 实际效果 | 核实方式 |
| --- | --- | --- |
| 直接回答 | 没有写入，不把沉默记成拒绝 | 无 `GuideLearningChanged`，不生成方法或放弃记录 |
| `skip_method` | 只停止从同一条依据重复邀请原任务建档 | 查看 `method_decision`、依据回合、评价修订和检查点持久事件 |
| `remember_method` | 保留可检验做法，可用 `when_quoted` 限定第二个名称 | 两个名称都来自原问题和完整原件。其他任务要再次引用这两个名称 |
| 修订或退役 | 遇到反例时更改条件，或停止分享旧做法 | 新修订关联被替换的操作，单独退役不改变原始交付评价 |

一次性问题、证据不足、成本过高、已有覆盖分别对应 `one_off`、`uncertain`、`costly`、`already_covered`。放弃只保存有类型的决定和依据，不新增私有正文。原任务仍可通过新的清单主动重新考虑。已有方法需走修订或退役。模型没有权限把自己的答复评为有效。

其他任务的观察只在同一发布身份、输入版本、所需配方和证据范围内聚合。只看保留窗口中的任务，按任务去重。暂停、限本地、忘记和评价撤回继续生效。私有解释只留在原任务，避免将原问题、原答复或操作者的判断文字带入其他任务。方法提议和复核仍使用可选的用户角色消息。RuntimeActor 保留编排权，Core 的授权、提交和恢复职责没有变化。

## 先看到复用统计，再决定是否列出笔记

最初实现把其他任务的计数放在了 `method_review` 清单里。为了决定是否值得花调用成本，模型得先花一次调用。新增回归在 [首个版本](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/7c2db4ed22534f94bfda673c602c30ff6cabf377) 上复现了这一点。读者对照还表明，专门为放弃建档而先核实、列出、编辑、再作答，本身也有不小的成本。

[调整后的版本](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/20fe7fb73015dbe5d5cee4f34e4cc986e85e79ab)在原任务首次有机会建档时就提供 `working_method.same_pages_and_names`。直接统计本次决策已收集的同版样本，不额外读取项目或加载另一份会话历史。其他任务数、得到肯定的任务数、发生纠错或检查失败的任务数分列。对同一任务只计一次，反例优先。没有明确引用到匹配名称时，不给出统计。需要核对已注册检查时，配方和项目版本也必须一致。

同样的有意误报场景中，脚本还没有列出笔记，第一次邀请就能看到其他匹配任务数为 0。这条固定动作路径只用了 1 次请求、0 次工具调用完成答复，没有留下放弃决定。另一个任务交付后再看，其他匹配任务数为 1，未评价的交付没有算成好评。该场景的首包从 18,347 变为 18,345 字节，工具清单等长。这个差值来自精简邀请文字并增加结构化计数。计数只覆盖现有保留窗口，不能用 0 预测未来是否还会重复。

## 先证明两次调查可以比较

这次只在追查使用位置的 `trace_uses` 方法上比较是否可以暂缓搜索。比较不会推广到运行检查、不同问题或不同版本的文件。

1. 两个其他任务都确实收到同一份方法建议并提交答复。必须同题、同版且最终可见的完整页面一致，两个任务不同，参与者不能是方法作者。
2. 两边都直接批读原件。一边额外做一次可核对的字面量搜索，另一边不搜索。名称在至少两份正文中出现。额外工具、其他导航路径、验证回执、部分页面、收尾方式不同和无法唯一配对的样本均不能建立省调用依据。
3. 两边都得到操作者的 `worked`，而且直接读实际减少模型决策、调用批次和工具次数，才可能得到 `working_method.start_with=originals`。不比较答案文字，也没有把相关性解释成因果关系。
4. 再次遇到原问题时，完整原件到达后要再比对证据摘要。显式缺口、当前约束和答复预算优先。若确有重要分歧，仍可在工具、范围和预算允许时独立复核。普通答复不关闭持久任务。
5. 依建议直接读取的结果单列，不算被动闲置。后来如果被纠错，停止省调用建议。恢复搜索时可以说明同题未搜索的答复曾出错。原任务会看到 `read_first_corrected`，无需把这次错误归到并未采用的搜索方法上。

[行为回归](CONTROL.json)覆盖 5 组、54 个回合、165 次本地请求。先搜索组用了 4 次模型决策，直接读组用了 3 次。两个后续任务各用 3 次决策并获肯定。随后故意答错一个字段，加入纠错后又回到核查使用位置，原任务据此收窄范围。反序对照撤回一项关键评价，确认建议停止。重新给出相同评价时，控制回合和评价版本形成新依据，不能沿用旧的节省成绩。另测了清单后换版、旧候选重放、同名不同用途、误报、放弃后重新考虑和新旧检查点读取。

## 把建档和复核也计入成本

[八次重复的完整账本](COST.json)每轮包含三个独立命名会话。对同一合成题，用相同原件建立一次导航和纠错历史，再安排一次搜索加合读、一次直接合读，最后重复八次。所有后续答案从实际可见的原件提取，核对三个字段。每组都核对问题和最终原件摘要一致。正序与逆序各运行一遍，每遍 40 个回合、138 次本地请求。固定搜索组没有给那次省去搜索的答复添加肯定评价。自适应组给两个独立交付都加了肯定评价。只保留纠错意见的对照组无需管理方法，后续直接读取已知文件。

| 后续策略 | 管理请求 | 八次重复的请求数 | 八次重复的请求字节 | 全程请求数 | 全程工具调用 | 全程请求字节 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 直接读已知原件 | 0 | 24 | 461,518 | 40 | 28 | 761,667 |
| 固定追查使用位置 | 5 | 32 | 630,543 | 53 | 39 | 1,028,564 |
| 根据后续结果先读 | 5 | 24 | 466,598 | 45 | 31 | 864,899 |

八次重复本身比固定搜索少用 8 次请求、163,945 字节。为自适应方法建档和复核共用 5 次请求、95,997 字节。累计到第 4 次时少发 81,970 字节，到第 5 次达到 102,463 字节。在这个固定题目和固定动作下，第 5 次是按请求次数和字节分别计算、足以覆盖一次建档及一次复核的最早位置。

完整流程已经计入各自的管理成本。自适应比固定搜索少 163,665 字节，比直接读已知原件多 103,232 字节。自适应和固定搜索两组管理请求数相同，但复核文本大小有差异。这个示例没有证明一条经验复用五次就能普遍回本。

`later_decisions_avoided` 是对照中观察到的模型决策差值。`list_and_edit_calls_at_least` 是每个修订至少需要的一次列出与一次编辑所产生的工具调用数。实际建档还包括答复，之后复核还会有新请求。两种计数不能直接相减。上表按完整请求记录计算，未将工具调用数当作实际扣减。

## 模型有机会放弃时的对照

[六组独立对照](CHOICES.json)采用两道全新合成题。第一题的历史答案有一处错误。第二题的历史答案全对，操作者仍给出需要纠正的评价。每题都有只保留报告的读者组，以及两次使用同样提示的建档决策机会，第二题交换顺序。只有本地预演指定一个作者保存、另一个作者放弃。外部试验只按实际持久事件分类，允许什么也不记。

初次预演发现，直接把作者未用完的请求留给读者会改变工具可见性。在同一命名任务中更换账本又会触发预算恢复保护。最终保留单一累计账本，按组分配上限，记录读者开场的剩余额度。六个本地读者都从 4 次剩余额度开始。实模若提前结束，剩余额度不同的组会显式标为不匹配。

| 题组与动作 | 历史答对字段 | 作者请求字节 | 读者首包字节 | 读者请求字节 | 含历史准备的总字节 |
| --- | ---: | ---: | ---: | ---: | ---: |
| fern 只报纠错 | 2/3 | 0 | 16,629 | 53,591 | 226,156 |
| fern 保留方法 | 2/3 | 83,629 | 17,231 | 66,109 | 322,016 |
| fern 明确放弃 | 2/3 | 83,419 | 16,629 | 58,273 | 313,970 |
| dune 明确放弃 | 3/3 | 83,478 | 16,629 | 58,282 | 314,060 |
| dune 保留方法 | 3/3 | 83,684 | 17,231 | 66,121 | 322,105 |
| dune 只报纠错 | 3/3 | 0 | 16,629 | 53,600 | 226,187 |

每遍 90 次请求。每道题的三组读者都看到了同范围原件。预演脚本直接返回预设的三个正确字段，分数只用于检查判分器，不能衡量模型能力。保存或放弃的作者都先读原件，再列出、编辑、作答。明确放弃会抑制同一依据上的后续邀请，但也有真实的管理成本。没有必要重访时直接回答更省。

同题的读者首包工具清单摘要相同。明确放弃与仅纠错的首包等长。放弃后读者在后两次请求都多出 `context.manage`，每次含分隔符多 2,341 字节，共 4,682 字节。记录实际工具变化，未为得到相同前缀而隐藏需要的工具。

另用新旧版本正序、逆序各做 48 次请求。没有新增方法决策时，两版测得的三个首包为 16,410、16,413、16,413 字节。只加纠错意见时第二个首包增加 137 字节，撤回后恢复。工具和设置相同，前四条消息一致。这里记录的是序列化大小和前缀条件，不能据此计算实际缓存命中率。

## 实模验证停在第一条请求

[中断与核账摘要](LIVE.json)对应 `7c2db4ed` 的新题。使用固定的 `opencode-zen-free/deepseek-v4.1-flash-free`，只允许本地网关、独立响应编号、指定路线和零现金记录。总上限为 40 次外发。作者组放行前，第一题需要完成至少两次可独立核账的实际请求、成功使用工具并交付。没有沿用以前失败的试验目录。

准备历史的 9 次请求全部走本地脚本。正式读者的第一条请求长 16,629 字节，上游返回 429。两份账本的请求摘要一致。时间窗内只有一条对应状态记录，没有响应编号和费用，未能独立核账。输入 20,725、输出 3,072 是未结算预留。没有实际交付、模型评分或作者组请求，也没有重试、切换供应商或继续剩余题组。项目文件未改动，中继已关闭。后续修订只做了离线复跑。

## 代码和复现

| 位置 | 本次改动 |
| --- | --- |
| [工具契约](../../../crates/agent-contracts/src/task_notes.rs) 与 [持久事件](../../../crates/agent-contracts/src/event.rs) | 放弃原因、限定名称和依据身份 |
| [清单](../../../crates/agent-runtime/src/actor/project_memory/guide/methods.rs)、[单次候选检查](../../../crates/agent-runtime/src/actor/project_memory/guide/controls.rs)、[写入](../../../crates/agent-runtime/src/actor/task_notes.rs) | 在有限清单中保留可操作行，复验原件和版本，经现有写入路径持久化 |
| [交付样本](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/methods.rs) 和 [对照计算](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/value.rs) | 按当前可见依据重算结果、撤回和后续表现 |
| [入口](../../../crates/agent-runtime/src/actor/project_memory/methods.rs) 与 [首次批读后](../../../crates/agent-runtime/src/actor/project_memory/pace/effort.rs) | 当前任务独有的可选建议，保留证据缺口与最终答复 |
| [新增单元回归](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/method_tests/value_tests.rs) | 拒绝不匹配、伪造、重复或缺页的对照，核实旧评价失效和新决定可撤回 |

源码检查覆盖新增模块、直接调用路径和相关契约。既有大型模块按涉及的函数和差异核对。工作区测试覆盖的范围更广。

## 本地复现

分别从两个源码提交提取 Cargo 工作区、脚本和必要的 CI 输入。每次 7,387 个文件，逐文件摘要与各自隔离构建输入一致。共享工作区原有的 60 份修改均未提交。使用 Windows、Rust 1.97.1、Python 3.12.3 和 Node 22.22.1，`CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`。复用了本机已有的 Cargo 编译缓存，复跑使用新的输出目录。

```powershell
cargo fmt --all -- --check
python -B scripts/ci_shard_consistency.py
cargo test --offline --locked -j 1 -p agent-contracts --lib task_notes:: -- --test-threads 2
cargo check --offline --locked -j 1 -p agent-runtime --all-targets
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

以下命令均可离线运行。`$binary` 为对应修订的 `agent-session`，`$helper` 使用同版[测试辅助程序](../../../scripts/fixtures/verification_cycle.rs)，编译方式沿用[上次记录](../working-methods-20261229/REPORT.md#怎样复跑)。八次重复任务加上两次对照和原任务一共需要 11 个任务，原来测试辅助程序只允许 8 个。为完成对照，将这个辅助程序的上限调整为 11，继续核实每次切换前后的精确数量。生产配置没有修改。基线 `$base` 和 `$baseHelper` 来自 `153f554f`，上次方法升级检查使用更早的 `$legacy`，对应 `f5588910`。每次指定新的短路径 `$fresh`。

```powershell
python -B scripts/method_value_loopback.py --binary $binary --helper $helper --base $base --output "$fresh/value"
python -B scripts/method_cost_loopback.py --binary $binary --helper $helper --output "$fresh/forward"
python -B scripts/method_cost_loopback.py --binary $binary --helper $helper --output "$fresh/reverse" --reverse
python -B scripts/method_choice_trial.py --binary $binary --helper $helper --output "$fresh/choice"
python -B scripts/working_method_loopback.py --binary $binary --helper $helper --base $legacy --output "$fresh/prior"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $helper --base $base --base-helper $baseHelper --output "$fresh/wire"
python -B scripts/guide_result_wire_loopback.py --binary $binary --helper $helper --base $base --base-helper $baseHelper --output "$fresh/wire-reverse" --reverse
```

[本地矩阵](VERIFICATION.json)逐项保存两版源码与各脚本运行摘要。除以上两次前缀比较，另 25 组原生回归沿用[上次的参数约定](../working-methods-20261229/REPORT.md#怎样复跑)。用 `cargo check --workspace --locked --offline -j 1` 单独检查带原改动的共享工作区。

| 本地版本 | Rust 通过 | Rust 忽略 | Python 通过 | Python 环境跳过 | 既有原生回归 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 7c2db4ed | 4,864 | 35 | 770 | 22 | 27/27 |
| 20fe7fb7 | 4,865 | 35 | 770 | 22 | 27/27 |

两版均无本地测试失败。每版统计 167 份完整 Rust 汇总，排除 9 份带过滤条件的嵌套汇总。Python 跳过项涉及 Linux、Harbor SDK、符号链接和可选服务环境。最终版本另外通过 49 项运行时定向检查和上一阶段 128 回合、430 次请求的工作方法回归。原生回归包括子任务引用正确但结论有误、父方自行核对、长任务冷恢复和来源变化。新增的结果比较只针对直接查找与直接批读，未把子方的推理成果计作父方省下的成本。

## 怎么看这些结果

只需一次调查且已知原件位置时，模型完全可以直接回答。问题反复出现、需要反复搜寻，或者漏查会造成重要错误时，才值得进一步查看已有记录。接下来应在能够持续接收含工具请求且能核清扣减的通道，用全新问题观察模型是否会主动做出这些选择。还要分别测量改写问题、历史答案本来就正确和中途切换模型的情况。保留原始未结算记录，不接续已停止的试验。
