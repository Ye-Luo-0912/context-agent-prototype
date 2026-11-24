# Windows session 清理路径修复与工具库收尾

用户“继续”本轮聚焦此前 Windows 工具库未全绿的停止/回收验证。已确认并修复 session 的双重清理路径；没有修改 Core 权限、effect 身份、清理确认要求或原2秒并发停止回归阈值。没有新付费窗口。

## 根因与证据

`ProcessSession` 和启动失败的 `SpawnedChildGuard` 在持有已分配的 `KILL_ON_JOB_CLOSE` Job Object 时，原先先关闭该 Job，再无条件调用基于 PID 的 `kill_process_tree`。后者在 Windows 会启动系统 `taskkill.exe`，辅助进程本身允许等待2秒。容器已经拥有并终止整棵树，额外的外部辅助调用仍占用同步清理路径，使原2秒停止回归存在不必要的耗时窗口。

新增真实 Windows 回归确认宿主确实持有 assigned Job，验证停止后的真实进程退出，并记录 PID 后备清理是否被调用。原实现调用后备清理1次，测试失败；修后0次，测试通过。对应单次测试样本（包含启动/停止）从1.36秒到0.06秒，不将此样本外推为稳定延迟分位数、业务质量或供应商成本结论。

此前两条进程用例在本轮修前双线程小组连续3次均通过，说明简单重复小组不足以稳定复现此前整组失败。本轮确定性复现的是上述冗余后备调用，未通过放宽计时或删减原断言得到通过。

## 实现与保持的边界

- 对 Windows 已持有的 assigned Job，关闭该宿主拥有的容器，不再进入第二次 PID 树清理。启动失败的 abandon、正常 stop 和 shutdown drain 共用该分支。
- 没有 Job 所有权时，继续原 PID 后备清理；Unix 仍走原进程组路径。新增回归实际移走本地 Job 所有权并保持夹具存活，确认后备调用发生且最终 start effect 为 `CompletedValue`。
- 关闭 Job 不是完成确认。仍然等待真实 child exit，持久化退出事实，收取未读输出并封存 artifact。旧“未确认 reap 必须 RecoveryRequired/保留 Ambiguous”、停止不等于自然业务完成、后代进程退出等断言均保持。
- 回收实现、创建身份核验和保留未确认台账的规则不改。`supervision` 仅增加测试诊断：失败时输出完整 outcome、经过时间、当前 OS 状态，以及 unconfirmed 原因；生产匹配/清理语义不变。

## 验证

7项定向回归通过：拥有 Job 的停止、无 Job 的后备分支、并发 stop、退出未确认、不把 start 当未执行、未读取输出封存、批量关闭后代树。完整工具库还覆盖启动取消、artifact 失败后的 abandon、session 起止生命周期与权限/参数边界。

Windows 完整工具库按原 `--test-threads=2` 执行：**364 passed、0 failed、1 ignored**，两条此前失败用例均通过；Linux 完整工具库同为 **364 passed、0 failed、1 ignored**。忽略项为既有项，未新增忽略。

双平台 Native 组各18项通过。Actor/Turn、Compose、conformance、六包 all-targets Clippy（-D warnings）、workspace all-targets check，以及共享工作树 fmt 与文档结构检查的最终命令和结果保存在[结构化验收](WINDOWS_SESSION_CLEANUP_REPAIR_20261017.json)，不以远端CI通过替代本地执行事实。

新增后备分支测试准备时曾使用错误的 effect enum 形状/终态断言，已按既有 `CompletedValue` 契约修正，初次编译/断言失败日志保留；未改变生产 effect 契约。历史完整工具库失败日志保留在前一切片目录，不改写。

## 范围与限制

本轮只修改 `crates/tool-runtime/src/tools/session.rs`（生产清理分支和回归）与 `crates/tool-runtime/src/supervision.rs`（测试诊断）。当前分支 main，未暂存/提交；共享工作树其他改动保持。

历史 `reconcile_kills_a_recorded_leftover_and_clears_the_ledger` 失败时只保存了 killed 列表，没有完整 outcome 原因。本轮整组通过不能反向证明该次失败的唯一原因就是 session 辅助调用；诊断补充用于以后准确区分已退出、身份变化及未确认清理。

本次是相关生产函数/调用方和测试的定向复核，不是全仓源码审计或完整远端CI。前一 Context 算法修复保持；原 TB96 仍是12/18、reward0，没有新的真实模型重复率或业务成绩。供应商调用0，不恢复旧任务、不重放未知副作用、不创建自动付费后继。

修改前快照、差异、首个失败回归、通过日志和验证 receipt 位于 `target/windows-process-cleanup-repair-20261017/`。所有实际验收以伴随 JSON 及原始日志为准。
