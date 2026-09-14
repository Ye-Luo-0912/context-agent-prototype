# 后端功能流程验证（2026-09-14）

## 结果与范围

用户要求先跑通流程、测试并验证功能。本轮在 Windows 对源码 `51e053ab02504df98068f9ee28f8ed6e4a5a6daa` 实际执行既有测试，初始工作树干净。7 个 crate 共 **1,564 passed、0 failed、7 ignored**，主命令退出码 0。没有修改生产代码或测试断言，没有把失败用例移为 ignored。

这些是本机脚本化模型、真实工作区/子进程/服务/本地 HTTP 的功能验证，不是远端 CI、真实供应商任务质量或费用对照。本次未执行 Linux 的 cfg(unix) 分支或 .NET 客户端套件。

## 实际命令

工具链：rustc 1.97.1、cargo 1.97.1。

```powershell
cargo test -j 2 -p agent-host -p agent-compose -p agent-runtime -p context-simple -p agent-context-service -p tool-runtime -p agent-capability-process -- --test-threads 2
cargo build -p agent-process
cargo test -j 2 -p agent-capability-process -- --test-threads 2
python scripts/doc_consistency.py
cargo fmt --all -- --check
git diff --check
```

主测试 [完整日志](tests.log)；辅助进程 [构建日志](fixtures.log)；重建后的 [复验日志](fixtures-recheck.log)；日志仅统一为 UTF-8/LF 换行并移除末尾多余空行；机器可读计数、保存日志及原始捕获的哈希见 [summary.json](summary.json)。

`agent-process` 的跨 crate mock_host 辅助程序在显式构建后哈希发生变化，因此没有只依赖第一次测试：随后重跑 agent-capability-process，**54 passed、0 failed、0 ignored**，退出码 0。这是重复复验，不加进 1,564 个主测试计数。

## 模块结果

| 模块 | 通过 | ignored |
|---|---:|---:|
| agent-host | 23 | 0 |
| agent-compose | 61 | 6 |
| agent-runtime | 722 | 0 |
| context-simple | 398 | 0 |
| agent-context-service | 28 | 0 |
| tool-runtime | 278 | 1 |
| agent-capability-process | 54 | 0 |
| 合计 | 1564 | 7 |

## 实际流程与关键断言

- Host：`named_pipe_long_flow_controls_close_the_loop` 通过；正式公共协议涵盖提交、任务内纠正、错误任务拒绝、挂起、激活、继续、checkpoint 和 restore。Host 恢复测试验证 latest 恢复、损坏最新记录回退和无可验证记录时拒绝恢复。
- Compose：`save_restart_resume_writes_exactly_once` 通过，实际写文件并在新 composition 恢复；`crash_resume` 4 项通过，以真实子进程的硬退出验证 effect 应用/准备、撕裂 checkpoint、提交屏障前的恢复边界；`proof_supervision` 验证杀掉宿主后其验证进程树退出且不产生完成回执。
- Runtime：turn 143 项、actor 93 项通过，涵盖真实动态引擎 ingest 取消与停止、恢复原始指令、单次输入入账、checkpoint 与完成提交安全点；instance 31 项覆盖跨状态面的恢复和关闭。
- Context：B2 的未读引用延期 GC、pending owner 经 reconcile 保留、未读页不返回完整零命中 3 项均通过。10,000 回合 working-set/episode 场景通过；这不证明任意历史规模的总元数据内存有界。
- 服务：`a_service_restart_over_one_store_keeps_the_sharded_checkpoints_cards` 通过；测试由 agent-context-service package 构建并运行实际服务二进制，验证同一存储上的重启恢复。
- 工具与 MCP：会话真实退出与输出排空、`n09_pre_exit_burst_survives_the_rearmed_grace`、`n09_tail_ordering_guard` 通过；MCP 第二页发现、重复 cursor/第二页失败拒绝，以及 config→discover→load→invoke→有界结果→shutdown 通过。
- Provider wire：`cache_routing_wire_acceptance` 3 项通过，走 Compose→Runtime→Provider→本地 HTTP 捕获，验证 task/lane 路由键、主调用与维护调用、断点形状、空稳定集合策略边界和未确认端点字段剥除。

## 未执行项与审阅边界

6 个 live-provider 用例保留既有 ignored（5 个缓存实验＋1 个三任务真实模型 walkthrough）；本轮选择确定性功能验证，没有启用它们。另 1 个 ignored 是 `bounded_probe_child_fixture`，其用途是被父测试按需启动，不能算独立业务测试通过。

本轮没有做全部源码逐行审查：为选择验证范围局部读取了 Host、product/crash flow、ingest cancellation、长期上下文测试和服务入口；功能结论依赖上述实际执行的测试断言。所有测试通过也不等于真实模型端到端任务质量已验证。
