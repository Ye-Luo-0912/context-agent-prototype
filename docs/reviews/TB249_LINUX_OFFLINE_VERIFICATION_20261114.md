# TB249 Linux 离线验证配方

2026-11-14。工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮读取了配方定义、工具调用、宿主证明、离线验收和进程组管理的相关路径。普通配方原有的工作目录与进程组归属没有约束文件写入及联网。实测 Ubuntu WSL `6.6.87.2` 提供 Landlock ABI 3，文件截断有内核控制，Landlock 的 TCP 控制需要 ABI 4。 [Linux Landlock ABI](https://docs.kernel.org/userspace-api/landlock.html)

## 实现

- 操作员在配方设置 `sandbox: linux_offline`。`verify.run`、宿主刷新证明和离线交付验收共用配置。模型只选配方 ID，Core 仍决定工具审批并绑定原 effect。默认 `host` 序列化保持原格式。配置改变参与精确证明、等价类和离线验收摘要。 [配置](../AGENT_RUNTIME_SESSION.md#linux-离线验证配方)、[配方身份](../../crates/tool-runtime/src/verification.rs)
- x86_64 或 aarch64 Linux 上，使用已有 Landlock 和 seccomp 代码限制常规文件写入、截断及 socket 创建。匿名 Unix 流式 socket pair 仍可用于本地 IPC。子进程环境默认清理，已解析的解释器和配方变量继续可用，构建与临时输出指向本次独立目录。原生进程组确认退出后才清理该目录。配置无法安装时拒绝启动配方。 [Linux 启动](../../crates/agent-process/src/offline_command.rs)、[Runtime 启动与结算](../../crates/tool-runtime/src/verification_sandbox.rs)、[seccomp](https://docs.kernel.org/userspace-api/seccomp_filter.html)
- 离线配方的退出观察、捕获与进程清理接口集中在原有执行路径。普通配方的输出与退出格式保持兼容。加入的未知字段拒绝曾使既有直接调用回归失败，已恢复原行为。模型参数即使携带额外的 `argv` 或 `sandbox` 也不能改变宿主配方。 [子进程适配](../../crates/tool-runtime/src/tools/process/child.rs)、[回归](../../crates/tool-runtime/src/tools/verify.rs)

## 已执行验证

- WSL 下三个入口运行同一个 Python 探针。允许读取源码、写入临时目录和匿名 Unix 流式 IPC。源码截断、同级文件写入、创建 TCP、UDP、Unix socket 及 Unix 数据报 socket pair 被拒绝。后代继承限制。单独回归确认取消时后代已退出，验证 FD 4096 及以上也不跨 exec 继承。Windows 的原生 `--check-settings` 拒绝离线配置，返回 1，目标未启动。
- 用 TB243 的仓库源码、失败测试与独立裁判重新跑了跨文件任务。WSL 使用 `linux_offline`，Windows 使用 `host`。两端首轮重现 `TypeError` 并持久化失败日志，第 7 次决策保存原任务后退出。新进程读回日志并保持截止时间和预算所有者。第 11 次决策完成双文件修复和项目验证，离线交付的 8 项独立测试通过。WSL 的失败复现、修复后复验和独立验收回执均确认选用 `linux_offline`。模型回合由本机 HTTP 夹具驱动，外部供应商请求为 0。 [原任务与裁判](TB243_ON_DEMAND_NAVIGATION_VERIFICATION_20261113.md)
- `agent-process`、`tool-runtime` 库测试通过 Windows 459 项和 Ubuntu WSL 475 项，各有 1 项沿用既有忽略标记。命名会话、宿主验证范围和依赖边界两端各 12 项通过。平台集成目标分别通过 Windows 11 项、Ubuntu WSL 13 项。Ubuntu WSL 的旧 Landlock 测试按既有探针跳过了高版本 ABI 的子场景。双平台严格 Clippy、格式与文档检查通过。

```text
cargo test --locked --offline -j 2 -p agent-process -p tool-runtime --lib
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions
cargo test --locked --offline -j 2 -p agent-compose --test task_proof_scope -p agent-conformance --test dependency_boundaries
cargo test --locked --offline -j 2 -p agent-process --test integrity --test sandbox
cargo test --locked --offline -j 2 -p agent-process --test landlock --test linux_group_containment --test sandbox
cargo clippy --locked --offline -j 2 -p agent-process -p tool-runtime --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机证据位于 `C:\Users\Ye_Luo\.cache\codex-tb249-verification`。Windows 任务证据在 `cross-file-g8sf0iqh`，WSL 在 `cross-file-n37ck639`，含失败日志、分进程事件、验收回执和交付。Windows 配置拒绝证据在 `windows-profile-qvfja5u3`。

## 剩余范围

本轮实测平台为 x86_64 WSL 与 Windows。Linux 模式按配方启用，允许同用户读取宿主文件，普通进程权限仍随现有平台入口，资源总量和 Windows 文件、网络隔离仍需独立实现。恢复对账继续按原任务、供应商用量回执与有限次授权分别验收。
