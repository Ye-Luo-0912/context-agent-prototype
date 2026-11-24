# TB251 验证进程树的 Linux 资源配额

2026-11-14。基于共享工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮检查了离线配方启动、进程结算、`verify.run`、宿主证明与独立验收的直接调用链。现有进程组负责终止后代，运行时限约束等待时间。此次增加内核执行的进程树资源配额。

## 实现

- 操作员在任一 Linux 离线配方中加入 `resources`，由宿主环境的 `AGENT_VERIFICATION_CGROUP_PARENT` 指定已委派的 cgroup v2 路径。每次执行创建独立子组，在目标程序执行前安装 `cpu.max`、`memory.max`、`pids.max`，关闭该子组的 swap 并启用 OOM 组处理。可选的 `max_file_bytes` 复用 `RLIMIT_FSIZE`，作用于单个普通文件。 [配置与启动方式](../AGENT_RUNTIME_SESSION.md#限制验证进程树的资源)、[Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html)
- `agent-process` 持有 cgroup 目录与退出句柄。子进程在已有 Landlock 和 seccomp 规则下完成加入，成员描述符在 `exec` 时关闭。退出和超时通过 `cgroup.kill` 处理整棵树，确认 `populated=0` 后删除子组。失败仍通过既有恢复状态返回。运行时工具和独立验收记录已启用的配额、CPU 节流周期、内核 OOM 和任务数限制事件。 [cgroup 实现](../../crates/agent-process/src/verification_cgroup.rs)、[进程结算](../../crates/agent-process/src/command_child.rs)、[工具结果](../../crates/tool-runtime/src/tools/process.rs)
- 配额属于宿主配方，参与精确证明、等价类和独立验收身份。原配置缺少 `resources` 时使用原执行路径。设置配额或加入 cgroup 失败会在目标程序执行前报错。 [配方身份](../../crates/tool-runtime/src/verification.rs)、[启动配置](../../crates/tool-runtime/src/verification_sandbox.rs)

## 实际验证

- 在 Ubuntu WSL `6.6.87.2` 中以普通用户建立一次性的 systemd 委派 scope。三个生产入口运行同一探针，实测 250 milli-CPU 触发节流、两任务限额使额外的 `fork` 返回 `EAGAIN`、4 KiB 单文件限额返回 `EFBIG`，子进程无法以写方式打开 cgroup 控制文件。另测 64 MiB 内存限制触发 OOM、模型反馈给出内核 OOM 证据、超时结束后无残留子组。无需系统级配置变更。 [委派回归](../../crates/tool-runtime/src/tools/verify.rs)
- 同一真实跨文件任务在半 CPU、128 MiB、8 任务、8 MiB 单文件配置下复跑，保留失败日志和原 Task 截止时间。从第 7 次决策重启续跑，第 11 次决策完成双文件修复，8 项独立验收通过。改动 `cpu_millis` 后，既有验收回执变为 `stale`。没有委派路径的执行返回 `error` 且没有运行回执。Windows 使用原有 `host` 模式完成同一任务。模型回合由本机 HTTP 夹具驱动，外部模型请求 0 次。 [原任务与裁判](TB243_ON_DEMAND_NAVIGATION_VERIFICATION_20261113.md)
- Windows 460 项库测试、Ubuntu WSL 477 项普通库测试通过。两个平台各通过 12 项命名会话、宿主证明和依赖边界集成测试。Linux 委派用例单独运行通过。Windows 和 Ubuntu WSL 的最终定向测试、严格 Clippy、格式和文档检查通过。

```text
cargo test --locked --offline -j 2 -p agent-process -p tool-runtime --lib
cargo test --locked --offline -j 2 -p tool-runtime --lib delegated_cgroup_applies_resource_limits_to_all_verification_paths -- --ignored --nocapture
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions -p agent-compose --test task_proof_scope -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-process -p tool-runtime --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机证据在 `C:\Users\Ye_Luo\.cache\codex-tb251-verification`。最终 WSL 任务为 `cross-file-g7wpd2zg`，Windows 任务为 `cross-file-0579z35o`，另有 `linux-final-delegated.log` 与 `linux-policy-receipts.log`。

## 剩余范围

单文件上限由内核执行，临时目录总占用仍受宿主文件系统控制。cgroup 配额作用于每次配方的进程树。跨会话总配额、宿主崩溃后的孤儿配额组回收，以及 Windows 的资源、文件与网络策略仍有独立验收范围。
