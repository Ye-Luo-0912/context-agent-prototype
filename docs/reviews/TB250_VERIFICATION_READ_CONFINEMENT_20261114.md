# TB250 验证配方的文件读取隔离

2026-11-14。基于共享工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮检查了配方到 `verify.run`、宿主证明刷新及独立验收的生产调用链，以及 Landlock 规则安装和子进程生命周期。

## 实现

新增操作员配方模式 `linux_offline_read_confined`。它在已有离线写入和 socket 限制上叠加 Landlock 文件读取、目录打开和程序执行规则。当前项目、每次运行的临时目录、已解析的启动程序和固定的系统工具链路径在范围内。外部依赖和裁判数据由 `sandbox_read_roots` 声明。三个入口共用规则安装，独立验收将项目根绑定到交付重建目录。任何允许路径覆盖 Runtime 状态目录时拒绝启动。既有 `host` 和 `linux_offline` 配方沿用原行为。 [配方配置](../AGENT_RUNTIME_SESSION.md#限制验证进程可读取的文件)、[规则安装](../../crates/agent-process/src/offline_command.rs)、[Linux Landlock](https://docs.kernel.org/userspace-api/landlock.html)

允许路径解析为规范路径后使用 `openat2` 打开，安装时拒绝路径分量被替换为符号链接。子进程执行目标程序时关闭规则描述符，父进程持有路径句柄至进程树退出。配置参与 Runtime 验证身份和离线验收配方摘要，规范路径目标变化也改变 Runtime 的验证身份。 [路径规则](../../crates/agent-process/src/landlock.rs)、[进程生命周期](../../crates/agent-process/src/command_child.rs)、[验证身份](../../crates/tool-runtime/src/verification.rs)、[openat2](https://man7.org/linux/man-pages/man2/openat2.2.html)

## 验证结果

- Ubuntu WSL 三条入口的回归验证项目和单独声明文件可读、临时目录可读写。未声明的兄弟文件、Runtime 状态、外部目录枚举和项目内指向外部的符号链接均被拒绝，子进程继承同样的范围。覆盖状态目录的规则和内嵌状态目录均在启动前报错。写入、网络和后代退出回归通过。 [定向回归](../../crates/tool-runtime/src/tools/verify.rs)
- 用真实仓库的同一跨文件任务复测。WSL 在 `/mnt/c` 上最初出现已声明裁判文件的 `EACCES`。独立的 Landlock 探针确认，在此 DrvFS 环境里关闭最后一个路径句柄后，规则未能匹配；父进程保留句柄时 `exec` 后正常读取。调整生命周期后，WSL 从第 7 次决策按原 Task 重启续跑，第 11 次决策完成双文件修复，8 项独立检查通过。修改 `sandbox_read_roots` 后，既有验收回执返回 `stale`。 [原任务与裁判](TB243_ON_DEMAND_NAVIGATION_VERIFICATION_20261113.md)
- Windows 原生入口拒绝 Linux 读取限制配置，现有 `host` 模式完成相同任务。两平台使用本机 HTTP 夹具驱动模型回合，外部模型请求为 0。
- 两平台的定向验证、命名会话、宿主证明、依赖边界和严格 Clippy 均通过。Ubuntu WSL 最终库测试 476 项通过，Windows 的两个库测试共 459 项通过，两边各沿用 1 项忽略标记。仓库格式和文档检查通过。

```text
cargo test --locked --offline -j 2 -p agent-process -p tool-runtime --lib
cargo test --locked --offline -j 2 -p tool-runtime --lib tools::verify::tests::
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions
cargo test --locked --offline -j 2 -p agent-compose --test task_proof_scope -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-process -p tool-runtime --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机证据位于 `C:\Users\Ye_Luo\.cache\codex-tb250-verification`。WSL 通过记录在 `cross-file-1mzi0g6n`，首次失败在 `cross-file-skcf_69y`，Windows 通过记录在 `cross-file-u_cioyz6`。另有 `linux-receipt-policy-change.log` 与 `windows-profile-refusal.log`。

## 剩余边界

读取限制覆盖文件内容和目录枚举。路径元数据仍可能可见，已经允许的文件对象也可能通过硬链接有多个名字。外部依赖的内容及工具链版本仍需由验收配方绑定。后续权限切片可补资源总量及 Windows 读取、写入和网络策略。
