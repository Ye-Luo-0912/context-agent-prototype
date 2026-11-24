# TB252 Linux 验证临时目录总量配额

2026-11-14。共享工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮检查了验证配方配置、Linux 进程启动、Landlock 规则、cgroup 结算和临时目录回收的直接调用链。原有 `RLIMIT_FSIZE` 约束单个文件，多个文件的累计分配此前仍取决于宿主文件系统。

## 实现

`resources.max_scratch_bytes` 可在两种 Linux 离线配方中启用。目标进程在私有用户和挂载命名空间中使用单独的 tmpfs。数据容量按 Linux 页向下取整，inode 数也有上限。Runtime 在安装 Landlock 写入限制时绑定实际挂载的文件系统，目标启动前丢弃挂载能力并安装原有 seccomp 规则。cgroup 的内存、CPU 和任务数限制继续独立生效，临时数据计入内存限制。需要用户命名空间和 cgroup 委派。 [配方用法](../AGENT_RUNTIME_SESSION.md#限制验证进程树的资源)、[挂载实现](../../crates/agent-process/src/verification_scratch.rs)、[启动接线](../../crates/agent-process/src/offline_command.rs)、[Linux tmpfs](https://docs.kernel.org/filesystems/tmpfs.html)

`verify.run`、宿主证明和离线交付共用这条启动路径。目标启动后，私有挂载由进程树持有。退出或超时先按既有 cgroup 路径确认进程树退出，再显式删除宿主侧的临时目录。删除失败返回恢复错误。配额进入已有 `resource_limits` 与配方身份，省略时沿用原临时目录行为。 [配方与临时目录结算](../../crates/tool-runtime/src/verification_sandbox.rs)

## 已执行验证

- Ubuntu WSL `6.6.87.2`。请求配额 1,048,577 字节，实际容量 1,048,576 字节。写入 8 个各 128 KiB 的文件并读回全部内容，第 9 个文件写入返回 `ENOSPC`。单文件上限 256 KiB，项目目录的写入也被拒绝。
- `verify.run`、宿主证明和离线验收都经过累计超限分支。失败退出后临时路径返回 `NotFound`，测试范围内没有残留验证 cgroup。另一条配方在写满后启动后代并等待，超时结束后核对后代退出、临时目录删除及子 cgroup 回收。带读取隔离和原有 Linux 离线模式均实际运行。 [配额回归](../../crates/tool-runtime/src/tools/verify.rs)
- 同一真实跨文件任务使用 16 MiB 临时目录配额，通过原生 `agent-session` 复现失败、从第 7 次决策重启并续跑原 Task、第 11 次决策完成双文件修复。独立验收 8 项通过，工具和验收回执记录新配额。模型回合由本机 HTTP 夹具驱动，外部模型请求 0 次。 [原任务与裁判](TB243_ON_DEMAND_NAVIGATION_VERIFICATION_20261113.md)
- 单独改变 `max_scratch_bytes` 后，在 ext4 上复查先前通过的回执，得到 `stale`。尝试复查 `/mnt/c` 上的较早会话时，Runtime 首先报告隔离目录对象身份变化，因此另取 ext4 会话验证回执变更。
- 双平台库测试通过，Windows 460 项，Ubuntu WSL 477 项。Ubuntu WSL 另执行 2 项需要委派的回归。两端各通过 12 项命名会话、宿主证明和依赖边界集成测试。严格 Clippy、格式及文档检查通过。

```text
cargo test --locked --offline -j 2 -p agent-process -p tool-runtime --lib
cargo test --locked --offline -j 2 -p tool-runtime --lib verification_scratch_quota_caps_multiple_files_and_cleans_up -- --ignored --nocapture
cargo test --locked --offline -j 2 -p tool-runtime --lib delegated_cgroup_applies_resource_limits_to_all_verification_paths -- --ignored --nocapture
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions -p agent-compose --test task_proof_scope -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-process -p tool-runtime --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机证据在 `C:\Users\Ye_Luo\.cache\codex-tb252-verification`。包括 `linux-final-scratch-quota.log`、`linux-delegated-compatibility.log`、`linux-receipt-quota-change.log` 和跨文件任务 `cross-file-91fhrrc0`。

## 剩余范围

配额按每次验证执行计算。宿主进程异常退出后的孤儿 cgroup 与空目录回收、Windows 对应策略和跨会话总配额仍需独立验收。`max_scratch_bytes` 衡量 tmpfs 分配的块，稀疏文件的逻辑长度受可选单文件上限约束。 [Linux tmpfs](https://docs.kernel.org/filesystems/tmpfs.html)
