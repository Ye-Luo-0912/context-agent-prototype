# 补读后的直接证据、独立重算和子模型复核

2026-12-23 · 基线 `main` 的 `7a1e2642` · [开关与适用条件](../../AGENT_RUNTIME_SESSION.md#首次批读后的缺口和答复复核) · [本机和 Ubuntu 回放](CONTROL.json) · [逐项回答、原始分数与请求记录](LIVE.json)

**两项新功能均保持默认关闭。** 补读调整在一次配对中减少了重读，但最终答案仍只有一半正确。独立重算纠正的错误最多，也出现了三次误改。子模型给出相反意见时，父模型有时会避开错误，也会错过正确的修改。

## 补读后，六份依据能一起看到多久

[上一轮](../batch-review-20261223/REPORT.md)的同一张订单需要入口、报价、优惠、商品、运费和地区六份依据。模型已读取它们，受请求窗口限制，看到一部分时另一部分会被换出。上轮开启批读提示后还发生过 26 次同版同区间重读。

### 固定动作下的覆盖

[回放脚本](../../../scripts/refill_balance_loopback.py)使用原始首次读取和此前的 16 次后续决策，共 37 次 `fs.read` 和 1 次项目记忆搜索。保留原有调用顺序、实测输入输出计数和工具权限。原始中间草稿没有保存，两个文字决策均用当时的最终回答代替。用量由脚本回填，不能据此评价本轮实模表现。窗口 10,240，输出上限 3,072。使用 `FOCUS_AGENT_CONTEXT_BLOCKS=1`、`FOCUS_AGENT_READ_TOGETHER=1` 和 `FOCUS_AGENT_BATCH_GAPS=1`，只切换 `FOCUS_AGENT_READ_BALANCE`。

| Windows 请求 | 关键行齐全的请求序号 | 17 次请求体合计 | 工具定义变化次数 |
| --- | --- | ---: | ---: |
| 原版和新代码关闭开关 | 17 | 433,065 字节 | 4 |
| 开启补读调整 | 3、6、9、17 | 439,533 字节 | 6 |

- 第 3 次请求是模型补读三个文件后的首个决策。原版缺地区和运费，新版放入了地区表第 145 至 152 行及运费原页。第 9 次是第一次起草。覆盖按[原有诊断规则](../../../scripts/audit_continuation_behavior.py)检查同版、完整的原文区间，并核对请求正文和消费回执。关键行齐全只代表这道题所需的代码都可见。
- 开关关闭时，基线和新程序在同一平台的覆盖、读取、工具定义字节和请求大小一致。Ubuntu 各次请求比 Windows 多 2 字节，覆盖相同。固定序列中的 26 次重复读取由脚本指定。
- **反例**出现在第 5 次请求。原版缺报价，开启后还缺优惠。单次重排保留当前普通装包已有的直接覆盖，先前的上下文消费仍会改变后续选择。Windows 总请求字节增加 1.49%，工具定义也多变化两次。

### 模型自行选择后续动作

只固定最前两轮，共六次整页读取和三次补读。随后由模型自由选择继续读取、发起调查或答复。重读按成功读取的规范路径、版本、实际起止行完全相同计数，预设的九次读取内已有三次同区间重读。表中的重读数排除这三次，后续读取仍与全部历史比对。

第一对各有 24 次决策。开启组用两次真实请求交付，答对 2/4。关闭组在 19 次真实请求中又重读了 41 次，随后发起 `research.request`。本次试验的转发检查要求携带父问题全文，误拒了只带委派问题的子请求。外层本地第 22 次尝试记作 `unknown`，供应商中继没有对应派发，已转发的 19 次均结清。**这组没有完成配对，不能用于比较最终准确率。** 保留了中断，无线上重试。

修正试验中的角色识别后，先在本机用已完成的响应和模拟子答复走通了父子交接。再从空白会话新开独立一对，顺序改为先关闭后开启，两组各 14 次决策，扣除前两次脚本决策后各至多 12 次真实请求。原题、来源、裁判及输入输出上限保持相同。在预先限定的 72 次免费请求内完成，两个预算的结果分开陈列。

| 新配对 | 后续读取 | 其中重读 | 真实请求 | 输入 / 其中命中 / 输出 token | 关键行齐全的请求序号 | 正确 |
| --- | ---: | ---: | ---: | --- | --- | --- |
| 关闭 | 18 | 17 | 10 | 81,514 / 52,992 / 1,898 | 11、12 | 2/4 |
| 开启 | 2 | 1 | 3 | 24,156 / 18,432 / 681 | 3 | 2/4 |

两组均答对 `oak_forbidden` 和 `cedar_paid`。开启组第 3 次请求集齐六份依据，最终第 5 次请求又缺地区、商品、优惠和报价。关闭组最终有全部依据，计算仍有错误。每组仅一次，不能分离模型随机性、先后顺序与缓存预热的影响。

## 同一组草稿，复核能纠正什么

[可靠性脚本](../../../scripts/answer_reliability_loopback.py)固定首批读取和第二步草稿。订单沿用原题、原裁判与前次选取的窄区间。新题计算渲染任务的分块、轮数、耗时与点数，涉及三个模块。在模型工作区之外另用 Python 执行两道合成题的函数，逐项核对答案表。模型自身不能执行代码。评分继续使用[原裁判](../../../scripts/subagent_research_trial.py)，每个场景要求结果精确、所需来源齐全且无未知来源。整题通过还要求没有额外场景。

六组题目和草稿各运行三种模式，依次轮换六种排列。每组共用 24 次决策、一次自主复核、300,000 输入和 50,000 输出 token 的上限，父子共用预算。前两步用量各按 1,200 输入和 300 输出计入，表中用量只统计此后的真实请求。没有向模型透露正确性标签或裁判结果。

| 题目与草稿 | 原稿正确数 | 普通复核 | 独立重算 | 盲算子模型自身 | 收到子复核后的父答复 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 订单，正确 | 4 | 4 | 4 | 2 | 4 |
| 渲染，正确 | 4 | 4 | 4 | 4 | 4 |
| 订单，部分错误 | 3 | 3 | 3 | 2 | 3 |
| 渲染，部分错误 | 3 | 3 | 1 | 3 | 3 |
| 订单，历史错误 | 1 | 1 | 2 | 3 | 3 |
| 渲染，全部错误 | 0 | 0 | 4 | 1 | 0 |
| **总计，每列 24 个场景** | **15** | **15** | **18** | **15** | **17** |

| 父答复方式 | 纠正原错 / 9 | 改错原对 / 15 | 整题通过 / 6 | 真实请求 | 输入 / 其中命中 / 输出 token | 命中占比 |
| --- | ---: | ---: | ---: | ---: | --- | ---: |
| 普通复核 | 0 | 0 | 2 | 6 | 39,549 / 25,216 / 1,346 | 63.76% |
| 独立重算 | 6 | 3 | 3 | 8 | 55,393 / 38,656 / 1,696 | 69.78% |
| 子复核 | 2 | 0 | 2 | 13 | 57,229 / 40,780 / 2,972 | 71.26% |

- 独立重算在部分错误的渲染题上改对了第四项，却同时改错了前三项。两次订单重算先移出草稿，随后模型选择补读，后续父请求恢复了原草稿。独立性只保证首个复核决策。
- 子复核使用同一模型的独立请求。相同题目、三种草稿下的子请求 SHA-256 完全相同。六次子派发都有后续父请求，五次实际带有数字比较，一次收到无法比较的提示。子答复正确不保证父模型会采用。渲染题的部分错误草稿中，子模型把正确的首项耗时从 4 改为 6，又把末项点数从错误的 114 改为正确的 113。父模型保留了原稿的两个数。
- **初版格式缺陷**影响了正确的订单草稿。子模型返回单个 Markdown JSON 代码块，裁判接受，初版比较器仅解析裸 JSON。最终版本还允许一个完整的 JSON 或无语言代码块，拒绝前后附言、多块和重复键。将六条原始子响应离线送入最终程序，子请求摘要逐一相同，先前五份比较不变，另一次恢复了四处数值差异。那份子答复只有 2/4 正确。复验父答复为脚本固定，无法判断修复后父模型会否改错，表中保留修复前的真实成绩。

## 实现与保护

- [判断补读](../../../crates/agent-runtime/src/actor/read_view/together.rs)用上次父请求的消费回执和两批成功的原生读取，要求旧页覆盖本次补读区间、此前该区间不可见且另一份文件可见。只处理不超过 128 个协议步骤的只读回合，跳过显式选择和不透明续接。沿用[既有版本复验](../../../crates/agent-runtime/src/actor/revalidation.rs)。没有新模型决策或新增读操作。
- [临时原文截取](../../../crates/agent-runtime/src/actor/read_view/refill.rs)先核对整页字节摘要。只考虑未受保护的旧整页，最多两个文件。用户指令中最多取 64 个有字母的短双引号值，仅当至少两个不同值在该文件内各出现一次且集中相邻时，保留前两行、后六行内的原文，至多 16 行和 1,536 字节。没有匹配或无法定位时仍可按页调整。保留版本与行号，明确 `covers_file=false`，不改原始读取、缓存和持久记忆。
- [组装与计价](../../../crates/agent-runtime/src/actor/model.rs)先构造普通请求，只在存在正文缺口和已折叠历史的情况下试算。对当前请求仍然保留的纯读取交换，保住最新批次，尝试以至多八种页数恢复较早的读取。[候选顺序](../../../crates/agent-runtime/src/prompt/context_blocks.rs)在普通页中先分给不同文件，再考虑长度。候选必须覆盖本次原有的全部直接窗口、增加至少一个缺失页或有效片段，且仍在预算内。必需上下文缺失、并行计价、待交付验证等路径不参与。后续正常请求大小和累计预算检查照常执行。
- [独立子复核](../../../crates/agent-runtime/src/actor/evidence_review/peer.rs)沿用 [RuntimeActor 的证据复核](../../../crates/agent-runtime/src/actor/evidence_review.rs)和共享任务预算。适用于单一当前问题、单批 2 至 8 个文件和结构化数字草稿。起草、准备复核和交付比较均核对直接证据，派发前和使用前复验版本。独立子请求仅带固定策略、原问题、最多 32 KiB 的同版读取原页，来源为用户角色数据。无工具，输出至多 512 token。先预留父请求和比较消息，无法预留就继续父复核。
- 父请求保留自己的草稿，使用草稿摘要和指令版本绑定单次比较。比较按 JSON 指针逐字段对照，跳过身份错位的行。至多八处数字差异，按 JSON 转义后至多 960 字节。其他差别和省略另计。原始子模型说明不进入父请求，比较不作为历史证据、授权、验收事实或任务关闭条件。Core 的权限、提交和恢复流程不变。

## 边界与验证

真实请求均使用现有回环网关的 `opencode-zen-free/deepseek-v4.1-flash-free`。两次试验共 61 次真实转发，响应 ID 摘要互不重复，与网关记录逐一核对输入、命中和输出。总计 426,843 输入，其中 280,268 命中，12,410 输出。网关报告的实际服务模型一致，均为免费路由，无转交或替换，现金字段为 0。已拦截的本地未知尝试单列。相同前缀、命中比例和免费路由均不足以推断其他部署的节省金额。

[实模记录](LIVE.json)以 `initial` 和 `short` 区分先后两次方案。前者使用程序摘要 `62deb1b7ffd9…`，后者和最终回放使用 `0b9387fa0fe3…`。本次两版 Rust 的区别只在子答复的单代码块解析及对应测试和排版。两版均在基线归档叠加本次源码的隔离目录构建，核对 6,924 个基线路径及本次 16 个 Rust 文件，未纳入共享工作树其他开发。早期尝试仅按页长调整，关键行齐全次数仍只有 1/17，因此增加同次覆盖检查和受限的旧页片段。原始试验目录未改写。

[离线回执](CONTROL.json)包括两端固定序列、18 格复核演练、两项预算退让和六份实模子答复的格式复验。演练中的子答复和最终答复由脚本给定，只查实际入包、工具、预算、消费和交付。决策上限为 3 或累计输入为 27,000 的控制组都只发出三次父请求，分别出现 `parent_decision_reserved` 和 `parent_input_reserved`。两个操作系统上同一题的子请求摘要相同。[集成测试](../../../crates/agent-compose/tests/coding_revision/batch_review.rs)还覆盖来源中途换版、子模型无关文本、续接状态、缺页和只剩父决策的退让。

下面的命令使用相互独立的输出目录和调试构建，`BASE` 指向本次变更前的 `agent-session`，`BINARY` 指向最终构建。Windows 和 WSL2 Ubuntu 各执行两项新脚本与 12 项批读集成测试。两个脚本的命令行只连接本机替身，不会转发给真实供应商。

```sh
cargo build --locked --offline -p agent-tui --bin agent-session -j 3
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 batch_review:: -- --test-threads=2
python -B -X utf8 scripts/refill_balance_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/balance"
python -B -X utf8 scripts/answer_reliability_loopback.py --binary "$BINARY" --output "$ROOT/reliability"
```

Windows 设置 `RUST_MIN_STACK=8388608`。以下 Rust 定向套件合计 1,218 项通过、7 项忽略，包含上述 12 项。另有 11 项 Python 测试、12 组旧版批读对照、累计预算收尾、9 个证据压力场景和 25 个复核恢复场景。恢复中按预期交付 8 项，按预期拦截 17 项。全工作区格式和 Clippy 通过。未运行托管 CI 或全工作区所有测试。

```sh
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=2 --quiet
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 scripts/batch_review_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/batch"
python -B -X utf8 scripts/cumulative_closeout_native.py --binary "$BINARY" --output "$ROOT/closeout"
python -B -X utf8 scripts/context_evidence_native.py --pressure --binary "$BINARY" --work "$ROOT/evidence"
python -B -X utf8 scripts/review_recovery_native.py --binary "$BINARY" --work "$ROOT/recovery"
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```

下一步优先保留已经集齐、仍然有效的少量关键区间直至答复或显式释放。对数值分歧，让父模型回到原始依据逐项判断。保持每项复核可跳过，继续单列原本正确的场景是否被改错。没有自动安排后续实模试验。
