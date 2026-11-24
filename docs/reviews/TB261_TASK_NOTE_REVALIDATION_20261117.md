# TB261 任务笔记的版本复核与上下文

2026-11-17。工作树 `codex/tb194-bounded-continuation`，开工时 HEAD 为 `81548cb5043c9fe38214ecf9b1b6dfae3fe1f00b`。验收覆盖本轮 Runtime 工作树改动。

## 复现与结果

续跑时，执行状态与任务笔记会分别向工作区查询同一份源码的版本。结构化笔记已通过 Task 检查点保存，`task.notes` 回执还会作为工具观察进入 Context。下一轮可能因此同时拿到当前笔记和带有旧状态的回执。

| 本机行为 | 改动前 | 改动后 |
| --- | ---: | ---: |
| 三个共享路径的版本查询 | 6 次 | 3 次 |
| 三次保存、一次查看后新增的 Context 笔记回执 | 4 条 | 0 条 |

第一个探针经由实际工作区版本接口，分别覆盖源码未变、改写和缺失。第二个探针对原三文件 Python 任务执行协议压缩、Context GC 和两次检查点冷恢复。模型仍从工具协议收到原失败原因和封存日志引用。修改解析器后，只需补读该文件、修复并实际验证一次。在修复工具的同一批次中按 ID 查询工作笔记，立即确认修复后的版本重新匹配。独立检查器最终通过八项断言。

## Runtime 行为

- 执行状态保留原优先级和最多八个查询。任务笔记复用同一轮的查询结果，再按新旧顺序最多补查 32 个路径。两批沿用四路并发以及同一个五秒截止时间。未核实的笔记保持待复核。笔记查询超时保留已完成的执行复核。[共用版本查询](../../crates/agent-runtime/src/execution/freshness.rs) [Actor 复核](../../crates/agent-runtime/src/actor/revalidation.rs)
- 查单条笔记时，Runtime 在已准入的工具操作中异步补查该条笔记还未核对的路径。取消和操作身份继续走原工具路径。查索引时使用已有结果。版本状态只存在于本轮，不随检查点序列化。[笔记版本选择](../../crates/agent-runtime/src/execution/task_notes.rs) [按 ID 查看](../../crates/agent-runtime/src/actor/task_notes.rs)
- 笔记的来源与原解释继续保存在 Task 状态。保存与查看回执通过原工具协议和运行日志传递，历史 Context 副本继续按原生命周期管理。Core 审批、验证及完成仍由既有回执负责。[回执分流](../../crates/agent-runtime/src/actor/mod.rs) [跨文件验收](../../crates/agent-compose/tests/coding_revision/task_notes.rs)

## 验证范围

完整读取并改动了笔记复核、工具回执分流和按 ID 查看路径，核对原有执行复核、工作区内容哈希接口和跨文件恢复夹具。测试使用本机脚本模型，Runtime 在同一测试进程内重建。这里测量的是本机工作区版本查询次数和 Context 副本数量，真实模型输入用量及供应商费用需要另行实测。

Windows 通过 732 项 Runtime 库测试，Ubuntu 原生通过 734 项，各有一项忽略。两端各通过 35 项定向集成测试，各有一项付费测试忽略。两端的 Runtime 与 Compose all-targets 严格 Clippy 通过，仓库格式及文档检查通过。外部模型请求为零。

```text
cargo test --locked --offline -j 2 -p agent-runtime --lib
cargo test --locked --offline -j 2 -p agent-runtime --test runtime_preparation_liveness --test resource_revalidation_kind --test input_budget_repacking --test context_retained_receipts -p agent-compose --test coding_revision_completion -p agent-conformance --test dependency_boundaries -- --nocapture
cargo clippy --locked --offline -j 2 -p agent-runtime -p agent-compose --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

复现与验证日志位于 `C:\Users\Ye_Luo\.cache\codex-tb261-note-cost`。
