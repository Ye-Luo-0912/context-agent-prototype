# TB224：修复复核与下一轮审查（2026-11-09）

用户要求先查看是否修复完成，完成后再继续审查，并在进行中要求“继续”。本轮先核对 TB223 对 TB222 F1–F8 的实现、接线与回归，再审查相邻的异常读取、进程生命周期及退出记录。

结论：**原 8 个所选故障切片的修复已接线，本轮重跑全部通过；后续审查新增 4 项问题（2 项 P1、2 项 P2）**。新问题不是把旧反例重新计数，也不把原切片通过扩大为长期执行已无缺陷。

本轮分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。共享树仍有大量未提交改动。本轮只新增审查证据与文档，没有修改生产源码、暂存、提交或调用真实供应商。证据目录为 `experiment-evidence/tb224-post-repair-audit-20261109`。

## 原修复的独立复核

| 原问题 | 当前生产行为 | 本轮执行验证 |
| --- | --- | --- |
| F1：旧正文版本被覆盖 | SHA-256 版本文件、no-replace 发布；checkpoint 按捕获的 checksum 读取，兼容旧定位符 | immutable_body_versions 2 项、store 37 项通过 |
| F2：未知异常变确认 ACK | dispatched 异常保持无 ACK 并返回 RecoveryRequired；legacy Failed 保持 Ambiguous | Runtime capability 29 项、Workspace remote_journal 7 项通过，含实际 Core 冷恢复 |
| F3：Linux 后代通过 setsid 离组 | exec 前继承过滤器阻止脱组；原生 process.run 先确认组终态再写退出记录 | Linux group 1 项、原生 timeout/cancel/host-death 2 项通过 |
| F4：缓存别名冲突 | Chat/Responses 统一冲突证据，sticky invalid 跨帧及重试保留 | Provider 全库 235 通过、3 ignored；含真实本地 HTTP 夹具 |
| F5：未知提交 ID 丢失 | 按 EffectState/Retry 保留 ID 并查询精确受理记录 | 客户端完整套件 143 通过、1 真实供应商用例跳过 |
| F6：评测目录认领竞争 | claim 原子 mkdir，cell 写入者独占标记，文件 create_new | bundle 11 项通过 |
| F7：目录持久化屏障 | Unix 新目录与发布目录同步，错误传播 | Linux directory_barrier 2 项通过，Windows store 套件也覆盖相关机制 |
| F8：Unix 端点误删 | 全生命周期租约、stale 错误分类、对象身份核对 | Linux endpoint 6 项通过 |

合计 11 条独立测试命令，**475 次测试执行通过、4 次按原规则跳过**；计数包含不同平台执行，不是 475 个去重测试名。完整命令、结果与摘要在 `repair-verification-matrix.json`。没有重复跑整套 workspace、远端 CI 或付费长任务。

对照 TB223 closing 窗口的 625 个 Rust 源码/manifest 哈希，只有 `context-contextcore/tests/service.rs` 与该窗口前快照不同；它是 TB223 随后修正并补验的服务夹具，不是本轮修改。当前审查直接读取的源码未发生漂移。TB223 的历史失败、后续补验和本轮重跑分别保存，不能把它们合称一次全仓绿跑。

## 新增发现

### N1 / P1：Linux 后台 process.session 没有宿主死亡看护

位置：`crates/tool-runtime/src/registry.rs:263`、`crates/tool-runtime/src/tools/session.rs:1047`。

组合入口的 `host_death_watchdog=true` 只传给 ProcessRunTool 和验证工具，没有传给 ProcessSessionTool。Session 的资源结构只有 Windows Job，没有 Unix watchdog。组内限制能防止后代离组，但不能在宿主被 SIGKILL 后自行发出清理信号。

本轮用正式 BuiltinToolDispatcher、`host_death_watchdog=true` 启动真实 `process.session`，其 Python 进程再派生一个普通后代。宿主被杀死并等待 500ms 后，session 根进程和普通后代均仍活着。没有使用 setsid，也没有绕过新过滤器。测试随后按记录的 PID/创建身份显式清理，并确认全部观察到的进程退出。

证据：`new-session-host-death.stdout.log`、`probe_session_host_death.py`、`linux-probes/src/bin/session_owner.rs`。这与已修复的前台 process.run 脱组反例不同。后续应给后台会话配置并持有同等宿主死亡边界，生命周期覆盖 start、poll、stop、模块关闭及启动失败；之后补真实 session 宿主死亡回归。下次启动的 orphan 清理不能替代宿主消失时的及时约束。

### N2 / P1：进程退出回执只按 PID 关联，可落到另一效果记录

位置：`crates/agent-workspace/src/process_journal.rs:176`、`:396`；直接调用方 `crates/tool-runtime/src/tools/session.rs:1238`、`crates/tool-runtime/src/tools/mod.rs:1307`。

Spawned 保存完整 context、effect ID 和创建身份；Exited 却只有 PID 与退出码。旧 session 已退出后仍可留在 registry，后续 poll 会再次提交它的原 PID/退出码。PID 被后续进程复用时，`open_spawn_by_pid` 和 apply_transition 将这个迟到回执写进当前未关闭的 spawn，而非确认原 effect 已结束。随后 reconcile 直接返回 CompletedValue，不再查当前进程是否还活着。

本轮做了**账本层的受控生命周期复用注入**：两个不同的 operation/effect 顺序占用同一个 PID，第二个关联一个真实存活子进程；再提交旧的 pid-only 退出回执。结果为 `current_child_alive=true`、`current_effect=CompletedValue ... exit:0`。最后 wait 回收了测试子进程。

证据：`new-stale-process-exit-v2.stdout.log`、`linux-probes/src/bin/late_exit.rs`。没有强迫操作系统实际回绕/复用 PID，也没有把此探针称为完整 Native 端到端复现。Linux persist_process_exit 的组存活检查能挡住部分“新组仍活”的交错，但它不提供操作身份绑定；Windows 路径没有这项组检查。Tokio 1.53.1 的 Child 退出后转换为缓存终态，重复 try_wait 返回旧退出码；对应本地依赖源码摘录与哈希在 `tokio-child-reap-reference.txt`。

退出写入应绑定 effect/operation 和创建身份，并对同一已结束记录幂等；不能靠“当前占用这个 PID 的开放记录”判断回执归属。需要补迟到 poll/stop 与 PID 生命周期复用的调用链回归。

### N3 / P2：Context 正文读入可阻塞在 FIFO，连带阻塞检查点

位置：`crates/context-simple/src/store.rs:486`、`:523`；调用方 `crates/context-simple/src/engine.rs:4316`。

read_bounded_blob 在检查元数据之前调用普通 File::open，也没有拒绝非普通文件。FIFO 没有 writer 时 open 会等待；其内容即使没有超过 byte cap，也不能保证读取能返回。read_existing_card_bounded 的普通文件检查同样位于可能阻塞的 open 之后。fetch_external 持有 op_gate，后续 checkpoint 需要同一把锁。

本轮真实 Linux 文件系统故障注入：先以正常 ContextEngine 流程外置并成功读取一条正文，再把**自有测试目录**下该版本路径替换为 FIFO。fetch 在 250ms 观察窗内未返回，checkpoint 在随后 150ms 观察窗也未返回；打开 writer 后读取仍等待其关闭。释放 FIFO 后收到 typed corrupt，恢复原文件后 fetch 和 checkpoint 都正常完成。

证据：`new-context-fifo.stdout.log`、`linux-probes/src/bin/context_fifo.rs`。这证明非普通文件可卡住实际引擎读取，不把观察窗说成 API 声明的正式超时，也不声称已经复现完整 GUI/Runtime 关停挂死。应在打开策略和句柄校验层拒绝 FIFO/设备等对象，不能仅在阻塞 open 后检查 is_file。测试 FIFO 已解除，原测试文件已恢复。

### N4 / P2：普通 ProcessHost 仍丢弃未确认清理结果（静态）

位置：`crates/agent-process/src/host.rs:894`、`:1341`、`:1392`；`crates/agent-capability-process/src/capability_host.rs:185`、`:222`。

ProcessSupervisor 已能返回 Unconfirmed，MCP 停止路径也已消费该结果。但普通 ProcessHost 的 exchange_response、shutdown 和 poison_and_reap 仍丢弃 reap 结果。shutdown 消费自身且返回单位类型；ProcessCapabilityAdapter::stop 先替换为 Stopped，等待 shutdown 后直接 Ok，重连路径也会继续建立替代进程。

这条路径无法把清理不确定性和 owner 传回调用方。Drop 再次发 kill 是后备动作，不是退出确认。需要让 ProcessHost 传播类型化结果，并在停止/重连失败时保留清理 owner 和恢复栅栏，与已经修好的 MCP 语义一致。

此项是生产源码及直接调用方的静态发现，未制造真实不可杀进程，也没有用模拟结果冒充操作系统实测。

## 覆盖、证据与后续

本轮记录了 27 个文件、5,571 个去重路径/行位置的读取请求。`coverage.json` 保存版本和范围，`read-versions` 保存读取时字节；部分工具输出截断，因此行数是覆盖上限，不是逐行完整阅读证明。审查重点是修复接线和相邻失效边界，不等于再次穷尽全部仓库源码。

三项新问题有执行证据：N1 为实际原生后台会话与宿主进程死亡，N2 为账本层注入且使用真实存活子进程，N3 为实际 ContextEngine 与 FIFO 故障。N4 只有静态证据。新探针退出 0 表示缺陷被复现，不表示修复通过。已有修复回归的退出 0 则表示原验收通过，两者分别记账。

所有辅助代码仅在本轮证据目录。初次 late_exit 调用早于构建完成，返回 executable not found，失败保留；等待构建完成后重跑成功。客户端测试本身退出 0，外围 PowerShell 的未加引号 logger 分号另触发命令解析错误；原始实际 argv、测试退出码与 143/1 结果均已保留，不把外围错误写成产品失败。

建议先处理后台 session 宿主死亡边界与退出回执身份绑定，再补普通 ProcessHost 的清理结果传播，以及非普通 Context 文件读取防护。原 8 项修复、旧 Task/unknown 和冻结证据保持各自事实；本轮没有新付费窗口，也未验证真实供应商缓存收益或真实模型一次完成质量。
