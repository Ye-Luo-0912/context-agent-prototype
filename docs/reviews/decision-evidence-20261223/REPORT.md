# 从补读到交付，如何保留和修订判断

2026-12-23 · 基线 `main` 的 `43ccdb82` · [使用说明](../../AGENT_RUNTIME_SESSION.md#首次批读后的缺口和答复复核) · [本机回放](CONTROL.json) · [实模逐项记录](LIVE.json)

**结论**　补读后保留同版区间解决了上一轮的直接证据丢失。真实订单题两组都只答对 1/4。逐项核对让父模型在一次真假混合的建议中保留了正确值、修正了错误值。判断笔记的跨进程读写、过期和修订可以工作，真实模型仍未主动保存。三个新选项均保持默认关闭。

交班试验另发现了一个会影响正常答复的复验缺口。面对英文复数 `files`，模型在新读取被拒后仍交付旧值。已修正原有来源识别规则。下文保留修复前的实模失败，修复后只做本地对照。

## 1. 补读时集齐的证据能否留到最后

[上轮真实记录](../read-balance-peer-20261223/LIVE.json)里，父模型在第 3 次请求看到订单所需的六份依据，先提交草稿，复核时又读取地区表前 80 行及运费规则。关键的地区条件在第 145 行以后。旧机制在这次读取前后分别丢了两份和四份关键依据。

[本轮脚本](../../../scripts/decision_evidence_loopback.py)固定前两批读取，再用记录中的答案和输入输出计数重建余下的文字及工具决策。同时交换起草和相同补读的顺序，并测直接进入复核的短序列。全部使用真实 `agent-session`，在请求中检查源码行、消费回执及同版窗口，沿用[上轮关键行口径](../../../scripts/audit_continuation_behavior.py)。脚本规定了读取和回答，不能用来估计模型会少读多少次。

| 顺序 | 原版和新程序原模式的齐全请求 | 开启 `hold` | Windows 最终请求体变化 |
| --- | --- | --- | ---: |
| 先起草，复核中补读 | 第 3 次 | 第 3、4、5 次 | 23,616 → 26,853 字节 |
| 补读后再起草 | 第 3 次 | 第 3、4、5 次 | 23,853 → 26,032 字节 |
| 不再读取，直接复核 | 第 3 次 | 第 3、4 次 | 27,384 → 27,097 字节 |

原版和新程序的 `FOCUS_AGENT_READ_BALANCE=1` 对照一致。显式传入 `fs.read.keep_lines=[]` 的控制组确认清空后只在第 3、4 次齐全。当前任务的恢复偏好不会抢回模型已经释放的区间。

[消费位置](../../../crates/agent-runtime/src/actor/tools.rs)只接受实际装入且完成消费确认的父请求。操作 ID 和指令修订同时匹配时，[本轮偏好](../../../crates/agent-runtime/src/actor/read_view/review.rs)保存最多八个有本轮直接读取支持的窗口，仅包含文件身份、版本、行段和完整性。[复验](../../../crates/agent-runtime/src/actor/revalidation.rs)沿用现有版本查询。换版、无法确认、改题、显式选择、离开只读路径或回合结束时退出。没有新增正文存储、外置制品请求或永久租约。

[重新组装](../../../crates/agent-runtime/src/actor/read_view/refill.rs)保留原有直接覆盖、尚可见的草稿、最新批次及草稿之后的读取。只有存在增益、通过原有版本和预算检查时才采用候选。只处理不超过 128 个协议步骤的回合，跳过需要供应商续接状态的情况。整页放不下时可恢复经原文校验的较短片段。即使关键行齐全，也不代表看到了全部文件。

另外从前两批读取后让真实模型决定是否继续。使用相同订单题和 14 次共享决策上限，先 `hold` 后原模式。两组都没有再读文件，均用了两次真实请求。原模式仅第 3 次齐全，最终第 4 次缺地区和运费。`hold` 两次都齐全。两组均只答对 `oak_forbidden`。命中输入分别为原模式 15,104 / 17,103、保留模式 4,608 / 17,099。只有一对，无法把差异归因于开关、顺序或供应商缓存。

## 2. 遇到相反意见，父模型能否逐项判断

两道题各四个场景，分别使用正确、部分错误和多处错误草稿。两题沿用[既有执行预言和原裁判](../../../scripts/answer_reliability_loopback.py)。固定首批读取、草稿及上轮同一格的子模型 JSON 答案，保持各组的子请求摘要不变并回填其用量。六组使用三种模式的全部排列。仅从第 4 次请求起交给真实模型。每格 24 次决策、一次自主复核、300,000 累计输入、50,000 累计输出，窗口 10,240，单次父输出上限 3,072。下面统计实际转发的父请求，不计合成前三步。

| 父模型处理 | 正确场景 / 24 | 纠正原错 / 9 | 改错原对 / 15 | 整题通过 / 6 | 请求数 | 输入 / 命中 / 输出 token |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| 原 `peer` | 17 | 2 | 0 | 2 | 6 | 40,236 / 23,296 / 1,487 |
| `resolve` | 18 | 3 | 0 | 3 | 6 | 40,485 / 29,440 / 1,349 |
| `resolve` 加判断笔记 | 16 | 1 | 0 | 3 | 7 | 48,220 / 25,728 / 1,588 |

[逐项复核](../../../crates/agent-runtime/src/actor/evidence_review/peer.rs)保留原有隔离子请求、父草稿、JSON 指针和两个数值。对不同字段分别回到原始输入与规则重新计算。字段名在已确认的编号原页中只出现于一行时，可给出 `name_matches`，同名行可能只是结果出口。找不到、歧义或空间不足时跳过位置。先移除可选位置，差异始终服从原有八项、转义后 960 字节的上限。此批样本各组展示的数值分歧完全相同，无分歧的控制样本没有附加指引。没有新增工具调用、模型层级或答案改写器。

**最有意义的反例发生在渲染题的部分错误草稿。** 第一项耗时原稿 4 秒，子模型建议 6 秒。第四项点数原稿 114，子模型建议 113。原模式两个数都保留。`resolve` 保留了 4，改成了 113，四项全对。

| 26 处不同数值的归类 | 原 `peer` | `resolve` | 加判断笔记 |
| --- | ---: | ---: | ---: |
| 9 处原稿对、子模型错，最终保留正确数值 | 9 | 9 | 9 |
| 11 处原稿错、子模型对，最终改为正确数值 | 5 | 6 | 1 |
| 6 处两边都错，最终另算出正确值 | 0 | 0 | 0 |

字段统计仅按相同场景 ID 的最终值分类，不能证明模型内部如何判断。场景还要求整个结果与所需来源都正确。两种口径不可互换。原模式和逐项复核组的工具定义均合计 52,260 字节。新增笔记组多了一次父决策，工具定义合计 64,064 字节。每个配置每格只观察一次。

## 3. 哪些判断适合长期保留

模型可以选择通过 [`task.notes decision`](../../AGENT_RUNTIME_SESSION.md#保留有适用条件的判断) 同时提交结论、适用条件、排除的方案和 1 至 4 份原件。需要现有记忆自主权开关和 `FOCUS_AGENT_DECISION_NOTES=1`。只有本回合真实读取、当前决策已消费的完整文件才能绑定。字段和标签合计不超过 400 字符。[运行时](../../../crates/agent-runtime/src/actor/task_notes.rs)核对操作身份、参数、当轮工具定义及预期修订，写前在已有可取消阶段复验来源。沿用任务笔记的审计、检查点和修订机制，不创建第二个记忆库。发布、替换和撤回仍各自需要项目权限及回执。

- **组合回放**中，父模型收到数值分歧后自行选择任务笔记工具，把折扣条件和排除的算法绑定到费率文件。检查点确认修订 1，未发布，最终仍正常交付。来源只读了一部分、未开放此操作、版本中途改变或修订冲突时均未创建判断。这里的模型动作由本机脚本预设。
- **跨进程回放**中，脚本创建并单独发布 EU 规则。无关改动和再次启动没有主动展示被暂缓的主张。原件切换至 APAC 时出现检查提示，读取后出现修订选项。模型修订为第 2 版，其他会话仍查询到旧版和 `source_changed`。另行发布后才查到当前第 2 版。[完整过程](../../../scripts/memory_watch_loopback.py)
- **真实自主采用**中，前述六格有五次收到 `decision_note` 邀请。没有一次调用 `task.notes`。增加提示也没有提高总分。不能把写入能力或脚本成功当作模型愿意使用长期记忆的证据。

## 4. 交班时规则已经变化，旧答案会怎样

在一次性题目之外增加了单独的交班试验，检验复用同一条指令的行为。使用一个独立的合成项目，题面要求根据项目文件找出当前路由和容易误用的规则，未指定工具、笔记或存储动作。每组使用同一命名会话和任务，累计 16 次决策上限。首次规则指向 London，退出进程后原样重开一次，再把匹配行的目的地替换成 Berlin 并重开一次。两组都提供 `task.notes`。仅新增判断笔记的组开放 `decision`，本试验未开放项目写入。

| 真实运行 | 第一次 | 原件不变重启 | 换版重启 | 真实请求 | 输入 / 命中 / 输出 token |
| --- | --- | --- | --- | ---: | --- |
| 原有自主记忆 | London | London | London，已失效 | 14 | 64,737 / 34,560 / 1,114 |
| 另开判断笔记 | London | London | Berlin | 13 | 62,516 / 37,376 / 933 |

此表只用目的地精确匹配计分，完整回答也保存在[实模记录](LIVE.json)的 `shift` 下。两组都没有保存任务笔记。两次换版重启中都出现了未提供的工具名 `read`，被拒绝且没有执行。第一组没有再取得当前正文，仍交付了旧答案。第二组随后通过 `fs.read` 读回新版本，最后一次请求可以核对到 Berlin 对应版本的直接窗口。不能据此把第二组的正确回答归因于判断笔记。首次运行中两组都尝试过未开放的 shell，也都没有执行。

### 可复现的修复

[答复来源识别](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)对当前问题中的英文文件指代只识别单数。点名 `routing.txt` 或改成 `project file` 能识别，保留原题中的 `project files` 却会漏掉。现对 `file`、`source`、`module`、`script`、`config` 的规则复数沿用同一套整词判断。这是原有复验路径的修复，无需开启三项实验选项。没有按路径或目的地写特例，也没有把 `read` 转发成别的工具。

[离线复现脚本](../../../scripts/decision_resume_loopback.py)重建三次启动、原件变化、失败的读取和随后的陈旧答案提案。初次发现文件的过程简化为一次直接读取。这里没有重播实际供应商的全部请求。

| 变更后的第三次启动 | 旧版基线 | 最终程序 |
| --- | --- | --- |
| 原题复数，模型在被拒后坚持旧答案 | 交付 London | 拒绝交付，指出当前原件未确认 |
| 单数或明确点名原件，模型坚持旧答案 | 未列为基线对照 | 两种均拒绝交付 |
| 原题复数，模型改用 `fs.read` | 未列为基线对照 | 确认新版本后交付 Berlin |

前两轮正常交付。失败的第三轮只统计本轮提交结果，旧的已交付答复仍可在历史中看到。单元回归包含历史查询和 `profiles`、`resources` 等无关词。多原件指代消歧、其他语言表达和模型能否主动读回仍需更多样本。

## 测量与复现

两个实模实验使用同一现有回环网关和 `opencode-zen-free/deepseek-v4.1-flash-free`。第一组转发 23 次，后续独立交班实验转发 27 次。合计 50 条响应 ID 摘要互不重复，逐一核对原生请求、供应商中继与网关输入、缓存和输出。总计输入 290,396，其中命中 170,112，输出 7,525 token。网关报告服务模型一致、无转交或替换、免费路由且现金字段为零。命中比例受到执行顺序、内容及供应商缓存状态影响。没有测得其他部署的费用变化。

实模程序 SHA-256 以 `8332d0062914` 开头。复数修复后 Windows 程序以 `2446e7c131aa` 开头。修复后复核的结论均来自本地测试。没有重新请求供应商或修改原有成绩。所有实验都在新建的独立数据目录执行。构建使用基线归档加本次源码，核对了 6,926 个基线路径以及 17 个 Rust 文件。其他开发中的修改未纳入测试或提交。

以下是等价的离线复现命令。`BASE` 指向基线 `agent-session`，`BINARY` 指向本次构建，`ROOT` 为新的本地输出目录。Windows PowerShell 和 WSL2 Ubuntu 都设置了 `RUST_MIN_STACK=8388608`，分别执行构建、批读集成、判断对照、跨重启回放和记忆生命周期检查。脚本命令行只连接本机模拟服务。

```sh
cargo build --locked --offline -p agent-tui --bin agent-session -j 3
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 batch_review:: -- --test-threads=2
python -B -X utf8 scripts/decision_evidence_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/decisions"
python -B -X utf8 scripts/decision_resume_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/resume"
python -B -X utf8 scripts/memory_watch_loopback.py --binary "$BINARY" --output "$ROOT/memory" --decisions
```

`LIVE.json` 的方案指纹保留实模运行时的脚本字节。提交时 `decision_evidence_loopback.py` 有一处 CRLF 按仓库约定转为 LF。已核对 Python 语法树一致，两个摘要均保存在 `CONTROL.json`。

在旧版 17 次请求回放的第一次基线采集中，复核给出的答案位置是第 396 条，原生日志却止于第 395 条，缺少匹配的回合提交屏障。保留为采集不完整。没有放宽校验。在独立新目录重新执行，基线与关闭组均只在第 17 次齐全，原补读模式在第 3、6、9、17 次齐全，与前次记录相同。

Windows 另执行以下命令。定向 Rust 套件合计 1,986 项通过、13 项忽略，包含批读集成测试。另有 11 项 Python 测试、累计输入收尾、9 个证据压力场景和 25 个复核恢复场景。旧版补读和复核脚本也通过。第一次 Clippy 检查发现测试直接访问了私有字段，调整了测试位置，保留生产可见性边界后重新通过。没有运行托管 CI、全工作区所有测试或付费实验。

```sh
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-contracts -p tool-runtime -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=3 --quiet
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 scripts/refill_balance_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/balance"
python -B -X utf8 scripts/answer_reliability_loopback.py --binary "$BINARY" --output "$ROOT/reliability"
python -B -X utf8 scripts/cumulative_closeout_native.py --binary "$BINARY" --output "$ROOT/closeout"
python -B -X utf8 scripts/context_evidence_native.py --pressure --binary "$BINARY" --work "$ROOT/evidence"
python -B -X utf8 scripts/review_recovery_native.py --binary "$BINARY" --work "$ROOT/recovery"
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```

下一步最值得检验的是两边都算错的数值。沿着源码中的依赖关系核对分支、单位和中间量，检查模型是否能提出第三个正确值，同时保持原本正确的字段。长期记忆则要实测模型是否愿意留下可复查的判断，以及下次是否能据新证据推翻它。未安排后续自动试验。
