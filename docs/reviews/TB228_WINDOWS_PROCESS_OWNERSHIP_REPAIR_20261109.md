# TB228：Windows 进程启动归属与整树退出确认修复（2026-11-09）

本片承接用户“继续”，修复 [TB227](TB227_WINDOWS_CLEANUP_FOLLOWUP_AUDIT_20261109.md) 的 F1/P1、F2/P2，并核对直接调用方。**两项已完成生产接线及对应行为验证。** Windows/Linux 四个受影响包最终完整目标分别通过 600/607 项；双端原生 operator_session 各 13 项通过。真实供应商模型调用 0。

原 TB226 的 Windows 原生树助手 **2 秒预算不变**；session 退出/输出的 1 秒界限、Supervisor 原 5 秒 reap 阶段保持。本次确认复用调用方的绝对期限，不为整树观察追加一个等待阶段。未提交、合并、创建 release/tag 或改写旧冻结证据。

## 用户可观察的行为

1. Windows `process.session start` 必须先建立 Job，再经共享“挂起创建 → 必需关联 → 确认恢复”入口启动。关联失败时拒绝启动，并确认从未执行的子进程已退出；不再先运行再尝试加入 Job，也不在 Job 不可用时降级为不受管会话。
2. 无 Job 的兼容 Supervisor 在根先退出、缺少完整树回执时返回 `Unconfirmed`，保留 PID 和精确根句柄。根的 wait 成功不再单独产生 `ExitConfirmed`。
3. 有 Job 的正常路径需要同时满足成员句柄已退出、Job 活动计数为零、成员代际计数未改变。session 的自然退出、重复启动检查、stop 和模块关闭沿用这份事实；未确认的 stop/drain 保留原会话槽与 owner，不写完成退出回执。
4. Windows MCP stdio 也在 wrapper 运行前建立外层 lifetime Job，交由 Supervisor 持有。wrapper 原有内层 Job 保持；原生命令 `CommandChild` 同步消费完整回执。Core 审批、effect 身份、恢复和完成权威未转移到资源 API。

## 实现与相邻审查

- `agent-process/src/host.rs:1561`：公开 Windows `ProcessJob` lifetime 工厂与共享启动方法；仅设置生命周期归属，不把它冒充进程数量、内存或优先级配额。
- `agent-process/src/job_cleanup.rs:58`、`:135`、`:161`：清理请求前有界枚举成员、校验确属当前 Job、持有成员对象句柄；观察 Job 的 `TotalProcesses` 代际及每个句柄的退出状态。列表最多 4096 个成员 ID；超过上限、枚举期间发生新增、身份/查询/等待失败或超时均保持未知，同时仍尝试终止 Job。关闭后的资源拒绝新 spawn/assign。
- `agent-process/src/supervisor.rs:181`：构造时复制精确根对象句柄；无 Job 分支保留原生树清理结果，成功回执不被重复调用抹去；有 Job 分支在原等待阶段剩余时间内确认全组。`lifecycle.rs` 只扩大内部类型化信号函数的可见性，没有放宽身份检查。
- `agent-capability-process/src/mcp.rs:863`：在任何 `try_wait` 前捕获 PID、Job 和 Supervisor ownership；正常及早退路径消费清理事实。
- `tool-runtime/src/tools/session.rs:970`、`:1473`、`:1665`、`:1757`：启动、停止、退出观察及模块 drain 接线；未确认清理不移除注册项，后续真实观察可继续收尾。
- `agent-process/src/command_child.rs`：信号与句柄/整组观察使用同一清理期限，避免原生命令包装器继续仅用活动计数确认退出。

相邻审查中，最初只检查 Job 计数的实现被真实进程反例否定：`owned_job_reap_confirms_descendants_after_the_root_exits` 得到成功回执后，后代仍为 Running，持有句柄的零等待返回 `WAIT_TIMEOUT=258`。三份失败记录 `supervisor-windows*.json/.stdout.log/.stderr.log` 保留；最终增加成员句柄和代际核对后通过。此处为本机实际观察，不把它外推为所有 Windows 版本的时序统计。

Job 关联及列表语义另与微软原始文档核对：[Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)、[Job process ID list](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_process_id_list)、[TerminateJobObject](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-terminatejobobject)。API 返回成功与本片持有句柄的退出观察分别记账。

## 行为验证

`agent-process/tests/windows_supervisor.rs` 新增 5 项真实资源 API 用例：无 Job 根先退出仍未知且保留 owner；活根原生清理可确认且回执幂等；有 Job 根先退出仍清理并确认后代；到期不追加预算并拒绝复用关闭资源；原生命令也等待同一份成员退出回执。子孙均为自有 fixture，按创建身份与所持句柄清理。

session 新增关联失败前零执行、最早派生后代在同一 Job、根退出后 poll 的退出回执、宿主直接 `exit` 而不运行 Rust 析构、shutdown drain 未确认后保留同槽并继续收尾等验证。既有 unconfirmed stop 回归加强为检查 owner 保留、WAL 仍歧义、重试取得真实回执后才完成。失败关联 seam 在独立子测试进程内启用，不污染并发测试环境。

F1 的旧版证据原为静态路径推导，本片没有补造旧版逃逸次数。F2 的旧版资源 API 红证据仍在 TB226/TB227；新版同类操作返回未知，后代由测试独立清理。修后实际成功用例不能替代真实模型任务质量或供应商费用结论。

最终四包命令（按顶层 Cargo 用例记账，排除子进程夹具的重复摘要，平台分别列出）：

```text
cargo test --offline -p agent-process -p tool-runtime -p agent-capability-process -p agent-conformance -j 2 -- --test-threads=2
```

Linux 经 WSL Ubuntu 执行，增加 `AGENT_PYTHON=/usr/bin/python3` 和 `--target-dir target/tb202-linux`；完整 argv、返回码及 stdout/stderr 在对应 JSON/log 中。

| 最终完整目标 | Windows | Linux |
|---|---:|---:|
| agent-process | 100 | 107 |
| tool-runtime | 405 | 405 |
| agent-capability-process | 60 | 60 |
| agent-conformance | 35 | 35 |
| 合计通过 | **600** | **607** |

汇总与 stderr 的 29 个顶层执行目标逐一核对；每平台 stdout 中另外 9 条带非零 filtered 的子进程 fixture 摘要不重复计入。双端各 1 个按设计忽略的内部 fixture，没有把忽略项计入通过数。Windows 最终完整命令记录 `verified-windows.json`，Linux 为 `final-linux-verified.json`，均 exit 0。测试线程数为 2；测试内部显式四并发和异步竞态保持，并未串行化这些反例。

其他实际命令：

| 命令/验证 | 结果 |
|---|---|
| `cargo test --offline -p agent-tui --test operator_session -j 2 -- --test-threads=2`，Linux 加同一 target-dir | 双端各 **13 通过**；同 Task 取消/检查点恢复、已用预算不退款、132 决策故障继续、写入拒绝及可信完成规则保持 |
| `cargo test --offline -p agent-process --test windows_tree_cleanup -j 2 -- --test-threads=2 --nocapture` | 4 通过；最终四路耗时 **381/381/243/231 ms**，原 2 秒助手预算未变 |
| `cargo clippy --offline --workspace --all-targets -j 2 -- -D warnings` | Windows 通过 |
| Linux `cargo clippy --offline -p agent-process -p tool-runtime -p agent-capability-process -p agent-conformance -p agent-tui --all-targets --target-dir target/tb202-linux -j 2 -- -D warnings` | 通过 |
| `cargo fmt --all -- --check` | 通过 |

文档及 selected diff 检查记录见本片收尾的 `docs.json`、`diff.json`。这不是一次全仓测试或远端 CI；上述本地完整目标和严格静态检查分别成立。

## 真实失败记录与夹具修正

- Windows 最初 session 回归 40 通过/1 失败：旧断言要求根退出后 inherited writer 继续存活，和新整树收尾冲突。调整后分别核对 Windows Job 结束、Linux drain 有界且不能给活组写退出 ACK。
- Linux 首次四包命令 exit 101：工具库 398 通过/2 失败/1 忽略。Python 夹具试图 `setpgid` 脱组，被现行 managed-group 约束拒绝；另一个 session 夹具在活后代存在时期待公开 poll 成功。修正夹具使其保留组归属，独立清理由身份核对后的 pidfd 发信号并等待退出；没有移除生产约束或扩大时限。
- Windows 后续完整命令中，`session_origin_distinguishes_finished_work_from_a_running_service` 把“收到输出”误当成 wait 已等到退出。仍在原 2 秒总观察预算内继续按 typed status 观察，其他 provenance/成功断言保持。
- Linux `final-affected-linux` 曾在 `brokered_network_requests_are_refused_by_default` 的 stop 得到一次 `RecoveryRequired`。同并发数的完整 capability_process 目标随后 26/26 通过，最终四包完整重跑 607 项通过。**该次未确认的根因尚未定位，不能用复跑通过宣称已修复。** 原失败和完整复验均保留，未把 unknown 强行改为成功。
- 两次严格 Clippy 的样式拒绝也保留；修正 bool match 与测试错误提取后，最终严格命令通过。

## 范围与证据边界

完整读取并检查两个新增文件 `job_cleanup.rs`、`windows_supervisor.rs`；对其余大文件读取选定函数、直接调用方及必要回归，未逐行审完全部 Runtime/Core/客户端。`review-coverage.json` 列出范围；整份源副本只证明版本，不证明完整审查。

共享分支仍为 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本片 11 个源码文件的前后版本、SHA、增量 patch 及逐字节回放校验在 `target/tb228-windows-ownership-repair/`。没有覆盖、重置、暂存或提交其他共享改动；CURRENT/NEXT 仅前置本片事实。原 TB226/TB227 与所有既有 paid/unknown 记录保持。

无 Job 且活根已丢失的兼容调用不会凭空获得所有旧后代的清理能力；它现在诚实保留未知与 owner。4096 成员观察上限及变化/故障时的保守拒绝属于实现边界，未做该上限的规模压力验收。没有执行真实供应商、GUI、断电或远端 CI，也没有据此宣称全仓审完、真实任务质量通过或费用下降。
