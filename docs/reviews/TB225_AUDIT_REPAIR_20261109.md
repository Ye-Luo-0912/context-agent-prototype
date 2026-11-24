# TB225：修复 TB224 的四项问题（2026-11-09）

用户明确要求修复 TB224 的 N1–N4。四项生产修复和对应验收已完成，Windows 既有并发树助手用例仍有时限失败，单独保留。本片在 `codex/tb194-bounded-continuation`、HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027` 的共享工作树上实施；开工检查了状态、相关差异和 CURRENT/NEXT_TASKS。没有暂存、提交、合并、创建 release/tag 或启动真实供应商窗口。TB224 原反例与封存证据保留。

## 实现与生产接线

| 原问题 | 修复后的行为 | 主要位置 |
| --- | --- | --- |
| N1：后台会话缺 Linux 宿主死亡看护 | 既有主机选项同时传给 ProcessSessionTool；SpawnedChildGuard 和运行中的 session 持有 Unix watchdog。启动失败沿用 guard 清理并释放已持有的看护；stop、正常退出和模块 drain 收束看护后确认组终态。主机死亡由既有看护清理组；没有持久退出回执时仍保留效果未知 | tool-runtime 的 registry.rs、tools/session.rs |
| N2：PID 退出回执跨效果归属 | 退出接口要求原 Core OperationEffectContext 和 PID；持久 ExitedBound 携带完整操作/effect 身份及 spawn 时捕获的创建 token。匹配原记录后才写入，对同一终态幂等；不同调用身份、PID、创建 token 或矛盾退出码拒绝。旧回执重入先查原终态，避免扫描 PID 后续复用的活组 | agent-workspace 的 process_journal.rs、lib.rs；tool-runtime 的 mod/process/session/shell |
| N3：FIFO 卡住 Context | Unix 打开加 O_NONBLOCK/O_NOFOLLOW/O_CLOEXEC，随后按同一打开句柄拒绝非普通文件；Windows 按 reparse-point 打开并校验普通文件。正文与已有元数据卡片共用该入口，原 checksum 和字节读取上限继续执行 | context-simple 的 store.rs、Cargo.toml |
| N4：普通主机丢弃未确认清理 | shutdown 借用 host 并返回类型化错误；请求错误、超时和 poison 清理传播 RecoveryRequired。能力 stop 保留 owner，确认前不发布 Stopped；替代启动先清理原 host，再扣重启额度。connect_retaining 在调用方槽中保留启动失败的清理 owner。Context 服务 shutdown 也传播结果；直接验收调用方消费失败而不继续启动下一阶段 | agent-process 的 host.rs、supervisor.rs；capability_host.rs、Context adapter、M13 直接调用方 |

Unix 过滤器、既有 Job、Core 授权、RuntimeActor 调度、任务与预算权威沿用现有实现。低层默认测试 dispatcher 不自动启用依赖宿主入口的看护；TUI、agent-session 和 agent-host 已显式启用的生产接线现在同时覆盖后台会话。

## 恢复兼容性

已有进程 WAL 的 Spawned 和旧 Exited 格式仍可读；新写入使用增加的 ExitedBound 变体，按原完整身份与创建 token 校验。对于同一 PID 有多个历史生命周期、且终态仅由旧 pid-only Exited 建立的记录，恢复保持 Ambiguous，不能从旧不充分回执补造确认。原始 WAL 字节和旧效果身份不被迁移改写。

单独使用的一次性 ProcessHost::connect 仍是失败即结束构造的便利入口；可替代/重连的能力使用 connect_retaining，保留失败启动的 owner。正常已建立的 ProcessHost 与 ContextServiceAdapter 的 shutdown 均不再消费 owner；调用方能在失败后保留对象并再次核对清理。

## 行为验证

- Linux 真实后台会话：启动普通后代与不能脱组的负向对照；杀死宿主后确认根与后代退出，冷开效果仍 Ambiguous。另验 stop、自然退出后的 poll、模块 drain，确认退出写入原 spawn 的效果。
- 退出回执：注入历史 PID 生命周期复用，当前子进程真实存活。旧回执重入、错误调用身份/错误 PID/错误创建 token 均不能关闭新效果；关闭并重开 Workspace 后旧效果保持已知、新效果保持未知。工具层另验旧回执不再等待或影响复用后的活组。没有强迫操作系统实际回绕 PID。
- Context：实际 FIFO 对正文和卡片均立即拒绝，目录和 symlink 拒绝，普通文件对照可读。实际 Engine 外置正文后替换 FIFO，拒绝读取后 checkpoint 仍可完成；测试控制释放 FIFO，回归失败也不把阻塞的 OS open 留在 Tokio worker 上。
- 普通主机：注入无法确认的清理结果，实际 host 的调用/stop 返回 RecoveryRequired、保持 quarantine 与 owner，替代启动拒绝；解除故障后可清理。能力适配器的清理确认丢失夹具验证 stop 不发布 Stopped、start 不扣重启额度，确认后方可停止。没有制造真实不可杀进程。

## 验证记录

真实命令、退出码、耗时与原始 stdout/stderr 位于 `target/tb225-audit-repair/`，汇总为 `final-validation.json`。定向新行为、较宽模块回归、原生同任务旅程及严格静态检查分别记账，不以一种代替另一种。

| 实际验证 | 结果与范围 |
| --- | --- |
| Windows Context 全库 | 540 通过，包含一万轮 Context 压力用例 |
| Windows tool-runtime 全库与后续新回执回归 | 完整目标 400 通过、1 ignored；随后增加的原终态幂等检查和对应新测试再定向通过；不合成同一时点的 401 项全库成绩 |
| Workspace 进程账本 | Windows 10、Linux 9 通过；工具层的复用活组回归双端各 1 项通过 |
| Linux Context 特殊文件 | 低层正文/卡片拒绝 1、实际 Engine 读取失败后 checkpoint 可用 1，通过 |
| 普通能力及 MCP | Windows/Linux 均为单元 33、进程集成 26、e1 1，通过；含新清理确认丢失、owner 保留和重启额度回归 |
| Context 服务接口 | Windows/Linux 均为单元 11、read-window 1、完整进程服务契约 20，通过 |
| Linux 原生清理 | 最终 4 项通过：前台超时/取消、前台宿主死亡、后台会话宿主死亡、会话 stop/自然退出/drain；后两项内部有多个实际场景 |
| Linux agent-process 完整 tests | 最终所有目标退出 0；库 50、进程接口 28 及其余 Linux 目标通过 |
| Windows agent-process | 库 46 和其他完成目标通过；`windows_tree_cleanup` 的并发助手用例失败，完整命令退出 101；所属目标复验仍为 1 通过/1 失败 |
| 原生 agent-session 同 Task 旅程 | Windows 13、Linux 13，通过；包含取消/保存/恢复/继续和 132 决策的中途传输故障、预算保持及可信完成，HTTP 为本地夹具 |
| Conformance / M13 | Windows conformance 各目标 16/11/5/3，通过；M13 1 项通过，新的 shutdown Result 已被验收入口消费 |
| 严格 Clippy / 格式 | Windows workspace/all-targets、Linux 受影响包/all-targets 均退出 0，`-D warnings`；末次 Windows process/workspace 补查与格式检查退出 0 |

首轮 Rust 源码快照覆盖 628 个源码/manifest 文件，之后仅修正能力测试夹具和直接调用方的 Result 消费，均有补验；最后两处说明注释更新后另存 `closing-source-before.json`，`closing-source-integrity.json` 核对无漂移。没有把修改前编译结果当作修改后的全仓绿跑。未重新执行全部 workspace 测试或远端 CI。

首跑失败保留：新增能力清理夹具把生命周期枚举写成小写 `lazy`，已改为类型化 Rust 构造；严格 Clippy 找到 M13 与 conformance 调用方未消费新的 shutdown Result，已逐一处理并复验。后台会话宿主死亡夹具曾在 start 返回/落盘前就杀主机，冷开正确得到 NotApplied；现以 start 已返回的信号固定已受理窗口，再验证 Ambiguous，最终通过。没有通过修改生产恢复分类抹掉该负向结果。

**剩余宽回归限制：** Windows `concurrent_recovery_keeps_the_existing_helper_deadline` 两次达到原 2 秒树助手上限并返回 Unconfirmed；本片未改该助手或用例，没有增大时限或把未确认改为成功。原命令及目标复验均退出 101，因此不能声明 Windows process 全目标或全仓全绿。Linux 沙箱首跑有一次清理未确认，独立完整 sandbox 目标及最终整个 agent-process tests 复验通过，初始失败仍保留。

## 边界

本片处理这四项故障及其直接调用方；不执行 APK 修改、旧候选修补或付费长程实验。生命周期复用与清理确认丢失各自标明注入层次，不冒充真实 PID 回绕或不可杀进程。后台效果不确定时继续阻塞恢复，不自动重放；真实模型一次完成质量和供应商缓存收益尚需独立验证。
