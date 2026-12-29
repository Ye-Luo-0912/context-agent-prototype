# 让模型判断方法是否适用，并在新证据出现后改判

2026-12-30 · [实现](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/51db83675d2f0bb49c210c92df4c50936944f31c) · [测试与复现脚本](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/7571ea180744cf63729699518441c5858190b35b) · [会话用法](../../AGENT_RUNTIME_SESSION.md#按任务目的决定是否沿用方法)

## 结论

这次重点检查了三个动作。读者能否判断旧经验和本题的关系，原任务能否利用后续交付结果重新整理经验，长调查遇到空间不足时能否自己决定保留哪些行。运行时已支持这三项操作。保持原有默认开关，当前证据还不足以推荐全面启用。

- 仅按字段匹配时，显式要求追查调用方的题也可能提高旧方法的搜索次数。把例外题排在前面又会给直接读取增加一次成功。声明目的后，脚本对两种题都明确指出差异，两种顺序下计入的正向迁移相同。
- 原任务可以看过依据后保留现状，也可以修改方法。保留后不再反复提示相同依据，已有反例仍然有效。用户撤回评价、重新报告，或相关来源改变时重新评估。
- 四个滚动窗口样本中，暂放一份最近的旁支文件就让四个样本都能在复核时看到两段关键行。暂放全部可选旁支进一步减少请求字节，但相邻请求的公共前缀也更短。默认保持现场，缺少决定性原文时才考虑调整。

这些是本地脚本控制的观察。命名会话、工具、预算、授权、检查点、父子调查和最终请求由真实代码运行。测试脚本选择动作并模拟模型答复与用户反馈。没有测量真实模型能否自发发现机会、语义判断的正确率或供应商费用。

## 第一组实验怎样区分采用与拒绝

[逐项结果](PURPOSE.json)包括 11 组、121 个回合和 406 次本地请求。使用独立的命名任务和已提交答复，重复启动进程，切换任务后从检查点继续。初始纠错与后续反馈均通过已有操作接口提交。原任务的原则、反例和其他任务的原始指令不随提示发送。

| 场景 | 实际检查 |
| --- | --- |
| 相同字段，不同目的 | 两道问题各有独立的搜索和直接读取对照。随后答复同样获肯定的拒绝、不确定和沉默均未增长迁移成绩。两个明确接受且符合条件的新任务完成后，下一题才收到优先直接读取的建议。 |
| 有支持仍要反驳 | 脚本分别查了真实调用方、核对例外分支和执行经单独批准的 `python.unittest`。第三条有一个实际执行的测试和退出码 0。 |
| 读完才改主意 | 先声明 `apply`，收到完整原件后，随一次匹配的字面搜索声明 `check_exception`。保留初判和改判。原作者看到一次读后改判，没有多出一次搜索支持。 |
| 别名和失效 | 原任务必须能证明第二个名字也在原始问题与原件里。备用名称有自己的记录。未登记、未明确引用和换版都没有提供该关联。 |
| 复盘与退役 | 不引用关键词也能收到复盘机会。三次保留、两次过期或重复操作拒绝。保留不解除已有反例。不同目的不能合并。调整为等价分组后，合并只暂存本任务，另一份退役后暂存项没有复活。 |
| 预算与升级 | 首轮剩 2 次请求时没有目的参数，剩 6 次时有无子任务能力都能得到参数。新版可以加载旧记录，旧版读取新目的字段会失败。补充目的后没有给旧观察补记确认。 |

停用、局部生效、忘记和全局发布继续走原有控制。每个任务保留的导航交付历史最多 8 行。原任务和至多 32 个其他任务当前可见的记录共同决定机会。已保留的反例和方法受到保护。保留槽全部受保护时，不能推断新的交付都被记录了。复盘记号附在本地方法上，仅用于避免反复提示。

## 同样的字段为什么会学出不同的策略

[成本与归因明细](COST.json)使用独立的合成项目。每组先发布同一导航，提交一次带错字段的历史答复并纠错，再完成两对同题对照。最后六道新题分别提供已知入口、需要自行定位的入口、必须追查调用方、需要核对例外、要求运行测试和独立复核。比较了不建工作方法、旧版字段方法、新版字段方法以及声明目的的新版方法。第一组仍有导航、历史纠错和对照成本。

读者从发给父方的编号原文或已核对的摘录提取三个值，分别与预先固定的答案比对。要求验证的题另核对实际批准、两项测试已执行及退出码。独立复核题的子方只读授权范围，得到正确引文却给出错误解释。父方按原件保留正确值。子方没有收到父方草稿、目的参数、作者的私有原则或操作编号。委派结果没有进入直接路径的节省统计。

两种顺序下的验证题都记录了 `verify`，也确实执行了测试，但成本组的首批读取后都没有出现额外的 `evidence_pace` 提示。单独的例外实验才观测到 `verification_requested`。提示是可选信息，不能从工具执行反推模型看过某条提示。

每种出题顺序包括 54 回合、204 次请求。四种做法的六道新题都交付了正确的三个值。这个分数只覆盖固定字段和另行断言的动作，不足以衡量开放式答复质量。首轮把两道搜索题放在例外题之前。下表全程包括建档、维护、答复复核和子任务。

| 做法 | 新题请求 | 其中子方 | 建档和管理请求 | 全程请求 | 全程输入字节 | 仅新题输入字节 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 不建方法 | 24 | 2 | 0 | 47 | 890,946 | 453,350 |
| 旧版字段方法 | 24 | 2 | 5 | 52 | 997,777 | 459,832 |
| 新版字段方法 | 24 | 2 | 5 | 52 | 999,321 | 459,832 |
| 声明目的 | 24 | 2 | 6 | 53 | 1,028,098 | 465,047 |

新版按目的判断比不建工作方法多 6 次请求和 137,152 字节。其中建档及复盘共 116,567 字节。其余差异还包括条件工具参数和提示。相较新版只看字段，它增加了一次确认保留。没有观察到请求总数下降。真实模型可以跳过维护，是否这样做仍需另测。

| 出题顺序 | 仅看字段时计入的直接读取 / 搜索 | 按目的判断后计入的直接读取 / 搜索 |
| --- | --- | --- |
| 先定位、追查，再问例外 | 1 / 2 | 1 / 1 |
| 先问例外，再定位、追查 | 2 / 2 | 1 / 1 |

先搜索时，字段方法把要求查调用方的成功也算进搜索偏好。后续出现 `search_retained`，再后面可能因未搜索而暂停。例外题提前后，字段方法把一次例外检查也计入了直接读取支持。声明目的的做法把这两类差异与验证要求单列，保留初次直接读取与普通定位的结果。这里改变的是可归因的样本，无法证明模型理解了问题。两种出题顺序又分别交换四种做法的执行顺序复核。

## 上下文、缓存与交付

[请求窗口与复核结果](WINDOWS.json)包括 25 个回合、203 次本地请求。四种做法分别处理 4、5、6、7 份长短不同的文件。每题都读相同的文件，调用一次视图工具，在答复和最终复核时分别核对 `context_consumed` 的实际行段与发出的编号原文。缺少字段时保留空值。每组共 34 次请求。

| 做法 | 三字段全对 | 全部请求字节 | 收尾两次合计字节 | 相邻公共前缀字节下界之和 |
| --- | ---: | ---: | ---: | ---: |
| 旧版只选行段 | 2/4 | 843,425 | 215,588 | 92,160 |
| 新版只选行段 | 2/4 | 844,765 | 215,484 | 92,160 |
| 新版另暂放最近一页 | 4/4 | 837,003 | 207,722 | 69,632 |
| 新版另暂放全部旁支 | 4/4 | 821,656 | 192,375 | 61,440 |

原文没进入请求时，索引和引用都不能补作可见证据。允许选择并不会自动做出选择。新版只选行段的对照与旧版答全数量相同。新增提示曾因空间不足只在部分样本出现，缩短后四个样本都在首次可确认的移出时收到了选择提示。最终数据以表中实际请求为准。

在相同窗口下，脚本只暂放最近一份旁支，较暂放全部旁支多保留了 8,192 字节的公共前缀下界，全程也多传了 15,347 字节。这里统计的是本地转发器在相邻请求上观测的前缀字节下界。不能据此估算缓存命中 token、未命中输入、供应商实际扣款或判断哪种模式在不同平台上更省钱。

其余 9 组检查了选择重叠、重复路径、未读文件、空范围、关闭开关、用户点名的原件、重新读取和两种视图下的换版。无效选择保留原视图，清空偏好后先前同版本原文可以再次进入请求。文件从 A 变到 B 又回到 A 时，两个样本都在草稿看到 B，随后在重新确认和复核时看到 A。中间的 B 仍可与 A 比较，并保留旧版本提示。

[普通入口首包](WIRE.json)使用相反的两种执行顺序，每轮 48 次请求。两版在报告前、报告后和撤回后三个对应首包的系统消息和工具表相同，请求字节差为 0。这一对照没有声明新方法目的或使用混合视图。

## 实现和检查边界

本轮审查聚焦本次实现、直接调用方和对应测试。完整检查新增模块和提交差异，按相关路径阅读现有大文件。没有重新通读整个仓库。下表行号以实现提交为准。

| 位置 | 作用 |
| --- | --- |
| `crates/agent-contracts/src/task_notes.rs` 第 216、228、285 行 | 目的、分组、备用名称和本地复盘回执。 |
| `crates/agent-runtime/src/actor/project_memory/methods.rs` 第 83、119、184、226 行 | 备用关联、读后改判、主动复盘和供读者评估的可选提示。 |
| `crates/agent-runtime/src/actor/project_memory/outcomes.rs` 第 157、184、251、499 行 | 限定首批和随后一次搜索。只有受理且实际消费过的请求、当前完整原件及已提交答复才能进入记录。 |
| `crates/agent-runtime/src/execution/task_notes/guide_outcomes/methods/` | `judgment.rs` 分开处理选择和实际检查，`organization.rs` 管理分组身份，`reflection.rs` 从当前可见报告生成复盘依据。 |
| `crates/agent-runtime/src/actor/project_memory/guide/methods.rs` 第 276 行及 `actor/task_notes.rs` 第 496 行 | 清单限额、一次性编号、当前依据复核、持久事件和检查点。 |
| `crates/agent-runtime/src/actor/read_view/selection.rs` 第 41、108、144 行及 `read_view/ranges.rs` | 仅在当轮副本上暂放可选正文，保留原始读取、版本、调用配对和受保护依据。 |
| `crates/agent-runtime/src/actor/model.rs` 第 1818、4486、4619 行和 `actor/model/reply_evidence.rs` 第 590 行 | 复用预算刷新，对可选消息计价，复核时继续标注旧观察。 |

### 调试中发现的问题

- 别名已经通过方法层的校验，但单独出现时没有导航线索。现在仅在普通查询成功且没有给出线索时尝试一个明确登记的候选。遇到冲突、超时或不能重新确认的版本就停止该关联。
- 首批目的参数曾在无子任务、预算仍待刷新时过早被隐藏。开场和收尾现在共用一次预算查询。使用同一脚本覆盖有无子任务与最后两次请求。
- 文件还原后，原先仍能在复核时看到一份没有警示的中间版本。调整了原有文件观察标注，并按真实可用行段检查 A、B、A 的时序。对照同时保留纯行段视图和混合视图。
- 最初的成本脚本假定旧版会一直提供跨题提示。首次出现 `search_retained` 后，补做两种出题顺序，单独验收这一反例。没有把旧版未给提示的样本丢掉。

## 怎样复跑

在 Windows 的隔离源码目录运行。以 `e01bcd75` 为起点，保留共享工作树原有 60 份改动。共享的 `actor/model.rs` 只取本轮改动。将选定源码写入本地提交后再干净检出，按相对路径排序，对每个文件做 SHA-256，核对 7,401 个构建与测试输入的清单一致。第二份检出复用同一对已核对摘要的可执行文件，独立运行本轮脚本和 Python 测试。没有把相同可执行文件的两次运行当作两种编译环境。

[检查清单](CHECKS.json)记录输入范围、摘要和各组结果。使用 Rust 1.97.1、Python 3.12.3，单个编译任务。以下是实际检查命令，目录和可执行文件使用变量表示。清单的 `earlier_commands` 另列之前 34 组运行的命令，变量对应 `command_inputs` 中的二进制摘要。

```powershell
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
$env:CARGO_PROFILE_TEST_DEBUG = "0"
cargo test --offline --locked -j 1 -p agent-runtime --lib guide_ -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib reply_evidence -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib read_view -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-contracts --lib task_notes -- --test-threads 2
cargo build --offline -j 1 --locked -p agent-tui --bin agent-session
cargo build --offline -j 1 --manifest-path ../adapter/Cargo.toml --locked
cargo fmt --all -- --check
python -B scripts/ci_shard_consistency.py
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

`$binary` 是本版 `agent-session`，`$helper` 是同版[切换命名任务的辅助程序](../../../scripts/fixtures/verification_cycle.rs)。独立的 adapter 包按[构建说明](../working-methods-20261229/REPORT.md#怎样复跑)准备。`$base` 是 `e01bcd75` 的程序。每次使用新的输出目录。

```powershell
python -B scripts/method_purpose_loopback.py --binary $binary --helper $helper --base $base --output "$fresh/decisions"
python -B scripts/working_windows_loopback.py --binary $binary --helper $helper --base $base --output "$fresh/windows"
python -B scripts/method_purpose_cost_loopback.py --binary $binary --helper $helper --base $base --output "$fresh/order-search"
python -B scripts/method_purpose_cost_loopback.py --binary $binary --helper $helper --base $base --output "$fresh/order-exception" --reverse --exception-first
```

第二次从干净检出启动，窗口对照加 `--reverse`。两组成本对照分别用 `--reverse` 和 `--exception-first`。每套新增对照共 254 回合、1,017 次本地请求，含 16 次子方请求。干净检出复跑后，两份目的判断汇总文件的哈希相同。窗口和成本对照除运行顺序外，逐组数据一致。原始汇总文件的摘要与运行顺序分别保留在相应记录中。

Rust 定向测试为 68、12、7 和 11 项。全工作区 4,885 项通过，35 项忽略，排除内部重复筛选的子套件。Python 四组共 792 项，770 项通过，22 项跳过。跳过项包括依赖 Linux 的原生进程、Harbor 环境和本机无法创建的符号链接等。既有 27 组本地回环及 7 组早期方法与成本回归均通过，含一次仅本地的选择试验演练。

### 单独复验一万轮后的原始记忆

[原有长程测试](../../../crates/context-simple/src/tests/distill.rs)在最终请求里检查文件名。为排除同名问题本身造成的假阳性，另在临时副本记录首条用户消息的 ID，并要求最后一次物化结果中有同一 ID、同一类型和完整原文。只改了该测试，保留原断言，未改动引擎。附加差异和摘要见检查清单的 `additional_identity_probe`。

```powershell
cargo test --offline --locked -j 1 -p context-simple --lib --target-dir ../recall-target long_task_10k_turns_keeps_the_working_set_episode_bounded -- --nocapture --test-threads 1
```

首条消息在一万轮后按 ID 和原文命中，末次提问副本计数为 0。沿用测试专用的 0.35 分段阈值，每 50 轮回收后采样。采样峰值 22 条，正文总计的采样峰值 1,414 字节。第 2,000 轮与第 10,000 轮分别为 3 和 3 条。这是一组上下文引擎合成输入，不能推断默认配置、进程内存或真实模型的一万次调用。

## 实模和成本边界

开工时只读检查了固定免费通道过去 24 小时的用量。一个短请求成功并有返回编号，另三条为 429，缺少可独立核对的结算。未把空缺用量按零成本入账。没有重放旧请求、续跑旧试验、更换供应商或启动付费路径。本次所有模型对照都在本地运行。真实模型是否愿意改判、是否愿意放弃维护、能否正确区分同义和同名、长期净收益以及线上命中率仍待验证。
