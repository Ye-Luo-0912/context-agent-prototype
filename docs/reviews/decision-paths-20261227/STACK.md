# 默认线程栈下的工具派发与答复复核

2026-12-27。在 [三项功能的验收](REPORT.md) 之后，GitHub 的[首次主线 CI](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/52001633576)暴露了本地没有覆盖的运行条件。该报告中的 Rust 全工作区测试使用了 `RUST_MIN_STACK=8388608`。这里针对原提交 `be7013e3` 做额外复现，修复验证不再依赖这项覆盖。

## 复现

- GitHub 的 15 个任务中 11 个通过。两端 Rust 测试都在 `e1_mcp_loop` 记录了栈溢出。另一组 Ubuntu 测试在跨进程恢复时丢失连接。桌面端联调的两个症状分别是读变更日志时返回不可用，以及收不到工具结束事件。
- 用原版 Linux 调试宿主接受 `demo: list files` 后，默认 Tokio 工作线程报栈溢出，进程以 SIGABRT 退出。仅在该子进程环境里把栈增到 8 MiB，同一提交操作成功，快照可见任务，工具结束事件已产生，变更日志可以读取。对照使用独立临时目录和本地演示模型。
- 去掉额外栈配置后，直接嵌入 Runtime 的 `coding_revision_completion` 也在 `batch_review::change_during_derivation_withholds_values_and_identifies_affected_field` 溢出。Linux 调试回溯显示结算函数在该次轮询中占约 1.13 MB，同时嵌套了 Actor 循环、上一层结算、回合推进和工具派发。第一步只移出工具推进时，宿主联调恢复了，复核触发下一次模型决策仍会溢出。以上大小只描述该调试构建。

## 改动

[操作结算](../../../crates/agent-runtime/src/actor/tools.rs)返回接下来要做的工作。RuntimeActor 在前一个结算 future 释放后继续推进、复核、处理排队输入，或直接停止。先前只推进的分支仍然只推进，要求先推进再处理输入的分支保持这个顺序。没有新增队列、后台调度和强制等待。Core 的审批、提交、恢复和用量结算仍按原有顺序执行。

[跨进程回归](../../../crates/agent-host/tests/unified_backend_e2e.rs)在启动子进程时移除继承的 `RUST_MIN_STACK`，让演示模型执行真实的 `fs.list`，核对事件流里先有工具完成记录，再确认回合完成。原有的检查点、复核、失败历史和两会话关闭检查继续执行。桌面端测试、托管 CI 的资源配置、宿主启动参数和线程栈大小均未改动。

## 默认栈验证

在临时目录用提交 `be7013e3` 的 Git 原始字节和这次改动的两个 Rust 文件重新构建。原有的共享工作树改动没有加入。沿用[上一份清单口径](REPORT.md#复现范围)，7,322 个输入文件的 SHA-256 清单摘要为 `d46a8a847a19ee88f29a3f969354b844503cb1b339ae05dddd588ef34edcdb64`。客户端和桌面项目另从同一个提交取出，测试使用 .NET SDK 10.0.301。移除了验证进程里的栈大小覆盖。Rust 为未优化构建，目标回归关闭调试符号和增量编译。

| 检查 | Windows | Ubuntu |
| --- | --- | --- |
| MCP、代码复核、跨进程宿主和守护进程 | 89 通过，5 忽略 | 89 通过，6 忽略 |
| .NET 桌面与客户端 | 152 通过，1 跳过 | 152 通过，1 跳过 |
| 本轮新增的决策、导航和交接场景 | 见前一次完整验证 | 73 条重跑，逐条结果与修复前一致 |

只有付费供应商的客户端联调被跳过。保留了原有的连接、工具完成、变更日志、恢复和拒绝检查。Linux 宿主在默认栈和显式 2 MiB 栈两个单独进程中均完成工具调用，随后仍能响应快照与变更查询。一次调试阶段的 WSL 构建中断，未计为通过。表中列的是有完整退出结果的复测。工作区格式和 Clippy 在 Ubuntu 验证通过。

### 复核命令

用当前构建生成的 `agent-host` 和同目录下的 `agent-session`。设置 `AGENT_REQUIRE_OPERATOR_TAKEOVER_TEST=1`，确保跨二进制链路实际执行。保持付费测试关闭。

```sh
unset RUST_MIN_STACK
cargo build --offline --locked -j 1 -p agent-process
cargo test --offline --locked --workspace --no-fail-fast -j 1 \
  --test e1_mcp_loop --test coding_revision_completion \
  --test host_process_variant --test unified_backend_e2e -- --test-threads 2
cargo build --offline --locked -j 1 --workspace
cargo fmt --all -- --check
cargo clippy --offline --locked --workspace --all-targets -j 1 -- -D warnings
dotnet test --no-restore --no-build clients/dotnet/Agent.Client.Tests/Agent.Client.Tests.csproj
```

桌面工程与测试程序集在运行前已经还原、编译。完整工作区结论和托管 CI 以修复提交对应的实际运行结果为准。这次改动没有重跑模型试验，也没有改变之前的得分或用量。

## 预算耗尽时保存失败现场

[第二轮主线 CI](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/52007847445) 的 .NET 联调恢复通过。Ubuntu 的 `autonomous_execution` 在 `preparation_budget_exhaustion_keeps_decision_debit_without_main_dispatch` 仍然栈溢出。本地在 `a98e17cc` 上去掉栈大小覆盖，用 `--no-fail-fast` 跑完 149 个测试程序和 18 组文档测试，失败目标只有这一组。进程异常退出，组内未完成的测试不计为通过。

[请求组装](../../../crates/agent-runtime/src/actor/model.rs)完成后，把准备失败、预算拒绝、回合中止或待复核的内容交还给同一个 Actor。它在组装函数返回后再调用原有处理路径。两次[自主预算检查](../../../crates/agent-runtime/src/actor/autonomy.rs)的位置不变。停止时传递刚才观察到的原因，不重新读取预算，也不退回已占用的决策。每个拒绝分支当场终止，未引入额外模型请求或新调度线程。

在 Ubuntu x86-64 未优化构建上，用 GDB 在 `resume_failed_turn_checkpoint` 入口读取调用栈，按相邻帧的栈指针差统计主要 Actor 帧。修复前这些帧合计 1,920,896 字节，其中 1,141,760 字节来自尚未返回的组装函数。随后在 `await_pending_checkpoint` 收到 SIGSEGV。修复后两种用量变动时点的合计均为 997,056 字节，已没有组装函数的活动帧。这个数值只用于对照该构建在这一位置的栈占用，不能推算其他构建的峰值或进程内存。

[预算回归](../../../crates/agent-runtime/tests/autonomous_execution.rs)让可信用量来源分别在模型前维护和上下文准备完成时更新。维护期间用量达到上限后，运行时仍可能组装上下文。初版新增断言错误地要求此时没有 `ContextPrepared`，Windows 复现了这个断言错误。修正后核对的是对应事件发生在停止之前，同一回合仅停止一次、以不可重试的 `RunBudget` 结束、没有主模型派发，检查点保留一次决策扣减和开放任务，传输层仍有一笔用量未知的预留。

```sh
unset RUST_MIN_STACK
cargo test --offline --locked --workspace -j 1 --test autonomous_execution -- --test-threads 2
```

以 `a98e17cc` 加上这次三个 Rust 文件的变动单独构建。沿用上面的 7,322 文件口径，清单 SHA-256 为 `cece0e2e29238482eeb7d4d11cd13f80840d3a31f1323617178ab2d9d2ad74b9`。未设置 `RUST_MIN_STACK`，关闭调试符号和增量编译。在上述四组之外加上自主执行测试，Windows 合计 146 通过、5 忽略，Ubuntu 合计 146 通过、6 忽略。两端 .NET 各 152 通过，跳过一项付费实模测试。Ubuntu 上的 73 条本地对照结果与原记录逐条一致，格式和全目标 Clippy 检查通过。此次修正未追加模型调用。

## 两个平台的 Rust 工作区覆盖

[预算修复版的托管验证](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/52011740216)使用 `7caa490f`。Ubuntu 两组分别通过 1,677 和 3,157 项，共 4,834 项通过、33 项忽略，与本地去掉栈大小覆盖的全工作区结果相同。本地用 `cargo test --offline --locked --workspace --no-fail-fast -j 2 -- --test-threads 2` 跑完 149 个测试程序和 18 组文档测试。统计只计各程序的顶层汇总，排除内部筛选子进程的重复结果。

[Windows 原单组](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/52011740216/job/160822982400)在约 45 分钟时取消，日志时间与任务上限一致。已结束的 144 个程序共 3,537 项通过、零失败、26 项忽略，包含已修复的三个栈溢出用例。`context-simple` 尚未给出汇总，整个 Windows 任务不能算通过。

[CI 矩阵](../../../.github/workflows/ci.yml)让两平台共用原有两份包清单。每个平台分别跑 8 个包和 12 个包，保留单任务 45 分钟、`-j 2` 和 `--test-threads 2`。Windows 两组继续使用指定的 Node 和 Python。第二组显式构建跨包测试所需的 `agent-process`。[覆盖检查](../../../scripts/ci_shard_consistency.py)核对两平台、分组、包选择和 Cargo 工作区成员。[回归](../../../scripts/tests/test_ci_shard_consistency.py)包含漏包、重复包、未知包、缺平台、单独排除一组和无效选择器。当前 20 个包没有豁免。

```sh
python -B scripts/ci_shard_consistency.py
python -B -m unittest discover -s scripts/tests -p test_ci_shard_consistency.py
```
