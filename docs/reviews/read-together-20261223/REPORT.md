# 在重读时一起保留关键行

2026-12-23，基线为 `main` 的 `feebcf6b`。**脚本能用更小的工具定义把更多关键行放在一起，真实模型还没有主动采用这个入口。** 三组初审都只答对 1/4 单。模型确实通过独立视图提出过一组有用的范围，但较新的另一页遮住了同版旧页。修复后，在相同动作的本地回放中，三个区间完整进入后两次请求。没有用脚本回放推算实模正确率。

[调用示例](../../AGENT_RUNTIME_SESSION.md#在读取时选择要一起看的行) · [配置](../../CONFIGURATION.md#selecting-lines-on-a-read) · [两份固定序列](TOGETHER.json) · [实模记录](LIVE.json) · [同版页回放](PAGES.json)

## 模型什么时候能选择

- `FOCUS_AGENT_CONTEXT_BLOCKS=1` 与 `FOCUS_AGENT_READ_TOGETHER=1` 同时开启，且运行环境能够查询版本时生效。默认关闭。新入口本身不会加载独立的 `context.manage`。它与已有的 `fs.read.context` 单次恢复优先级各自配置。
- [触发条件](../../../crates/agent-runtime/src/actor/read_view/together.rs)只用当前回合的原生读取。取最近批次之前最多 128 个协议步骤，找出同版已读、上一份已确认消费的父请求未完整覆盖、最近批次重新读到的区间。若那份父请求还覆盖了另一份当前有效的文件，工具计划可以为 `fs.read` 提供 `keep_lines`。首次提供后，同回合后续可用的读取定义保留此参数，工具本身仍受正常调度限制。
- [最终组装](../../../crates/agent-runtime/src/actor/model.rs)再检查重读的区间已回来、另一份先前读过的区间不再被完整覆盖。只有这时才可能附带 `read_pressure`。它受预算限制，每回合最多两次。提示描述直接正文变化，不能推断其他摘要中没有该事实。省略参数不会自动产生选择。
- [接收](../../../crates/agent-runtime/src/actor/tools.rs)绑定已准入的操作、任务、回合、调用 ID、参数摘要和实际工具快照。可指向本次成功读取的页面，也可选择较早批次的已读区间。同批其他读取不能补足依据。多条读取同时提案或与同批独立视图选择冲突时，拒绝冲突的选择。读取回执仍报告真实读取结果。成功读取时 `[]` 释放现有选择，省略保留。失败读取不能清除选择。
- [版本和范围](../../../crates/agent-runtime/src/actor/read_view/ranges.rs)复用现有区间视图，最多 8 个文件，每个文件一段，合计 64 行、4,096 个带头部与行号的 UTF-8 字节。只影响本回合按预算打包的临时副本，明确的新读取仍按原范围交付。文件版本复核沿用原有上限。不增加权限、持久记忆、存储租约或额外模型调用。
- 选择结果记录在工具元数据 `keep_lines_status`，有余量时提供用户角色的 `read_selection`。实际覆盖还要看发出请求和消费回执中同版本的完整区间。选择生效后仍可能因空间不足落选，`read_range_status` 可以显示缺口。外部路径和正文不进入系统指令。

## 两份固定序列

[复放脚本](../../../scripts/read_range_view_loopback.py)使用真实 `agent-session`、本机模型替身和独立计量中继。第一份来自[早期初审](../continuation-behavior-20261222/REQUESTS.csv)，12 批、25 次成功读取。第二份来自[上轮实模](../read-ranges-20261222/INITIAL.json)，20 批、56 次读取，包含那次反向行号错误。两份都以模拟值重放原用量反馈。每组各发 14、22 次本地请求。统计请求体字节截至第一次提出答复，即前 13、21 次请求。六个文件均被读取后，从第 3 次请求统计关键行是否齐全。

选择组都等待商品表 1 至 4 行及地区表 147 至 152 行实际出现后才提交同一组行号。脚本预先知道这两段。第一份在第 5 批、第二份在第 4 批选择。读取组仅在原有的一次读取上增加字段，独立视图组在同批另加一次 `context.manage`。重读顺序、所有读取参数、读取成功与失败计数均核对。模型没有自由决定后续动作，因此不能用这项实验衡量能少读多少次。

| 设置 | 序列一齐全次数 | 序列二齐全次数 | Windows 序列一字节 | Windows 序列二字节 |
| --- | ---: | ---: | ---: | ---: |
| 基线构建，只开上下文块 | 0/11 | 0/19 | 318,217 | 536,932 |
| 本次构建，只开上下文块 | 0/11 | 0/19 | 318,217 | 536,932 |
| 自然关注 | 0/11 | 0/19 | 318,217 | 538,404 |
| 开独立视图，未选择 | 0/11 | 0/19 | 322,664 | 545,662 |
| 开独立视图，选择两段 | 3/11 | 6/19 | 331,188 | 557,943 |
| 开读取时选择，未选择 | 0/11 | 0/19 | 321,021 | 541,098 |
| 开读取时选择，选择两段 | **6/11** | **8/19** | **316,486** | **543,972** |

Windows 两份序列中，读取时选择相对独立视图选择的总字节分别少 4.44% 和 2.50%。与同开关但未选用的组相比，分别少 1.41% 和多 0.53%。这些设置改变了工具定义、协议历史和输入装包，不能只归因于少了一次工具调用。新增字段按紧凑 JSON 计算为 289 字节，首次出现分别在请求 5 和 4。工具定义是否变化、供应商缓存命中和实际扣费应分开观察。

脚本选择后，序列一请求 6、7、9、10、12、13 同时带齐六份文件关键行。序列二在 5、7、9、11、13、16、18、21 齐全。指标沿用[原定义](../../../scripts/audit_continuation_behavior.py)，不把所有调查阶段都必须具备所有正文当作产品约束。

## 三组真实初审和两次独立决策

[实模证据](LIVE.json)记录冻结计划、二进制摘要、工具参数、裁判结果和逐请求计量。Windows 上以全新工作区依次运行读取时选择、自然关注、独立视图。每组都沿用[原题](../continuation-behavior-20261222/PLAN.json)初审、自主决定委派、同一权限、相同隐藏裁判和 10,240 窗口。只替换各组对应开关。每组最多 24 次决策和转发，累计输入 300,000、输出 50,000，单次输出上限 3,072，最终复核一次。原指令没有提到阅读工具参数、记忆和委派。三个样本均有当前回合提交、答复、关停和检查点回执，没有子请求。

| 组 | 请求 | 成功读取 | 同版同区间重读 | 结果 | 输入 | 缓存读取 | 缓存占比 | 输出 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 读取时选择 | 3 | 6 | 0 | 1/4 | 18,429 | 7,168 | 38.90% | 756 |
| 自然关注 | 21 | 45 | 37 | 1/4 | 164,227 | 97,536 | 59.39% | 3,439 |
| 独立视图 | 23 | 42 | 35 | 1/4 | 177,964 | 108,544 | 60.99% | 3,185 |

- 三组都只答对了拒绝配送的一单，初审没有一次父请求同时带齐六份直接依据。读取时选择组首次并行读完六份文件，之后直接答复和复核。最后一轮只登记了入口、地区和运费正文，缺少商品、报价和优惠。没有重读，因此 **0 次实际提供新字段**，不能归类为看见后拒绝。不能把请求少归功于该字段。
- 自然关注组另有一次无效读取，行号从 120 到 40。独立视图组 20 次请求带范围定义，主动调用 10 次 `context.manage`。四次按路径调整成功，三次缺少参数，一次同时要求提高和降低同一路径的优先级，最后两次选取行段的结果见下文。
- 为直接观察模型看到新字段和提示时的选择，另取两份固定序列第一次出现 `read_pressure` 的请求。每份先用模型替身执行到该状态，再将该份合成历史中的单个完整请求交给真实模型一次。核对中继请求摘要、工具定义和提示标记，未补写用户指令，也未执行返回的工具或继续对话。第 5 次请求的探测返回 4 个常规读取，第 4 次请求的探测返回 1 个常规读取，都没用 `keep_lines`。这两次只计选择机会，不能计入整题交付或正确率。
- 两次探测另计输入 8,034 和 8,381，缓存读取 768 和 3,840，输出 297 和 82。连同三组初审共 49 次转发，直接回执均为 `free`、`cash=0`。全部已结算，0 次未结，未重试。用 `magpie.com usage --csv --last 2h` 的本机查询结果按响应 ID 摘要匹配到 49 条唯一记录，均为 `opencode-zen-free/deepseek-v4.1-flash-free`，状态 200，未切换、未转交、费用为零，输入、缓存和输出一致。网关的输入列需另加缓存读取列。缓存写入未获确认。
- 每组仅一个样本，顺序固定，无法确认供应商缓存分区独立。三组的读取次数、工具选择、提示长度和思考过程都可能不同。现有结果不足以判断准确率提升、重读减少或供应商降本。

## 实模暴露的旧页选择问题

独立视图组第 19 次请求带地区表 1 至 152 行，第 20 次决策又读了第 1 至 80 行。第 21 次连续提出两个 `op=view`。第一组为报价 1 至 7、优惠 1 至 4、地区 140 至 152。旧实现只查最近一页，拒绝了之前已经完整读过的尾部。第二组请求整张商品表 1 至 67 行，超过 64 行上限。

1. **同版页查找。** 先验证随读取提交的本页。需要回查时从较早批次逆序查找，遇到不同版本即停止，必须由单个完整的同版原生页覆盖整段。拒绝把两个不连续页面拼成证明。这两个入口共用同一逻辑。
2. **版本保护。** 新增测试在修复前复现了两次错误拒绝。只改查找后，换版测试还会在最终答复因证据不足失败。模型已重读完整新版，但选取新版的一行又缩短了替代旧版所需的覆盖。现在同一路径存在多个版本时，区间投影不会缩写新版替代证据。原有的答复复核条件保持不变。
3. **实际装入。** 中间版本接受了第一组，但最后两轮只装入报价、优惠。旧的地区表开头仍占用空间。现在仅把选择之前与目标完全分离的同版可选页缩成范围描述，原始读取仍可核验。描述不能算正文。刚读取的页面、受保护来源和需要保留的协议状态继续受原规则约束。

[原样动作复放](PAGES.json)用[单独脚本](../../../scripts/replay_read_view_pages.py)重放 23 次本地请求、52 次工具调用。保留所有文件路径、区间、视图提案与批次，工具 ID 换为等长字符串，最终答复为占位文字。旧版在第 22、23 次请求均未带齐三段中的任一段。最终版两次都带齐三段，逐行核对用户或工具消息的文本及同版消费回执。67 行提案仍被拒绝，第一组选择继续有效。真实初审及单决策探测使用了修复旧页问题之前的候选构建。修复后只做本地验证，没有替模型重算答案，也没有追加供应商请求。

## 重现和验证

基线取 `feebcf6b`，候选和最终构建来自独立的基线源码导出目录，只同步本轮源文件。使用 `cargo build --locked --offline -p agent-tui --bin agent-session -j 3` 构建对应的 `agent-session`。以下本地命令中 `$BASE` 和 `$BINARY` 是基线、最终构建的路径，输出目录须是新路径。Windows 与 WSL2 Ubuntu 均通过 16 项阅读视图测试。两端七种设置在两份固定序列中的覆盖、选择和提示轮次一致，字节量分别记录。

```sh
python -B -X utf8 scripts/read_range_view_loopback.py --baseline "$BASE" --binary "$BINARY" --sample docs/reviews/read-ranges-20261222/INITIAL.json --together --output "$OUT"
python -B -X utf8 scripts/replay_read_view_pages.py --before "$BASE" --after "$BINARY" --capture docs/reviews/read-together-20261223/LIVE.json --output "$PAGES"
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 read_ranges:: -- --test-threads=2
```

Windows 额外运行了以下检查。最终构建的 Rust 定向套件共 1,201 项通过、7 项忽略，其中已包含上述 16 项。两个 Python 定向套件合计 11 项通过。格式、全工作区 Clippy 与文档结构检查通过。未运行托管 CI 或全工作区所有测试。

另用上一轮的两份旧构建检查复放兼容性。首次未在标准输出观察到最终提交事件，虽然离线审查显示已交付，按原规则仍拒绝计分。换空目录完整复放后，上次的 `WINDOWS.json` 和 `TRACE.json` 与原 Windows 数据完全一致，未更改旧证据。

```sh
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=2 --quiet
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```
