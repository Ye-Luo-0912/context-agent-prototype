# TB253 Linux 验证宿主的崩溃资源回收

2026-11-14。基于共享工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮检查了配额组的分配与结算、宿主进程监督、命名会话锁、独立验收和 Core 操作恢复的直接路径。原先的 PID 台账能处理已记录的宿主子进程；当配方的进程组首进程先退出时，PID 台账无法证明 cgroup 中的后代已经退出，也没有临时目录的持久身份。

## 实现

- Linux 配额配方在创建临时目录和 cgroup 前持久记录一次执行的唯一名称、宿主 PID 与创建身份、委派父组身份。绑定新 cgroup 和临时目录的设备、inode 后才允许启动。资源由现有 Runtime 启动监督对账，离线验收也用命名会话的持久状态。 [持久记录](../../crates/tool-runtime/src/supervision/verification.rs)、[配方启动](../../crates/tool-runtime/src/verification_sandbox.rs)
- 重启只在原状态中逐条处理已失效的宿主。读取或身份确认失败时保留记录。只有绑定到原叶组的记录才会向 `cgroup.kill` 写入，随后等 `populated=0`，删除叶组、临时目录及记录。未绑定的叶组只可清理空组。原组在同一系统启动周期不可见时保留恢复证据。 [内核结算](../../crates/agent-process/src/verification_cgroup.rs)、[Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html)
- 独立验收的重建目录使用命名会话锁管理。运行中的验收和普通验证仍各自持有资源，完成后按既有退出路径结算。`agent-session` 在 Core 仍保留恢复围栏时输出 `session_recovery_required`，不会自动重发配方，也不会写入新的通过回执。 [验收接线](../../crates/agent-tui/src/delivery_acceptance.rs)、[启动行为](../../crates/agent-tui/src/bin/agent-session.rs)

## 已执行验证

- Ubuntu WSL `6.6.87.2`，使用普通用户临时委派的 cgroup v2。两个真实 `agent-session` 共享同一委派父组，并各自启动配额验证。甲的配方主进程先退出，后代仍持有私有 tmpfs。强杀甲宿主后，确认 cgroup 和目录仍存在。重启甲回收了后代、cgroup、临时目录与资源记录。乙原来的两个 PID 和目录仍在运行，随后可正常取消并清理。甲保留 `recovery_required`，重启没有发出新的模型请求。 [强杀回归](../../crates/agent-tui/tests/named_sessions/verification_recovery.rs)
- 强杀正在运行独立验收的进程，再以同一命名会话重开。确认验收的两个 PID、验证 cgroup、临时目录和交付重建目录均已回收。子组委派检查没有发现残留的测试验证组。
- Linux 监督回归覆盖活宿主、被替换的临时目录及同一启动周期不可访问的父 cgroup。另复跑委派配额和累计写满测试，并用真实跨文件任务验证普通退出、原 Task 冷续跑和 8 项独立验收。模型响应由本机 HTTP 夹具提供，外部模型请求为 0。 [上轮跨文件验收](TB252_VERIFICATION_SCRATCH_QUOTA_20261114.md)
- Windows 与 Ubuntu WSL 两端的库测试和命名会话、宿主证明、监督门及依赖边界集成测试通过。最终修改复查了 Windows 命名会话、Linux 强杀和监督回归，以及双平台严格 Clippy。

```text
cargo test --locked --offline -j 2 -p agent-process -p tool-runtime --lib
cargo test --locked --offline -j 2 -p tool-runtime --lib supervision
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions -p agent-compose --test task_proof_scope --test supervision_gate -p agent-conformance --test dependency_boundaries
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions verification_host_crash_recovers_only_the_dead_sessions_resources -- --ignored --nocapture
cargo clippy --locked --offline -j 2 -p agent-process -p tool-runtime -p agent-tui --all-targets -- -D warnings
```

本机证据在 `C:\Users\Ye_Luo\.cache\codex-tb253-verification`，包括 `linux-verified-crash.log`、`linux-final-supervision.log`、`linux-verified-delegated.log`、`linux-verified-scratch.log` 和原生跨文件任务 `cross-file-adndrut3`。

## 范围

重启回收适用于使用 `resources` 的新 Linux 验证配方。升级前缺少持久记录的遗留目录仍需按实际宿主证据处理。本次强杀作用于宿主进程，保留原 Linux 实例和委派父组。Windows 资源和隔离策略仍为后续切片。
