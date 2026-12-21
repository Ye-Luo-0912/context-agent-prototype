# 让模型选择长任务恢复时优先查看的笔记

当任务累积六条相关观察，下一轮的四个位置很容易被最近写下的内容占满。现在模型保存判断时可以指定一条希望继续看到的笔记，也可以把某条判断暂时移出常规摘要。用户仍可随时点名查阅。开关沿用 `FOCUS_AGENT_MEMORY_AUTONOMY=1`，默认关闭。用法见[会话示例](../../AGENT_RUNTIME_SESSION.md#任务笔记的恢复优先级)。

## 从选择到答复

1. [工具契约](../../../crates/agent-contracts/src/task_notes.rs)支持保存时附带 `attention`，也支持单独调整。每个任务只保留一个 `focus`，选另一条会释放旧焦点。`background` 让常规摘要省去这条主张，`auto` 恢复原有排序。调整须提供当前正修订号，`list` 可查。重放相同选择不会新增日志事件或检查点。
2. [RuntimeActor](../../../crates/agent-runtime/src/actor/task_notes.rs)核对实际提供的工具、调用身份、原参数和任务归属。单独调整不改正文和修订号。写入仍须经过 Core 操作完成、持久事件及原任务的检查点确认。没有持久存储时只给出内存回执。任务内偏好不会随发布进入项目记忆，不能代替发布授权或持久任务完成。
3. [任务笔记](../../../crates/agent-runtime/src/execution/task_notes.rs)把偏好绑定到当前修订，拒绝无主记录、错误修订和多个焦点。换版后需重新选择。关闭开关后忽略已存偏好。用户点名、相关来源、成组假设和反例仍有优先权，补查来源的额外路径上限仍为 32。
4. [请求组装](../../../crates/agent-runtime/src/prompt.rs)最多放入四条、共 4,096 字节的用户角色数据。普通摘要里优先项最多保留 400 字符，其他项最多 200 字符。来源已变、缺失、待核对或原指令失效时，普通优先项只提示状态与查询入口。预算不足时仍可省略。调整不会从既有工具消息、日志或存储删除内容。
5. [最终答复检查](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)跟踪实际进入请求的优先主张。复现过只说「继续」且生成答复期间文件被改写的情况。修复前第一份过时答复直接送出。修复后同一个测试中首次答复被拦，脚本看到待核对路径，读回一次后第三次决策交付。另一个回归验证[整理旧笔记后仍可保存新经验](../../../crates/agent-runtime/src/actor/evidence_review/delivery.rs)。

## 最终请求对照

以 `997becbb` 为开发基线。在 WSL2 Ubuntu 上，两个独立工作区都启用同一实验开关，分别启动原生三轮任务。通过[既有运行器](../../../scripts/terminal_bench_pilot/run_project_memory_pair.py)的 `run_arm` 和本地中继连到回环地址的脚本 Chat SSE 服务。两组都使用 `autonomy`、`autonomy_task=True`、`sequence=True`，每组一个新会话。服务固定返回工具调用、文本和模拟用量，没有向供应商发送请求。

脚本依次写入样例的三个已知实现文件，执行 `rollup.baseline`，再按 1、3、2 条分批保存六条同源笔记。对照组保存第一条 `pivotal` 时不指定偏好，第二轮加载工具后选择 `auto`。实验组保存时选 `focus`，第二轮改为 `background`。两组都没有在用户指令中点名目标笔记。

| 观测 | 对照 | 先优先、后移至后台 |
| --- | --- | --- |
| 第二轮首次请求及加载工具后，第 7、8 次 | epsilon、delta、gamma、beta | pivotal、epsilon、delta、gamma |
| 调整后及第三轮，第 9、10 次 | epsilon、delta、gamma、beta | epsilon、delta、gamma、beta |
| 首次保存与随后调整的检查点序号 | 5，随后无变化 | 5、12 |
| 记录笔记事件 / 单独调整事件 | 6 / 0 | 6 / 1 |
| 请求数 / 成功工具调用数 | 10 / 12 | 10 / 12 |
| 送达回合 / 代码检查 | 3/3，8/8 | 3/3，8/8 |
| 笔记消息合计字节 | 11,103 | 11,155 |
| 请求体合计字节 | 233,824 | 234,118 |

[逐请求记录](RESULTS.json)保留指令、样例、代码裁判、最终文件清单和工具定义摘要。清单按键排序后以紧凑 UTF-8 JSON 计算 SHA-256。两组这些摘要相同。第 3 至 10 次请求提供笔记工具，工具定义逐包一致。运行器与中继记录的每个请求体哈希相符，字节数与回环端记录相符。最终构建复跑得到相同的汇总。第 9、10 次普通排序本来也会挤掉目标，单条笔记的独立集成测试另行验证了后台隐藏和点名取回。

两组差额为 294 字节，包含偏好参数和回执等开销。脚本没有测试模型会不会主动选择、自然答复正确率、缓存命中或实际费用。代码检查只覆盖样例实现。回环对照在一个会话内连续执行三轮，冷恢复由关闭并重开命名会话的[五项集成回归](../../../crates/agent-compose/tests/coding_revision/note_attention.rs)覆盖。

## 验证与兼容性

| 本地检查 | Windows | WSL2 Ubuntu |
| --- | ---: | ---: |
| Compose 编码与记忆 | 31 通过，4 忽略 | 31 通过，5 忽略 |
| Contracts 库 | 323 通过 | 323 通过 |
| Runtime 库 | 932 通过，2 忽略 | 935 通过，2 忽略 |
| 工具参数 | 3 通过 | 3 通过 |
| 输入重打包、答复新鲜度、笔记写入、只读子研究 | 16、6、6、5 通过 | 16、6、6、5 通过 |
| 内置组件、依赖方向 | 5、3 通过 | 5、3 通过 |

[写入回归](../../../crates/agent-runtime/tests/task_note_write_liveness.rs)覆盖了日志刷写中的取消请求和刷写失败后的恢复要求。两平台使用 `RUST_MIN_STACK=8388608`，Ubuntu 另用 `CARGO_TARGET_DIR=/mnt/d/cargo-target-linux`。格式和全工作区严格 Clippy 通过。以下为本地检查命令。没有执行全工作区测试或托管 CI。

```sh
cargo fmt --all -- --check
cargo clippy --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --offline -j 3 -p agent-compose --test coding_revision_completion -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-contracts -p agent-runtime --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p tool-runtime --lib task_notes -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-runtime --test input_budget_repacking --test reply_evidence_freshness --test task_note_write_liveness --test read_only_research -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-conformance --test builtin --test dependency_boundaries -- --test-threads=2 --quiet
python -B scripts/doc_consistency.py
git diff --check
```

旧检查点缺少偏好字段时沿用原行为。严格解码的旧程序可能拒绝包含新字段的检查点或包含新事件的日志。Rust 调用方构造 `TaskNoteRequest::Put` 时可传 `attention: None`，穷举匹配须处理 `TaskNoteRequest::Attention` 和 `RuntimeEvent::TaskNoteAttentionChanged`。详见[配置说明](../../CONFIGURATION.md#task-note-attention)。
