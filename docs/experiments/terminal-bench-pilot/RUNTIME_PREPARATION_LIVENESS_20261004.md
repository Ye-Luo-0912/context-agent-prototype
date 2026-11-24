# Runtime 准备阶段停滞与退出取证修复

2026-10-04，用户在 TB69 失败归因后要求继续。本片针对已经定位的执行等待、panic 完成通知、单文件 schema 接线和退出采集边界完成零供应商修复及下列跨平台验证。不是重跑 TB69，也没有人工修复它的数据库迁移候选。

## 证据范围

TB69 的最后原事件为 BeforeModel ContextMaintained，随后无模型/工具在飞而约五小时未推进。历史现场没有独立 Native stderr，不能从本次离线反例倒推它当时必然卡在哪一行。原 reward0、1/18 断言通过、末 checkpoint 未保存、attempt72 未知预约和 private capture FAILED 全部保持。

本片的有效 Runtime RED 使用真实 Runtime/Core、SimpleContextEngine、fs.read/process.run 和受控 ResourceVersionOracle：版本查询不返回时，旧 Actor 内联 await 连 status 都无法响应；维护/物化依赖 panic 时，旧 spawned task 丢失 completion，回合一直占用操作。修复后这三条最初反例全部通过。初版 fixture 因 process.run 未显式加载而没走到 oracle，不计为有效 RED。

## 生产行为

- 哈希复核使用既有 Actor operation 通道中的内部 Revalidate 阶段，不创建另一个调度权威。在 ExecutionState 克隆上最多等待整个八文件批次五秒；通过原 operation/turn/generation 检查才回写。超时或 panic 保留原 NeedsRevalidation，并输出诊断，不能将未知当 Fresh 或 Missing。取消 abort/join，未确认清理则保持恢复围栏；纯读取不虚构供应商调用或成本。
- 维护和 materialize 的 panic 变成明确失败完成。维护回滚使用原完整 checkpoint；回滚错误、pending 或 panic 均不能占住 Actor 或生成成功取消 ACK。必要的未知维护用量保留。materialize 是非消费 preview，另设本地三十秒准备时限；不改变供应商生成时限或自动重试。
- Headless 初末状态查询最多五秒、取消回复最多十秒；记录 cancellation_requested、真实 Actor cancellation_ack、cancellation_error 和 task_snapshot_error。控制失败也输出 session_end，并标明 event_drain_complete=false 和未保存 checkpoint。普通 final 和取消 ACK 都不等于持久 Task 完成。
- Runtime-owned shutdown 最多三十秒，错误出口的 Tokio executor 收尾最多五秒。它们只是退出边界，不证明未确认的 I/O/进程资源已经清理，也不生成 Core 恢复许可。独立子进程用真实永久阻塞工作验证失败出口，交互终端 guard 先恢复。
- relay 同时识别 Native 线名 edit_patch 与兼容原名 edit.patch，再应用单文件请求 schema。Rust 实际名称编码和 Responses builder 与 Python 本地 HTTP 回归共用夹具，避免测试绕过名称转换。该限制不代替 Core 权限，也没有证明供应商或模型遵守 strict schema。
- 私有采集启用时，命令 wrapper 持续排空 stdout/stderr，分别留存 256 KiB prefix/tail，总共最多 1 MiB；记录实际字节数及截断。子进程退出、输出流结束并 fsync 后才产生独占诊断退出标记。adapter 最多只读等标记六十五秒，覆盖 Native 已有六十秒收尾界限及五秒交接余量，不增加模型预算或发 stop/kill/retry。复制后复核完整有界文件清单；源晚写/无退出标记/复制失败仍 FAILED，原异常传播，不覆盖既有私有证据，不授权恢复。

## 验证记录

已执行的定向验证：

- `cargo test -p agent-tui --bin agent-tui`：115 passed。包括拒绝 admission 的类型化终态、取消 ACK 与请求分离，以及真实阻塞工作子进程退出。初版取消 fixture 错把 ACK 当成任意 ModelTransport future 已 join；已按现有取消 token/代次围栏契约纠正，不算产品回归。
- `cargo test -p agent-tui --test real_binary_startup --test transport_checkpoint --test inflight_resume`：8+1+1 passed，覆盖实际 Native 启动、未写入普通 final 的 checkpoint、失败传输保全及首次调用期间进程死亡后的原 Task/指令。
- `cargo test -p provider-openai --lib`：181 passed，含真实 Native 名称转换 fixture。
- `python -B -m unittest scripts.tests.test_terminal_bench_relay`：34 passed。两个新反例在修复前分别为 maxItems 仍16与畸形 schema 未拒绝，修复后通过。
- `python -B -m unittest scripts.tests.test_terminal_bench_artifact_capture scripts.tests.test_terminal_bench_pilot scripts.tests.test_terminal_bench_feedback_loop scripts.tests.test_terminal_bench_autonomous_e2e -q`：Windows84运行、7 skip；WSL84通过。最终65秒常量版 capture 单组再验证：Windows17运行、5 skip，WSL17通过。

采集两条有效 RED→GREEN 分别是真实子进程被取消 exec 等待后的 exit-tail，以及已复制 events 在复制后续文件期间再次变化。另覆盖持续 writer 超过宽限仍失败、失败 manifest 不被晚退出改写、超过留存上限仍排空输出、SDK 只脱敏普通日志而不改私有原始副本。

最终源码验证：

- Windows `cargo test -p agent-runtime`：exit0，14个 harness 结果段共823通过、1忽略，新增准备阶段10例、stale-generation单测与原pressure3例通过。最终日志 `target/runtime-preparation-windows-20261004-runtime-final-green.log`；该日志 SHA `8761bc52ecaa3b8ab5012211a36db348356104830fd243693a94ba111085b598`。
- Linux `cargo test --offline -j 2 -p agent-runtime --test runtime_preparation_liveness --test context_pressure_gc`：10+3通过，包括实际30秒preview deadline。新 target 位于 WSL `/home/ye_luo/.cache/context-agent/runtime-preparation-20261004`，日志 `target/runtime-preparation-linux-20261004-tests-final.log`。
- Linux `cargo test --offline -j 2 -p agent-tui --bin agent-tui --test real_binary_startup --test transport_checkpoint --test inflight_resume`：115+8+1+1通过；日志 `target/runtime-preparation-linux-20261004-cli-tests.log`。WSL直接exec首条因PATH不含cargo未启动测试，后改用已存在的绝对cargo路径和明确PATH；保留初始失败日志，不当作代码测试失败或通过。
- Windows `cargo clippy -p agent-runtime --all-targets -- -D warnings`、`cargo clippy -p agent-tui -p provider-openai --all-targets --offline -- -D warnings` 均exit0。对应日志 `target/runtime-preparation-windows-20261004-runtime-clippy.log` 与 `target/runtime-preparation-windows-20261004-cli-provider-clippy.log`。
- `cargo fmt --all -- --check`、`git diff --check` 通过；后者只提示既有relay CRLF换行警告。`python -B scripts/doc_consistency.py` 通过（13份live文档的结构、链接及工具链检查）。

`runtime-tests.log` 是加入preview时限前的完整通过记录；`runtime-final-tests.log` 保留新增fixture参数签名遗漏的编译失败。已修正，最后验收以 `runtime-final-green.log` 和Linux最终日志为准。以上是本地受影响模块验证，不称整仓全套或远端CI通过。

## 限制与旧证据

这里修复的是可复现的执行与采集边界；没有证明 TB69 的唯一现场根因，也没有证明模型已能完成在线迁移。重复已可见读取和业务切换验证不足仍是质量问题，本片未调整 GC 阈值、改写题目应用或注入答案。TaskWorkspaceBinding 的原 opt-in 边界不变。panic兜底限定于本片的准备/恢复路径，不宣称全部Model、Tool、idle-GC任务免疫panic；Tokio timeout不能强制抢占不让出executor的同步代码。退出标记与文件清单复核不是文件系统原子快照或副作用全部静止证明。

只读核对 TB69 最终十二份原始证据 SHA 全部匹配既有报告；其 Markdown SHA 保持 `f3bc90c470442fd164df123de94c91a4d25ed794129911175ca1a25e0539e017`。旧报告、账本、checkpoint、未知预约与旧取证资源不修改。没有供应商生成、付费窗口、自动恢复、暂存、提交或远端 CI。

机器可读回执：[RUNTIME_PREPARATION_LIVENESS_20261004.json](RUNTIME_PREPARATION_LIVENESS_20261004.json)。
