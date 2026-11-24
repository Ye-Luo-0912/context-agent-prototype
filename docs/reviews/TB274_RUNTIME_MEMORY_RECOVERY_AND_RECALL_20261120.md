# TB274 Runtime 记忆恢复、检索和长期目录

2026-11-20，共享工作树 `codex/tb194-bounded-continuation`，起始 HEAD `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。本轮实施 [TB273 审查](TB273_RUNTIME_CONTEXT_AND_MEMORY_REVIEW_20261120.md) 确认的四项。

## 任务笔记的恢复承诺

旧实现先发出 `task.notes put` 的成功结果，再调度任务检查点。原生强杀夹具在检查点开始前抓到已发布的成功结果，此时最新检查点仍缺正文。现在 RuntimeActor 保留同一个工具操作，等待含笔记修订的原有任务检查点落盘，随后才发成功结果。结果中的 `checkpoint_sequence` 可与 `CheckpointDurable` 核对。没有检查点存储的组合入口报告 `memory_only`。旧检查点仍由原有读取路径恢复。[笔记提交](../../crates/agent-runtime/src/actor/task_notes.rs) · [检查点完成边界](../../crates/agent-runtime/src/actor/safepoint.rs)

| 结束宿主的时点 | 审计事件 | 成功结果 | 重开后笔记 |
| --- | --- | --- | --- |
| 审计已刷写，检查点尚未落盘 | 有 | 无 | 无 |
| 检查点已落盘，工具成功结果尚未发出 | 有 | 无 | 原修订、正文和源码证据 |
| 订阅方收到工具成功结果 | 有 | 有，同一个检查点序列 | 原修订、正文和源码证据 |

回归启动独立进程，由父进程强制结束，再经正常命名会话入口恢复。对原源码读取调用、观测路径和文件修订逐项核对，重开没有重复执行先前的读操作或笔记写入。写盘错误触发恢复围栏。测试在审计刷写和检查点准备时分别停住工作，检查状态查询、取消和最终恢复。[强杀回归](../../crates/agent-compose/tests/coding_revision/task_notes.rs) · [慢写与写盘失败回归](../../crates/agent-runtime/tests/task_note_write_liveness.rs)

## 首屏和按需查证

任务笔记按当前指令的适用性、笔记 ID、文件路径和主题词优先复核，投影优先展示已确认的相关记录。构造五条笔记，四条较新记录的来源已修改，较旧的有效记录进入首位，来源复核维持 32 个路径的上限。按 ID 的详情仍重新核对来源。

项目记忆的首页无可用结果时，在同一工具调用内最多再查看一页。两页共用来源检查量和截止时间。只有来源及证据通过检查，且适用于当前任务或绑定源码的记录才作为建议。建议在工具响应前部给出，附原 ID、修订和简要依据。排名页、游标和原命中总数保留，未找到可用记录时仍提供后续查询。实测首页四条失效、下一条有效的跨文件任务，用一次检索获得目标，脚本决策从 6 轮到 5 轮，零次读取发布者已读的源码，一次修复后验证，独立裁判 8/8。有效记录超过查找范围时，结果仍给续查参数。回归包含中文普通任务的工具发现、同名不同路径及无关查询。[任务来源复核](../../crates/agent-runtime/src/execution/task_notes.rs) · [项目检索](../../crates/agent-runtime/src/actor/project_memory.rs) · [跨文件验证](../../crates/agent-compose/tests/coding_revision/project_memory.rs)

计量脚本把首页建议纳入有效召回，同时单独计数游标翻页。基于源状态和适用范围判定是否可用，仍保留原裁判、模型自报、物理请求和供应商账务各自的观测口径。[计量实现](../../scripts/terminal_bench_pilot/run_project_memory_pair.py)

## 默认宿主对照

真实 `agent-host` 进程通过本地协议提交任务，同源目录下另一个命名会话修改解析器，再以原会话重开续跑。两组使用相同的三文件夹具、本地脚本供应商、12,288 的声明窗口和 512 的输出预留。夹具在合法检查点中建立 README 的必需正文声明。断言实际 HTTP 模型请求携带原用户约束和失效笔记，捕获协议压缩，在修复前确认收到另一会话所改的解析器正文。

| 策略 | 冷恢复后的 README | 恢复段读取 | 全旅程模型决策 | 独立裁判 |
| --- | --- | --- | --- | --- |
| 宿主默认 Rolling | 明确报告必需正文缺项，随后补读 | README、解析器 | 22 | 8/8 |
| 显式 Dynamic | 首次恢复请求随保留的完整正文送达 | 解析器 | 21 | 8/8 |

该旅程复现了另一个问题。先移除笔记再裁剪其它内容时，即使最后腾出了空间，原实现也无法把笔记放回。修复后在最终装配阶段仅用剩余空间回填笔记，两种策略都能在恢复后的第一条请求看见来源失效。必需正文仍优先，实际请求和对照视图同样计价。默认策略保留 Rolling，以兼容已经存在的会话检查点。该样本确认 Dynamic 在保留证据可用时省一次读取和一次决策。[真实宿主测试](../../crates/agent-host/tests/host_process_variant/context_memory.rs) · [最终装配](../../crates/agent-runtime/src/actor/model.rs)

## 长期目录和缓存

目录版本 3 在原有 4 MiB 目录和 8192 个修订头边界内保留所有当前发布正文。超过容量则拒绝新发布，保留上一次已提交的目录。新版仍可读 v1 和 v2，第一次写入升级目录，旧的撤回和修订下限保留。升级后的存储需要支持 v3 的 Runtime。旧版本已经移除的正文需要来源会话重新发布。继续沿用原有原子替换、Core 写权限和未确认发布的台账。

热查逐字节比对已校验的目录，字节相等就复用目录、ID 查找表和限量的排序结果。仍会读完整目录和复核候选来源。真实同尺寸并恢复原修改时间的篡改夹具能触发完整性错误。新增记录和替换会让旧游标过期，160 条记录可完整分页到尾。测得当前负载下这个单文件方案达标，保留原子持久化入口。[目录实现](../../crates/agent-workspace/src/project_memory.rs) · [替换与容量](../../crates/agent-workspace/src/project_memory/mutation.rs) · [排名复用](../../crates/agent-workspace/src/project_memory/ranking.rs)

| Windows 未优化构建，两会话交替发布 160 条、同查询热查 40 次 | 改动前 | 改动后 |
| --- | ---: | ---: |
| 可检索正文 | 128 | 160 |
| 最早一条按 ID 查找 | 0/1 | 1/1 |
| 目录占用（字节） | 93,784 | 109,938 |
| 冷查（毫秒，单次） | 35.347 | 36.329 |
| 热查中位数 / P95（毫秒） | 3.119 / 3.380 | 0.273 / 0.445 |
| 159 次追加写入总耗时（秒） | 5.88 | 4.84 |

以上是同一测试形状的两次本机采样。目录写入仍重写单文件，接近容量或多写者争用下的吞吐需要单独测量。供应商缓存用本地线测复核路由、前缀和未知端点字段处理，真实供应商调用为 0，当前没有新增的费用样本。

## 最终复验

```text
cargo test --locked --offline -j 2 -p agent-runtime -p agent-workspace -p context-simple -p context-baselines -p agent-contracts -p tool-runtime --lib -- --test-threads=3 --quiet
cargo test --locked --offline -j 2 -p agent-runtime -p agent-compose -p agent-host --test coding_revision_completion --test task_note_write_liveness --test input_budget_repacking --test host_process_variant --test cache_routing_wire_acceptance --test runtime_preparation_liveness -- --test-threads=2 --nocapture
cargo clippy --locked --offline -j 2 -p agent-runtime -p agent-workspace -p agent-contracts -p tool-runtime -p agent-compose -p agent-host --lib --test coding_revision_completion --test task_note_write_liveness --test host_process_variant -- -D warnings
cargo test --locked --offline -j 2 -p agent-runtime --test turn safepoint:: -- --test-threads=2
cargo test --locked --offline -j 2 -p agent-runtime -p agent-compose -p agent-host --test task_note_write_liveness --test coding_revision_completion --test host_process_variant -- --test-threads=2
python -B -m unittest discover -s scripts/tests -p test_project_memory_pair.py
python -B scripts/doc_consistency.py
```

Windows 六个库目标通过 2172 项，8 项忽略。六个集成目标通过 54 项，3 项忽略。另复验检查点的既有 18 项用例、脚本计量 5 项用例、严格 Clippy、Rust 格式和文档检查。Ubuntu WSL 的 `/bin/true` 探针在 12 秒内无返回，本轮原生验收覆盖 Windows。
