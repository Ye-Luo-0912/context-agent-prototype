# 父模型按需委派只读调查

基线为本地 `main` 上的 `6d5cf9b6`。之前开启只读研究后，子任务总在父模型之前启动。现在可以由父模型先看问题，选择自己回答、先读材料，或提出一个希望独立核对的子问题。[配置和示例](../../AGENT_RUNTIME_SESSION.md#续接只读子研究)

## 用户可见的行为

- 研究默认关闭。原有 `sequential` 和 `dynamic` 决定子任务怎样组织上下文，新增的 `FOCUS_AGENT_RESEARCH_DISPATCH=model` 只改变谁发起调查。省略该项保留原自动模式。配置从同一份[会话设置](../../../crates/agent-compose/src/lib.rs)传给调度和[工具注册](../../../crates/agent-compose/src/native_services/mod.rs)。
- 操作方选定 1 至 32 份文件。父模型看到可选范围时，可以单独调用 [`research.request`](../../../crates/tool-runtime/src/tools/research.rs)，提交最多 400 字符的问题、1 至 8 份文件和可选的 2 至 5 次决策上限。每回合最多接受一次。原生控制的工具身份、已提供的工具、参数、任务、回合与代次均要匹配。子任务仅持有 `research.read`，每次读取仍要通过 Core。父模型自己写入问题的信息会传给子任务，先前对话与工具正文不自动复制。
- [RuntimeActor](../../../crates/agent-runtime/src/actor/research.rs)沿用同一决策预算和截止时间。先为父模型预留答复机会，再按子调查上限选择是否派发。已配累计预算时，未知消费、转发不足、输出余量不足或输入报价不足都会阻止子请求。模型看到的 `requested` 是登记回执，后续可收到交接、读取范围或 `research_status`。报告和提示都可因输入空间不足而省略。
- [父请求](../../../crates/agent-runtime/src/actor/model.rs)完成本地重打包后，按当前内容加上精简交接与问题的预留量估算后续所需空间。子请求报价包含输出上限和实际使用的缓存通道。每次重新检查。后续父包的真实大小、供应商用量仍可能变化，不能保证最终送达。
- [交接与恢复](../../../crates/agent-runtime/src/research.rs)绑定原问题、任务、指令、模式、选中文件及操作方完整路径范围。再次使用前重新授权并校验来源。完整建议进入父请求后，[答复依据](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)只记录来源版本，不把子模型的阅读算成父模型已读原文。使用标准工作区版本查询的组合会在答复前复核。自定义组合仍需提供相应的版本查询服务。

## 回环结果

使用[独立进程脚本](../../../scripts/research_choice_loopback.py)，每个阶段都启动新的 `agent-session`，走正式命名会话、动态研究、Chat SSE、工具、检查点和用户可见答复。脚本根据场景决定是否调用，一次从文件列表中选一份，并尝试越界读另一份。服务核对了父对话没有自动进入子包、未选文件正文没有出现、交接实际进入父请求、父答复送达以及父模型没有额外调用 `fs.read`。

[两平台逐请求记录](RESULTS.json)中 P 代表父请求，C 代表子请求。新任务的脚本答复会经历两次收尾复核。原任务续接共享此前已消费的复核次数，所以不能直接拿新任务和续接相减来宣称节省了对应费用。

| 场景 | 实际请求顺序 | 结果 |
| --- | --- | --- |
| 关闭研究 | PPP | 未暴露委派工具 |
| 开启后跳过 | PPP | 父模型自己交付 |
| 主动委派 | PCCPPP | 完整结论进入父请求与两次最终复核 |
| 相同任务冷续接 | P | 重新授权、校验后得到 EU 结论 |
| 来源从 EU 改为 APAC | PCCP | 原结论失效，脚本重新委派并交付 APAC |
| 仅撤掉未选中的允许路径 | P | 原交接失效，父模型可重新选择，脚本跳过 |
| 本地中继累计输入 24,200 | PPPP | 请求登记后收到 `shared_provider_budget`，无子请求，父模型保留答复机会 |
| 本地中继累计输入 30,000 | PCCPPP | 两次子请求实际转发，结论进入余下三次父请求 |

紧预算与宽预算使用同一题面、同一委派参数和本机中继。每次预留为实际请求体字节加 4,096，模拟服务每次固定回报 1,000 输入和 50 输出。两组均没有中继拒绝和未知用量。24,200 组多一次提出委派的父请求，没有获得子结论。该场景与之前独立证据复核的历史题目不同。

关闭研究与开启但不委派的比较中，Windows 首包从 12,193 增到 12,983 字节，Ubuntu 从 12,195 增到 12,985 字节。两份路径的样例中每个父包多 790 字节。开启后的跳过与委派首包工具定义摘要相同。委派被接受后入口撤下，工具定义随之变化。没有测量供应商缓存命中、扣费、模型自然采纳率或真实任务质量。

## 复现与回归

最初的父请求测试复现了按会话配置后仍拿不到工具。另一个测试把来源变化放在父模型收到子结论之后。修复前第 4 个请求产生的过期答案直接送出，修复后旧答复被拦下，脚本读回一次再回答，共 6 个请求。[七项 Compose 回归](../../../crates/agent-compose/src/tests/research_choice.rs)还覆盖了稍后委派、混合批次、错误路径、决策上限、未确认用量、输入或输出不足和配置校验。

两平台各观察到 28 次本地 HTTP 请求，八个场景都交付了脚本所预期的公开答复。以下 Rust 测试计数按目标汇总，排除内嵌子进程重复输出。

| 检查 | Windows | WSL2 Ubuntu |
| --- | ---: | ---: |
| Compose 库 | 94 通过，1 忽略 | 95 通过，1 忽略 |
| 三组缓存回环 | 5 通过 | 5 通过 |
| 编码与记忆集成 | 31 通过，4 忽略 | 31 通过，5 忽略 |
| 输入重打包、只读子研究、答复新鲜度、笔记写入 | 16、9、6、7 通过 | 16、9、6、7 通过 |
| Contracts 库 | 323 通过 | 323 通过 |
| Runtime 库 | 934 通过，2 忽略 | 937 通过，2 忽略 |
| 工具库 | 440 通过，6 忽略 | 438 通过，3 忽略 |
| 内置组件与依赖边界 | 5、3 通过 | 5、3 通过 |
| 合计 | 1,873 通过，13 忽略 | 1,875 通过，11 忽略 |

本地检查使用 `RUST_MIN_STACK=8388608`，Ubuntu 另设 `CARGO_TARGET_DIR=/mnt/d/cargo-target-linux`。以下为运行命令。`$BINARY` 指向本机调试版本的 `agent-session`，`$OUTPUT` 是新的输出目录。未运行全工作区 Rust 测试、托管 CI 或付费模型。

```sh
cargo build --offline -j 3 -p agent-tui --bin agent-session
python -B -X utf8 scripts/research_choice_loopback.py --binary "$BINARY" --output "$OUTPUT"
cargo fmt --all -- --check
cargo test --offline -j 3 -p agent-compose --lib --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance --test coding_revision_completion -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-runtime --test read_only_research --test input_budget_repacking --test reply_evidence_freshness --test task_note_write_liveness -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-contracts -p agent-runtime --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p tool-runtime --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-conformance --test builtin --test dependency_boundaries -- --test-threads=2 --quiet
cargo clippy --offline --workspace --all-targets -j 3 -- -D warnings
python -B -X utf8 scripts/doc_consistency.py
git diff --check
```
