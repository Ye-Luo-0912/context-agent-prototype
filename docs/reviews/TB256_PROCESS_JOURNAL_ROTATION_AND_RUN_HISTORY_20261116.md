# TB256 进程效果日志轮换和超长历史链查询

2026-11-16。工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。

## 进程效果日志

- 原 `process-effects.jsonl` 继续作为首段和跨段排他锁。每段保存最多 65,536 条效果记录，并保留字节上限。全局序号连续。写入并同步新段头后，旧段写入带身份和校验和的封存回执，再发布后继。轮换在写入边界完成，旧格式可直接接续。[分段协议](../../crates/agent-workspace/src/process_journal/segments.rs)
- 重开只接续封存回执绑定的段。封存后尚未发布的后继可以从匹配的暂存段头继续发布。缺段、错段或已发布的后继缺少封存回执时，恢复拒绝以空日志继续。轮换保留每一条 spawn 和 exit，原 PID、创建身份令牌与操作及效果的绑定跨段校验。用效果 ID、操作 ID 和当前 PID 的索引避免登记和恢复时反复线性搜索。[证据关联](../../crates/agent-workspace/src/process_journal.rs)
- Windows 先写入 65,535 条校验和正确的旧格式夹具记录。生产 `process.run` 的实际子进程写入第 65,536 条，发布后继后由运行时工作区接口继续写入另一次实际子进程的 spawn 和 exit，共 **65,538 条效果记录**。强制终止宿主后两次重开。原操作保留同一效果 ID 和 `Executing` 状态，Core 返回 `RecoveryRequired` 并拒绝新的任务，后继的已退出效果恢复成 `CompletedValue`。复验还覆盖跨两次轮换的退出与 PID 复用，以及封存与发布之间的恢复。[生产入口回归](../../crates/agent-compose/tests/process_journal_rotation.rs)

## 历史完成查询

- 事件日志为每个 run 维护可重建的完成位置和恢复边。封存索引绑定源日志的结束行、字节位置与摘要。查询按当前 run 和已有恢复边的顺序遍历，读取原行核对 Task、run、事件及摘要。小型旧分区可以完整读取，大型旧分区保留有界尾扫。每次查询最多走 4,096 个分区，原始尾扫仍最多 65 次。[持久索引](../../crates/agent-storage/src/trace_history.rs) [Runtime 查找](../../crates/agent-runtime/src/work.rs)
- 320 个真实日志分区混合了有索引和旧格式。早期完成行与一条中间恢复边分别位于两个大于 8 MiB 的分区首部。同一数据上的旧查询在 65 次尾扫后返回覆盖不足，新查询能找到最早 run 的完成记录。单组五次查询约 637 毫秒，原始尾扫为零。缺源分区或摘要被破坏时返回覆盖不足。[历史回归](../../crates/agent-runtime/src/work.rs)

## 验证范围

- Windows 四个库目标通过 1,087 项。运行时崩溃恢复、进程隔离、轮换强杀和依赖边界通过 12 项集成验收。六个相关 crate 的全目标严格 Clippy、仓库格式检查和文档门通过。
- Windows 的强制终止使用子进程的 OS 级终止接口。Ubuntu WSL 未能在有界等待内执行 `/bin/true`。`agent-workspace`、`agent-storage`、`agent-runtime` 已通过 `x86_64-unknown-linux-gnu` 全目标交叉检查。Linux 原生 SIGKILL 运行仍待补验。
- 归档段原样保留，启动会顺序校验已链接的全部段。已结算归档的安全裁剪需要独立的 Core 证据。超出单分区索引或原始扫描覆盖的查询仍会报告覆盖不足。外部模型请求为零。

```text
cargo test --locked --offline -j 2 -p agent-workspace --lib process_journal -- --nocapture
cargo test --locked --offline -j 2 -p agent-compose --test process_journal_rotation -- --nocapture
cargo test --locked --offline -j 2 -p agent-runtime --lib review_completion_lookup_tests -- --nocapture
cargo test --locked --offline -j 2 --lib -p agent-workspace -p agent-storage -p agent-runtime -p agent-core
cargo test --locked --offline -j 2 -p agent-compose --test process_journal_rotation --test crash_resume --test task_process_isolation -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-workspace -p agent-contracts -p agent-core -p agent-storage -p agent-runtime -p agent-compose --all-targets -- -D warnings
cargo check --locked --offline -j 2 --target x86_64-unknown-linux-gnu -p agent-workspace -p agent-storage -p agent-runtime --all-targets
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

原始验证日志保存在 `C:\Users\Ye_Luo\.cache\codex-tb256-runtime`。
