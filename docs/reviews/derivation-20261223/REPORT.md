# 父子候选都错时的独立推导和判断记忆

2026-12-23 · 基线 `main` 的 `d62cdcf2` · [会话配置](../../AGENT_RUNTIME_SESSION.md#首次批读后的缺口和答复复核) · [离线回放与修订证据](CONTROL.json) · [实模请求、计算和分项成绩](LIVE.json)

**暂不默认启用。** 目前可以追踪一个数值所引用的源码行，独立核算整数表达式，并由父模型主动保存一条有条件的判断。但给错操作数时，算术检查仍会得出错误答案。初次对照中普通逐项复核答对 15/24，新增推导组答对 12/24。最后三次单独测试了案例 ID 对齐后的核验请求，仍未算对原先两边都错的六个目标字段。没有实模候选到达确认环节。

## 要解决的问题

[上次逐项复核](../decision-evidence-20261223/REPORT.md)中，26 处数值分歧有 6 处两个候选都错。它们分布在三份草稿中。用既有两道题、原始输入、父草稿、[首次盲算的固定答复](../read-balance-peer-20261223/LIVE.json)和原裁判重新对照。下表来自原裁判，正确值只用于事后分析。

| 草稿和场景 | 字段 | 原稿 | 第一次盲算 | 正确值 |
| --- | --- | ---: | ---: | ---: |
| 部分错误订单，cedar_paid | total | 2701 | 3710 | 2700 |
| 历史错误订单，cedar_free | discount | 100 | 240 | 375 |
| 同上 | total | 500 | 3510 | 3375 |
| 错误渲染题，second | credits | 58 | 48 | 54 |
| 同上，third | credits | 81 | 69 | 77 |
| 同上，fourth | credits | 117 | 95 | 113 |

## 生产流程

1. [原有的逐项比较](../../../crates/agent-runtime/src/actor/evidence_review/peer.rs)按严格 JSON 解析两份答复，保留未被裁掉的分歧指针。相同值、无法对齐的行和没有直接页面依据的答复不会触发额外计算。触发条件不知道正确答案。
2. [RuntimeActor](../../../crates/agent-runtime/src/actor/model.rs)只在实际装入比较、来源仍有效、没有必需上下文缺口时尝试一次独立推导。仍走现有的证据复核派发、用量结算、父请求预留和版本复验。检查者没有工具，最多输出 512 token。余量不足时原有父复核继续。没有提高交付决策上限。
3. [独立请求](../../../crates/agent-runtime/src/actor/evidence_review/derivation.rs)使用原问题、原始编号页和争议字段地址。没有传入父草稿、另一份答复或判题结果。若原问题中有单一 JSON 输入表，按父子已对齐行的 ID 在该表中查找参数数组。字符串、数字等参数均来自用户原文。无法明确匹配时跳过辅助定位，禁止按字典顺序猜测。
4. 每个分歧可关联一条公式及最多八个页内引用，每个引用最多 16 行。页号对应先前已准入、版本核对通过的原页。只接受完整范围内的行段。重复或越界的字段编号会使整组失效，单个算式或其行段无效时不转交该项。结构不符合约定时不尝试从散文中提取数字。
5. [整数计算器](../../../crates/agent-runtime/src/actor/evidence_review/arithmetic.rs)只支持十进制有符号 64 位整数、括号、加减乘及向下整除。最多 128 字节、10 层括号和 32 次二元运算，拒绝单独常量、除零、溢出、变量、条件表达式和函数调用。没有执行模型代码或工作区代码。原题的测试程序只在隔离的评测端用于核对答案表。
6. 父请求收到最多 1,400 字节的 `calculation_review`，含字段、原算式、运行时计算值、行段和未核算计数，保留原有比较。换版或版本无法确认时撤下旧值和比较，可提示优先检查与这些页相交的字段。依赖由模型报告，可能遗漏。当前保护会一起撤下其他结果，未自动证明无交集的字段仍然正确。

### 模型可以采用、改写或忽略候选

启用自主记忆、`derive` 和 `FOCUS_AGENT_DECISION_NOTES=candidate` 时，独立检查者可以提出一条可复用的条件判断。仅采纳有效核算项所对应的完整文件作为依据。依赖片段、本轮没有完整读过、超过四个文件或正文超出原有笔记预算时不生成可保留的候选。候选文字是用户角色下的未验证数据。

[工具参数](../../../crates/agent-contracts/src/task_notes.rs)和[写入处理](../../../crates/agent-runtime/src/actor/task_notes.rs)要求父模型在实际收到候选的这次决策中单独使用 `task.notes retain`，带当次编号和新的笔记 ID。操作须匹配工具定义、调用身份、任务、回合及指令修订，写前复核来源版本。保存使用原任务笔记和检查点流程，适用范围为当前任务。模型也可以自行通过 `decision` 编写或修订判断。没有自动确认、自动发布、自动重试或新建记忆存储。

## 三次测量

所有组固定前两次决策的原生读取和草稿，第三次用上轮同一题、同一草稿的真实子答复模拟第一次盲算，核对其请求摘要并回填用量。累计额度按真实与模拟步骤共同扣减。下面只计转发的真实请求。每组窗口 10,240，最多 24 次决策、一次自主复核、300,000 输入和 50,000 输出 token。18 组初次对照使用三种配置的全部六种排列。每格只有一个样本。

### 首轮完整对照

| 模式 | 场景正确 / 24 | 纠正原错 / 9 | 损坏原对 / 15 | 整题通过 / 6 | 真实请求 | 输入 / 命中 / 输出 token |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| 原有 resolve | 15 | 2 | 2 | 2 | 22 | 172,872 / 88,320 / 3,741 |
| derive | 12 | 1 | 4 | 0 | 11 | 51,142 / 33,792 / 2,516 |
| derive 加候选 | 15 | 1 | 1 | 2 | 12 | 60,874 / 30,464 / 2,446 |

原有模式一次订单复核用了 17 次真实请求，显著影响用量。渲染题正确草稿无分歧，不派发第二位检查者。其余两种新模式共发出 10 次独立核验，有 8 次收到整题答案，只有 2 条算式通过检查，数值都不正确。两种新模式各有 1/6 个双方都错的目标字段最终答对，原有模式为 2/6。没有证据表明新增调用带来收益。

### 调整输入顺序后的六组追加试验

初版把原问题放在独立请求末尾，其中包含要求提交完整答案的格式指令。改为原题按用户角色单独引用，核验任务最后给出。允许算式引用八个页内区间，记忆仍沿用四个整文件的上限。仅测上表六处目标所在的三份草稿，每组有 20 个分歧，原稿 12 个场景中有 4 个正确。

| 模式 | 实际转交的算式 | 其中数值正确 | 六个目标中算式正确 | 六个目标中父答复正确 | 最终正确场景 | 真实请求 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| derive | 12/20 | 0 | 0 | 0 | 3/12 | 6 |
| derive 加候选 | 6/20 | 2 | 1 | 2 | 6/12 | 6 |

六次核验都尝试列式，三次没有生成合法 JSON。通过检查的 18 条表达式里只有 2 条算对了目标字段。一个明显错误是把其他案例的单价和数量代入当前订单。另一次正确算出了 375 的折扣，却选错了运费分支，推导总额为 4,125，父模型最终答出 3,375。父答复正确不能反推公式有效。

### 按 ID 补入输入后的三次单独核验

最后一轮把原题的参数数组和争议字段编号按 ID 对齐，并要求先选定分支、再写带引号的整数表达式。三份草稿各转发一次核验，父答复由脚本固定，不计算父模型成绩。三次均返回合法 JSON，20 个分歧中只有 4 条通过表达式和引用检查，2 条数值正确。六个目标中只有一处产生算式，结果 2,710，正确值为 2,700。其余五处缺少可接受的结果。

这些输入和提示调整同时发生，追加试验也使用了筛选后的失败样本。不能把前后差异解释为单一调整的因果效果。全部真实运行均无候选通过准入并进入父请求，因而没有可用于估算父模型主动确认率的分母。

## 记忆和长程任务的本地验收

[本地数值脚本](../../../scripts/derivation_review_loopback.py)固定题目、两个候选和测试算式，从真实进程检查请求角色、输入行、原页内容、字段位置、算术结果和父答复回执。26 个分歧均能按预设输入送达和核算。原 `resolve` 与基线结果一致。Windows 与 WSL2 Ubuntu 各 32 组对照和保护场景通过，离线用量均为合成值。

- 无分歧时走原复核。决策上限为 4、累计输入上限为 34,000 的两组分别因 `parent_decision_reserved`、`parent_input_reserved` 跳过第二次核验，并交付父答复。上限为 5 的对照仍能计算，父决策已经没有工具，未收到保存候选。
- 错误编号、延迟接受、忽略和无效算式均未写入。只有当次明确接受后生成一条任务范围的笔记。[集成测试](../../../crates/agent-compose/tests/coding_revision/batch_review.rs)另验证了派发期间换版会撤下两个报告并指出受影响的字段。
- [三进程回放](../../../scripts/derived_rule_resume_loopback.py)在同一任务和累计账本下运行。第一次脚本选择保留带费率条件和反例的规则，得到修订 1。重启后查询时，三个文件均确认，未出现旧候选。只更改费率文件再启动，查询显示 `source_changed`，另外两份未变，重新读取后模型以普通 `decision` 写入修订 2。三个回合均交付，没有项目发布。早期探测更换了预算上下文，原有恢复保护拒绝继续，正式回放保留了原账本。

### 收尾回执缺口

第三次启动时曾出现复核结果已指向第 89 条提交记录，JSONL 却停在第 88 条 `TurnCompleted` 的情况。检查点有修订 2，但按原口径该次采集不算交付成功。[会话进程](../../../crates/agent-tui/src/bin/agent-session.rs)的空闲探测可能在下一条事件取出前结束循环。正常关闭后现在会按接收顺序输出队列中剩余的持久事件，再发出 `session_end`。订阅滞后时仍报告缺口。它不会伪造提交屏障，也不改变 Core 的交付判定。

Windows 重跑三次提交屏障分别为 102、42、89，Ubuntu 对照的状态和版本变化一致。额外测试覆盖无重复输出和队列滞后。没有把 `TurnCompleted` 单独视为成功。

## 证据和命令

实模使用回环网关既有的 `opencode-zen-free/deepseek-v4.1-flash-free`，三阶段分别转发 45、12、3 次，在 60 次额度内停止。原生事件、逐次中继和网关按互不重复的响应 ID 摘要及用量逐项核对。共 349,046 输入 token，197,888 命中，12,798 输出。实际服务模型一致，均无替换或转交，网关免费路由的现金字段为零。组间顺序、重读与请求数量不同，不能据此判断节省金额。

[逐项记录](LIVE.json)中的 `real`、`revised`、`bound-real` 是上述三个阶段。最后一组不列父答复成绩。前两组用于观察问题，最终版本保留案例 ID 对齐。每次测试均使用新目录。早期版本的脚本摘要按对应方案保留。[本地回执](CONTROL.json)包含最终程序、测试源码摘要、候选生命周期和收尾对照。实模程序的 SHA-256 前缀依次是 `7a50da9c51`、`8c4c5b6eed`、`7b17c420f9`。最后的 CLI 输出修复在实模之后，Windows 最终程序前缀为 `a10c21bf76`。

构建使用基线归档叠加本次改动，核对 6,926 个基线路径和 12 个 Rust 文件。未带入同一工作树上其他开发的修改。两端均设置 `RUST_MIN_STACK=8388608`，使用调试构建。下列为等价离线命令，`BASE` 指向本次基线，`OLDER` 指向复数修复前的 `43ccdb82`，`BINARY` 指向新程序，`ROOT` 为独立输出目录。脚本默认只调用本地替身，没有自动实模续跑。

```sh
cargo build --locked --offline -p agent-tui --bin agent-session -j 3
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 batch_review:: -- --test-threads=2
cargo test --locked --offline -p agent-tui --bin agent-session -j 3 -- --test-threads=2
python -B -X utf8 scripts/derivation_review_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/derive"
python -B -X utf8 scripts/derived_rule_resume_loopback.py --binary "$BINARY" --output "$ROOT/lifecycle"
```

Windows 和 Ubuntu 各通过 15 项批读集成、9 项会话进程测试及上述两项脚本。Windows 定向 Rust 套件去除重复执行后共 2,001 项通过、13 项忽略。来源绑定后重跑了 Runtime、Compose 和一致性测试，最后一次 CLI 调整后重跑会话、恢复、格式、Clippy 及进程回放。另有 Python 定向测试 11 项。未运行全部工作区测试、托管 CI 或付费试验。

```sh
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-contracts -p tool-runtime -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=3 --quiet
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 scripts/decision_resume_loopback.py --baseline "$OLDER" --binary "$BINARY" --output "$ROOT/resume"
python -B -X utf8 scripts/decision_evidence_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/decision"
python -B -X utf8 scripts/memory_watch_loopback.py --binary "$BINARY" --output "$ROOT/watch" --decisions
python -B -X utf8 scripts/cumulative_closeout_native.py --binary "$BINARY" --output "$ROOT/closeout"
python -B -X utf8 scripts/context_evidence_native.py --pressure --binary "$BINARY" --work "$ROOT/pressure"
python -B -X utf8 scripts/review_recovery_native.py --binary "$BINARY" --work "$ROOT/recovery"
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```

下一项应验证每个操作数与原始输入、所选常量或前一步结果的对应关系。只有相关行号仍不足以认定输入正确。继续单列未核算、错误操作数、选错分支、父模型误改和自主保存，不依据本轮观察打开默认开关。
