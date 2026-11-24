# TB262 项目级记忆和跨会话检索

2026-11-17。工作树 `codex/tb194-bounded-continuation`，开工时 HEAD 为 `758676ec6e5f85e870d1647f0d9ba2c62396ddb8`。验收覆盖本轮 Runtime 工作树改动。

## 接入与归属

普通命名会话的工作区由组合层绑定到规范项目路径派生的状态分区。模型用按需工具 `project.memory` 显式发布当前任务的一条已保存笔记，带稳定 ID 和精确笔记修订。Runtime 核对已准入的工具调用、原任务和证据，再写入宿主服务工作区的固定项目目录。工具参数只选择笔记修订或查询词，项目作用域由宿主设置。[命名会话接线](../../crates/agent-compose/src/sessions.rs) [Runtime 控制](../../crates/agent-runtime/src/actor/project_memory.rs)

项目目录保存最近发布的 128 条，每个来源任务和笔记只保留最新已发布修订。写入使用跨进程文件锁、校验和、已同步的暂存文件以及原子替换。回归覆盖写锁竞争、遗留半写暂存和跨项目目录复制。记忆生命周期和原任务检查点、日志及制品的生命周期分别维护。[项目目录](../../crates/agent-workspace/src/project_memory.rs)

检索按词和路径匹配，也可查询稳定 ID。每次最多返回四条，最多核对 32 个不同源码路径，每份封存制品的复核上限为 4 MiB。匹配结果可区分源码已改、源码缺失、证据缺失、证据损坏和待复核，并保留旧结论作为历史线索。搜索结果位于本轮的普通工具回复中。在其他会话验证原制品时仅投影摘要和状态，原制品读权限继续由各会话拥有。每个任务仍由自己的 Core 权限及验证回执决定执行与验收。

## 三文件对照

项目 A 的 `diagnosis` 命名会话实际读取 Python `rollup` 的解析器、报告和 CLI，并运行一次会失败的独立检查配方。随后以三个源码观察和失败制品发布一条笔记，关闭发布者。另一个名为 `implementation` 的会话从同一项目目录查到该发现，核验文件版本和原日志后执行三个文件的修复。对照项目使用相同源码、配方和最终独立检查器，消费会话直接从诊断开始。两组都通过修复后的验证和独立检查器的八项断言。

| 第二会话的工作量 | 直接诊断 | 复用项目记忆 |
| --- | ---: | ---: |
| 模型发起的源码读取 | 3 | 0 |
| `verify.run` 请求 | 2 | 1 |
| 实际执行验证 | 2 | 1 |
| 含首次工具发现和加载的模型决策 | 5 | 6 |

记忆省下的是一次真实的失败诊断执行，修复后仍重新验证。共享组还有本地文件与已封存日志的哈希复核。首次发现、加载和查询增加了决策，表中不包含第一会话的发布成本。另一次两组均先查询的对照中，未命中组经回退完成用 8 次决策，命中组用 6 次。

同一状态根下，另一项目使用同名发布者和完全相同的源码文件，按已知 `memory_id` 查得零条。未发布的笔记在同项目也查得零条。改写和删除解析器分别返回 `source_changed`、`source_missing` 和精确路径。替换以及删除原失败日志分别返回 `evidence_invalid`、`evidence_missing`。消费会话收到原运行和调用身份，单独尝试打开原制品仍被拒绝。[端到端夹具](../../crates/agent-compose/tests/coding_revision/project_memory.rs)

## 验证范围

测试用确定性的本机脚本模型驱动真实 Runtime、工具和 Python 检查器。发布者和消费会话是同一测试进程中独立启动的命名 Runtime。结果覆盖本机工作量和证据状态，真实模型自主召回和供应商费用另行评估。首版适用于共享工作区命名会话。

Ubuntu 首次并行集成测试中，原有任务笔记冷恢复用例在重开实例时遇到 `operations.lock` 被占用。项目记忆验收通过，同一集成命令复跑时原用例也通过。首次日志保存在 `linux-integration-final.log`，锁冲突原因尚未确认。

| 复验范围 | Windows | Ubuntu |
| --- | ---: | ---: |
| 五个相关 crate 的库测试，Runtime 用最终作用域接线复跑 | 1,651 通过，2 忽略 | 1,658 通过，4 忽略 |
| 跨文件、冷恢复、依赖边界、证据保留与版本复核 | 18 通过，1 付费测试忽略 | 18 通过，1 付费测试忽略 |
| 原生 Host 和命名会话入口 | 20 通过 | 22 通过，1 忽略 |

两端严格 Clippy、格式和文档检查均通过。真实供应商请求为零。

```text
cargo test --locked --offline -j 2 --lib -p agent-contracts -p agent-workspace -p agent-runtime -p tool-runtime -p agent-compose
cargo test --locked --offline -j 2 -p agent-compose --test coding_revision_completion --test crash_resume -p agent-runtime --test resource_revalidation_kind --test context_retained_receipts -p agent-conformance --test dependency_boundaries -- --nocapture
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions -p agent-host --test host_e2e
cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-workspace -p agent-runtime -p tool-runtime -p agent-compose -p agent-host -p agent-tui --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

验收日志位于 `C:\Users\Ye_Luo\.cache\codex-tb262-project-memory`。
