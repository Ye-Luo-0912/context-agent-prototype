# TB260 结构化任务笔记与证据绑定

2026-11-17。工作树 `codex/tb194-bounded-continuation`，开工时 HEAD 为 `50bccd2086bb7a6cce6adb7638635bb74440f027`。验收包含本轮未提交的 Runtime 改动，实施 TB259 中任务笔记这一切片。

## 生产入口与持久状态

- 新增目录按需工具 `task.notes`。`list` 提供索引或指定 ID 的完整笔记，`put` 按稳定 ID 与当前笔记修订更新。模型提供解释和观察 call ID，Runtime 从实际 TurnFrame 绑定证据。控制反馈、未出现的调用、重复 call ID 和失败类型不匹配会被拒绝。更新同一笔记可沿用该笔记的既有来源。[参数契约](../../crates/agent-contracts/src/task_notes.rs) [工具接线](../../crates/tool-runtime/src/tools/task_notes.rs)
- 笔记保存在 Task 的 ExecutionState，采用原安全点与检查点写入。每条来源保留 run、turn、call ID、工具名、成功或失败、短摘要、原结果摘要哈希、封存制品、资源修订和可用的验证配方记录。保存前确认当前 run 可以读取制品且内容摘要匹配，整批校验有五秒上限。恢复为已验证的旧制品建立原有谱系读取权限，接纳顺序排在原用户方向与验收引用之后。旧检查点省略该字段时得到空笔记集。[Actor 提交](../../crates/agent-runtime/src/actor/task_notes.rs) [存储与绑定](../../crates/agent-runtime/src/execution/task_notes.rs)
- 调用前先在已有异步复核操作里重新查询源码哈希。并发读取保持四项，沿用该操作的取消与超时边界。源码变化或缺失有明确状态，I/O 未确认时保持待复核。查询缓存不序列化，也在显式恢复时清空。笔记解释与历史工具结果会保留，实际 PASS 和完成结算仍取原验证权威。
- 模型收到 user-role 的有界笔记投影。详细来源按需查询。投影进入真实发送预算并位于协议之后，原工具调用和源码修改继续进入 Core。[请求投影](../../crates/agent-runtime/src/prompt.rs) [复核入口](../../crates/agent-runtime/src/actor/revalidation.rs)

## 真实跨文件验收

复用仓库的 Python rollup 三文件任务和独立 baseline 检查器，读取和修复 `rollup/parse.py`、`rollup/report.py`、`rollup/__main__.py`。首先运行失败测试，保存原约束、失败原因及来源。修复三文件后通过八项独立检查，再记录工作笔记。

验收观察到实际模型请求发生协议尾部压缩，并执行 Context GC。检查点写入封存文件后，销毁 Runtime 与 Context 并重新构建，通过文件重新解码恢复原 Task。测试进程保持运行，共执行两次 Runtime 冷重建。原用户方向仍在请求中，失败制品经新 run 的谱系读取和摘要校验，原错误原因仍可读。[跨文件夹具](../../crates/agent-compose/tests/coding_revision/task_notes.rs)

| 未变源码的恢复阶段 | 移除笔记的对照 | 保留笔记 |
| --- | ---: | ---: |
| 模型发起的 `fs.read` | 3 | 0 |
| 重复 `verify.run` 请求 | 1 | 0 |
| 实际重新执行验证 | 0 | 0 |
| 模型决策 | 5 | 3 |

对照组已有的验证复用机制避免了实际重跑，本次笔记进一步减少补读和重复验证请求。决策由读取真实请求状态的本机脚本模型驱动，表中数据衡量机制接线，真实 LLM 的质量与费用仍待同题评估。两组都运行真实源码与独立检查器。

第二次冷重建前，宿主改变解析器源码。恢复后的笔记标记 `source_changed` 并准确指出 `rollup/parse.py`。模型夹具只补读该文件，修复后实际执行一次验证，最终八项独立检查通过。原失败原因和旧制品保持可读。

## 验证与边界

定向回归覆盖来源缺失和歧义、稳定修订更新、保留旧来源、不把反序列化状态当作当前源码、源码变化和缺失、读取故障、错误任务归属以及工具 schema 的 null 兼容。制品校验回归覆盖未授权的其他 run、缺少工作区以及封存后内容被替换，恢复容量回归确认笔记引用不会挤掉原用户方向。添加新工具后，目录分页测试改用小匹配集合验证内联行为，避免把整个内置目录一直视为小目录。

| 已执行范围 | Windows | Ubuntu 原生 |
| --- | ---: | ---: |
| `agent-contracts` 库测试 | 291 通过 | 291 通过 |
| `agent-runtime` 库测试 | 729 通过，1 忽略 | 731 通过，1 忽略 |
| `tool-runtime` 库测试 | 414 通过，1 忽略 | 417 通过，3 忽略 |
| 跨文件、崩溃恢复、输入预算、保留回执、用户方向链与依赖边界集成测试 | 26 通过，1 付费测试忽略 | 26 通过，1 付费测试忽略 |

Windows 和 Ubuntu 均通过五个受影响 crate 的 all-targets 严格 Clippy。补充制品校验后重跑完整 Runtime 库测试、三文件冷恢复验收与受影响的严格 Clippy。Linux 构建缓存放在 C 盘映射目录，任务夹具和验证临时目录位于 Linux 原生文件系统。

当前数据为单任务的简短笔记。项目级跨会话知识与摘要模型的结论保真度另有验收。笔记不压入 Context 摘要中，原约束由既有用户指令和任务状态保存。

```text
cargo test --locked --offline -j 2 -p agent-compose --test coding_revision_completion structured_notes -- --nocapture
cargo test --locked --offline -j 2 -p agent-runtime --lib task_notes
cargo test --locked --offline -j 2 --lib -p agent-runtime -p agent-contracts -p tool-runtime
cargo test --locked --offline -j 2 -p agent-compose --test coding_revision_completion --test crash_resume -p agent-runtime --test input_budget_repacking --test context_retained_receipts --test user_direction_chain -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-runtime -p tool-runtime -p agent-compose -p agent-tui --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

日志保存在 `C:\Users\Ye_Luo\.cache\codex-tb260-task-notes`。外部模型请求为零。
