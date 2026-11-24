# TB227：Windows 清理修复后的调用链审查（2026-11-09）

按用户“验证通过后再继续审查”，在 TB226 原四并发用例通过后，继续检查 Windows 树归属与退出确认。**新增两项待修问题：F1/P1 为静态生产接线发现；F2/P2 已用真实进程在资源 API 层复现。** 未把它们算作 TB226 时限反例重新失败；两项均尚未修复。

## F1 / P1：Windows process.session 先执行，后加入 Job

位置：`crates/tool-runtime/src/tools/session.rs:936`、`:955`、`:972`；停止路径 `:1594`。对照：`tools/process.rs:1001`、`agent-process/src/contained_spawn.rs:220`。

session 构造普通 Command 后直接 spawn，取 PID 和管道，再调用 Job.assign。它没有在子进程第一条指令之前建立 Job。后代可以在这个窗口先被创建；之后把父进程加入 Job，不会把此前的后代追加入同一归属。正常停止如果持有 Job，又会走关闭 Job 的分支，不一定调用按当前父链补查的清理路径。

前台 process.run 和通用 contained_spawn 已采用“挂起创建 → Job 关联 → 确认恢复线程”；后台 Windows session 没有复用这道边界。TB225 新增的 Unix watchdog 处理了 Linux 会话的宿主死亡，不能作为 Windows 启动归属的证据。这里的父子关联语义与 [微软 Job 文档](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) 一致。

这是完整局部代码路径的静态推导，未通过暂停父进程注入或真实调度压力复现 session 后代逃逸，未报告发生次数/完成率。建议复用挂起创建与确认恢复，Job 关联失败时拒绝可执行会话，并验证最早派生后代、stop、宿主死亡、额度拒绝及恢复路径。

## F2 / P2：无 Job 监督器把根退出当作整树清理确认

位置：`crates/agent-process/src/supervisor.rs:89`、`:145`、`:214`；兼容信号路径 `lifecycle.rs:313`。

kill_tree 的 Windows 无 Job 分支经由返回单位类型的 kill_process_tree，不能把树清理失败传回。reap_with_grace 在 Windows 只以直接子进程的 wait 结果设置 confirmed，随后清除 PID；没有要求整树清理的成功回执。若根先退出而后代存活，后续树恢复缺少可用活根，监督器仍可能返回 ExitConfirmed。

本轮资源 API 实测：

1. 启动自有 sandbox_probe tree，交由公开的 ProcessSupervisor::from_child 管理，没有给监督器 Job owner。
2. 通过持有的根对象句柄只终止根，确认根已退出；后代仍运行。
3. 调用真实 terminate_outcome，得到 `reported_cleanup=ExitConfirmed`，同时观察 `descendant_alive_at_return=true`。
4. 按后代捕获的创建身份执行独立清理，得到 ExitConfirmed，并确认观察到的后代退出。

证据为 `target/tb226-windows-tree-repair/followup-supervisor-final.stdout.log`、`audit-probe/src/main.rs` 及相应 Cargo 运行记录。没有伪造 wait 结果、制造不可杀进程或强迫 PID 复用。

此反例证明公开资源监督器 API 的确认过强，**不代表已复现真实 MCP/Runtime 任务泄漏或持久任务错误完成**。MCP 的 Windows 启动还经过 integrity wrapper 的独立 Job；本轮已读其归属实现，没有把该额外边界省略后直接外推产品泄漏。建议让无 Job 分支保存并传播原生清理回执，在根先退出时保留未知；有 Job 分支则以 Job 整组终态作为确认依据。

## 范围与验证层次

- 完整阅读并检查新 windows_tree 模块 327 行及本片新增测试；检查了原身份拒绝/时限测试的全部断言。
- 局部阅读 lifecycle 根身份/信号映射、supervisor 终态、MCP reap、integrity wrapper、Windows session 启动/停止、process.run 挂起创建、contained_spawn 和 Workspace 恢复。
- 共 10 个源码文件的读取版本/范围存于 `followup-coverage.json` 与 `reads.jsonl`；部分输出截断，读取请求不等于完整覆盖。整份源文件副本仅用于版本追溯。
- F1 只有静态证据，F2 为真实资源 API 复现。TB226 的 2 秒预算和正向清理用例另行验收，不用一种事实代替另一种。

没有展开全仓逐行审查、修改这两项生产实现、提交合并或启动供应商复测。建议下一片先处理 Windows session 的启动归属，再处理监督器退出确认。Core 审批/effect、唯一 RuntimeActor、原 Task/unknown 与冻结证据保持各自权威。
