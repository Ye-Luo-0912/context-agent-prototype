# 长任务交班与下次阅读顺序

开发基线为 `main` 的 `72996f4e`。模型原先可以保存下一步，但这一步与笔记的关联只存在于自然语言中。七条笔记竞争四个位置时，最早的两条容易落选。现在可以在一次 `task.manage` 中把下一步与选定的笔记版本一起提交。[用法](../../AGENT_RUNTIME_SESSION.md#为下次续接选择笔记)

## 操作边界

- `FOCUS_AGENT_MEMORY_AUTONOMY=1` 且 `task.manage` 可用时，模型可以选择一至两条 [`resume_notes`](../../../crates/agent-contracts/src/task_notes.rs)，每条给出当前任务的笔记 ID 和正修订号。列表有序、ID 互异，必须同时提交非空 `next_action`。未选用时沿用普通进度提案。
- [接收路径](../../../crates/agent-runtime/src/actor/model/resume_notes.rs)核对实际工具集合、调用身份、代次、参数摘要和提案内容。[任务锚点](../../../crates/agent-runtime/src/task.rs)通过现有的版本检查一次替换。任一引用不成立，其他进度字段也不会部分生效。只调整所选引用同样推进锚点版本，相同提交保持幂等，不改变验证权限。替换下一步会替换引用，单独修改计划会保留引用。
- [最终答复](../../../crates/agent-runtime/src/actor/autonomy.rs)仍使用原有的独立批次、执行报告和回合提交检查。交班可以随有效的最终答复。拒绝的组合提交不能发出其中的答复。下一步保持为建议，不触发工具执行或自动关闭持久任务，也不会新增验收条件。
- [检查点](../../../crates/agent-runtime/src/checkpoint.rs)保存任务归属、下一步摘要和引用。恢复会拒绝任务错配、动作不符、重复或未来版本。旧版本的正文退出历史窗口后，任务仍可恢复，并提示原笔记已被替换。引用不创建新的正文保留要求。旧检查点不需要迁移。完整构造 Rust 结构体的客户端需要适配新增可选字段，详见[配置参考](../../CONFIGURATION.md#next-action-and-note-selection)。
- 只有同一指令的显式任务续接才会使用临时阅读顺序。[来源复核](../../../crates/agent-runtime/src/actor/revalidation.rs)复用已有预算。[笔记排序](../../../crates/agent-runtime/src/execution/task_notes.rs)保留用户点名和相关主题的优先级。在普通候选及同等相关的笔记中按模型提供的顺序排列。没有额外的笔记位置，原来的四条、4,096 字节上限不变。无关的后台笔记和变化提醒仍遵守各自的展示条件。
- [父请求](../../../crates/agent-runtime/src/actor/model.rs)可附加不超过 1,024 UTF-8 字节的用户角色消息 `task_handoff`。它只列引用、状态和复核标记，正文使用原有笔记投影。工具预算或输入不足时可以省略。[下一步的复核标记](../../../crates/agent-runtime/src/execution/state.rs)独立保留。呈现的版本与缺失状态进入[答复前检查](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)，不会赋予文件正文覆盖或验证结论。

## 开发中复现的问题

1. 初始 `task.manage` 拒绝新增参数。加入契约后，普通命名会话能正确恢复，但独立自主进程仍只收到最近四条。事件表明重启后第一次决策编号为 12。改用当前回合是否已发布父模型工具快照判定首次决策，避免改变累计预算或把子请求算作父请求。
2. 当原指令直接提到文件且七条笔记来自同一文件时，所有笔记的主题优先级相同，最近一条仍排在首位。现在在相同优先级内保留交班顺序。两种问法均有[集成回归](../../../crates/agent-compose/tests/coding_revision/note_attention.rs)。
3. 父模型正在作答时再次修改来源。脚本测试以写入回执构造笔记，避免已有文件读窗口掩盖缺陷。已确认过时答复被拦截，重新读取一次后才交付。

## 进程级对照

[测试脚本](../../../scripts/task_handoff_loopback.py)运行实际 `agent-session`、本地 Chat SSE 模拟服务和两组本地计量中继。每个阶段打开独立进程。重开时检查同一任务身份和检查点恢复回执。每个平台共 14 个进程阶段、74 次本地 HTTP 请求。全部使用合成凭证和用量，没有外部模型调用。以下统计来自[逐阶段记录](RESULTS.json)。

- 三组都先读取两个文件，保存七条笔记，在第 11 次决策通过一条 `task.manage` 提交下一步和最终答复，未为交班追加一次模型请求。对照组开启相同实验开关但不选笔记，实验组选中最早保存的例外和规则。另测关闭开关的成本。
- 第一次续接包含编号 12 至 14 的三次父请求。交班仅出现在第 12 次，随后两次使用常规复核。再次改变例外文件后续接，从第 15 次决策开始。两次续接均没有自动发起 `fs.read`。来源版本查询不等于读取正文。
- 对照组首包为 a5、a4、a3、a2。选定组首包为 exception、rule、a5、a4。例外文件变化后只给出它的状态，仍保留主规则正文，同时标记下一步需要复核。新用户指令、关停实验和替换下一步均有独立的取消排序测试。
- 反例组把不存在的笔记和最终答复同时提交。运行时拒绝整个提案，锚点不变，最后交付了脚本后续的普通答复。

| 续接首包字节 | 关闭开关 | 开启未选择 | 开启并选择两条 |
| --- | ---: | ---: | ---: |
| Windows，来源未变 | 16,608 | 17,037 | 17,505 |
| Ubuntu，来源未变 | 16,602 | 17,031 | 17,499 |
| Windows，例外已改 | 16,879 | 17,308 | 17,898 |
| Ubuntu，例外已改 | 16,873 | 17,302 | 17,892 |

同一套开关下，选择和不选择的工具定义摘要一致。该样例开启开关增加 429 字节。再指定两条笔记，未变时首包另加 468 字节，换版后另加 590 字节。字节差与工具定义摘要不能证明供应商缓存命中或费用变化。脚本按预定方式选择并答复，未评估真实模型是否会主动使用或是否因此答得更准确。

### 输入受限时

两组中继使用相同题目和已变化的来源。脚本准备阶段前十次请求各报告 1,000 输入，最后一次报告 22,000，合计 32,000。中继按请求体字节另加 4,096 个预留单位。均无拒绝、未结用量或重试。

| 续接前可用输入 | Windows 预留 | Ubuntu 预留 | 交班提示 | 保留内容 |
| --- | ---: | ---: | --- | --- |
| 21,750 | 21,503 | 21,497 | 省略 | 下一步待复核、有效规则、公开答复 |
| 22,200 | 21,920 | 21,914 | 完整 | 同上，另有两条引用的状态 |

这里的 450 个单位是两组上限之差，完整提示的序列化差额为 417 字节。两组都没有把旧例外当作当前判断。

## 验证范围

代码、回归和脚本的验证文件树为 `171f0765080783a6a3b8b600b06e24296d508b5c`。本轮在主线的独立文件副本上验证，排除共享工作树中未提交的会话、宿主和客户端改动。没有新建分支。两个平台都设置 `RUST_MIN_STACK=8388608`。以下为主要命令，`$BINARY` 是编译出的命令行路径，三个输出目录均为新目录。没有运行托管 CI、完整工作区 Rust 测试或付费实验。

两平台分别重跑完整的交班对照，各自两次生成的汇总逐字节一致。另用同一版程序重跑此前的[变化提醒](../memory-watch-20261222/REPORT.md)和[按需委派](../research-choice-20261222/REPORT.md)，每个平台分别通过 48 和 28 个本地 HTTP 请求的断言。来源未变时，变化提醒组的两次续接仍各少 482 字节，新增参数带来的固定开销在启用记忆实验的两组同时存在。

| 本地检查 | Windows | WSL2 Ubuntu |
| --- | ---: | ---: |
| Compose 库、三组缓存回环 | 94、5 通过，1 忽略 | 95、5 通过，1 忽略 |
| 编码与记忆集成，含六项交班场景 | 42 通过，4 忽略 | 42 通过，5 忽略 |
| 自主执行、文件恢复、预算重打包、实例 | 57、5、16、31 通过 | 57、5、16、31 通过 |
| 只读子研究、答复新鲜度、进度参数、笔记写入 | 9、6、5、7 通过 | 9、6、5、7 通过 |
| 回合生命周期，含千回合冷恢复 | 225 通过，1 忽略 | 225 通过，1 忽略 |
| Contracts、Runtime 库 | 323、938 通过，2 忽略 | 323、941 通过，2 忽略 |
| 任务管理工具、内置组件、依赖边界 | 11、5、3 通过 | 11、5、3 通过 |
| 合计，排除重复运行 | 1,782 通过，8 忽略 | 1,786 通过，9 忽略 |

```sh
cargo build --offline -j 3 -p agent-tui --bin agent-session
python -B -X utf8 scripts/task_handoff_loopback.py --binary "$BINARY" --output "$HANDOFF"
python -B -X utf8 scripts/memory_watch_loopback.py --binary "$BINARY" --output "$WATCH"
python -B -X utf8 scripts/research_choice_loopback.py --binary "$BINARY" --output "$RESEARCH"
cargo fmt --all -- --check
cargo test --offline -j 3 -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-runtime --test autonomous_execution --test file_revision_resume --test read_only_research --test input_budget_repacking --test reply_evidence_freshness --test task_note_write_liveness --test task_manage_schema_feedback --test turn --test instance -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-contracts -p agent-runtime --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p tool-runtime --lib task_manage -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-conformance --test builtin --test dependency_boundaries -- --test-threads=2 --quiet
cargo clippy --offline --workspace --all-targets -j 3 -- -D warnings
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```
