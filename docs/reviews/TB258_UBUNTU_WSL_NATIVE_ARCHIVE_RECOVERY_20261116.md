# TB258 Ubuntu WSL 恢复与进程归档 Linux 原生复验

2026-11-16。复验工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。[Windows 基线与裁剪设计](TB257_PROCESS_ARCHIVE_RETIREMENT_20261116.md)

## Ubuntu WSL 恢复

- WSL 2.6.3 可响应版本查询。执行 Ubuntu `/bin/true`、终止该分发版以及关闭 WSL VM 的请求先后达到有界等待期限。用 Windows 服务控制请求停止 `WslService`，25 秒时仍为 `StopPending`，随后确认服务停止并由新进程运行。恢复后原 Ubuntu 的 `/bin/true` 退出码为 0，首个探针耗时 1,918 毫秒。[Microsoft 的 WSL 管理命令参考](https://learn.microsoft.com/windows/wsl/reference)
- 实际运行环境为 Ubuntu 24.04.4 LTS 和 `6.6.87.2-microsoft-standard-WSL2`。测试临时目录位于 `/dev/sdd` 的可写 ext4，Rust 构建缓存放在 C 盘挂载目录。

## 原生强杀与恢复

- 首轮原生运行已经核对了续清理、未结算归档和 Core 状态。等待夹具子进程退出时超时。夹具随后复用生产 `configure_process_group` 来建立 Unix 进程组，测试分别核对宿主和恢复时退出的子进程用信号 9 结束。[回归夹具](../../crates/agent-compose/tests/process_journal_rotation/archive_pruning.rs)
- 裁剪清单已提交、首段已缩减、第二段仍在磁盘时，Linux 父进程实际 `SIGKILL` 宿主并检查退出信号。重启补完第二段清理，受保护的未结算归档逐字节一致。连续两次重启均保留同一操作、effect ID、`Executing` 和 Core `RecoveryRequired`，新的任务仍被围栏阻止。恢复时按原身份回收已记录的进程组，其子进程退出信号同样为 9。
- 原生归档集成目标通过 3 项，包括上述裁剪强杀、裁剪后常规进程结算及超过 65,536 条记录的轮换强杀。另有 2 个夹具入口由测试子进程按需启动。

## Linux 占用与启动耗时

同一份 8,192 个已结算效果的测试数据，两组各启动五个新进程，计时从打开工作区到 Runtime 就绪。Linux 保留正常文件缓存。逻辑长度和实际分配量均按进程日志及裁剪清单统计，分配量以 ext4 报告的 `st_blocks × 512` 计。

| 指标 | 裁剪前 | 裁剪后 | 降幅 |
| --- | ---: | ---: | ---: |
| 逻辑长度 | 9,928,228 字节 | 829,829 字节 | 91.6% |
| ext4 实际分配字节 | 9,936,896 字节 | 843,776 字节 | 91.5% |
| 新进程启动耗时中位数 | 2,642 毫秒 | 1,489 毫秒 | 43.6% |

裁剪前样本为 2,635、2,642、2,694、2,688、2,582 毫秒。裁剪后样本为 1,530、1,489、1,474、1,511、1,489 毫秒。首次执行裁剪的启动为 2,896 毫秒。

## 复验命令

Linux 的 Workspace、Core、存储和 Runtime 四个库目标共通过 1,093 项。归档集成目标的严格 Clippy、仓库格式检查和文档门通过。验收结束后 Ubuntu `/bin/true` 仍返回 0，`WslService` 为 `Running`。

```text
cargo test --locked --offline -j 2 -p agent-compose --test process_journal_rotation -- --test-threads=1 --nocapture
cargo test --locked --offline -j 2 --lib -p agent-workspace -p agent-core -p agent-storage -p agent-runtime
cargo clippy --locked --offline -j 2 -p agent-compose --test process_journal_rotation -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

WSL 恢复日志、首轮失败记录和最终原生回归保存在 `C:\Users\Ye_Luo\.cache\codex-tb258-wsl-runtime`。关键文件包括 `recovery.log`、`service-restart.log`、`linux-native-archive.log`、`linux-native-archive-final.log`、`linux-native-libs.log` 和 `linux-native-clippy.log`。
