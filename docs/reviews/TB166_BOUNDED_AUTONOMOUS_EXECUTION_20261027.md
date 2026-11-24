# TB166 有界自治执行与类型化停止

日期：2026-10-27。范围：TB165 后续选定的显式自治执行切片；供应商调用 0。本报告记录本地共享工作树实现，未提交、未合并。

## 故障与目标

TB164 在两次数据库复制失败后由模型普通 final 结束，Actor 提交 TurnCompleted，headless CLI 退出，原题 2/18、reward 0。该次结束并非预算、权限或工具不足强制产生。TB165 已修规划工具入口；本次让显式选择自治执行的宿主能在同一 Task、Turn、Native 内对未分类 final 做有限复核，同时保留已有预算与 Core 边界。旧成绩、unknown 预留和封存证据不参与本次修改。

## 最终行为

- `--autonomous` 仅用于新的 headless `--prompt` 运行，默认关闭。CLI 固定最多两次 final 复核；宿主 API 的复核上限为 1..=8。
- 模型普通 final 没有新鲜类型化报告时，Actor 保留该 Assistant 响应并投影 `FINAL REVIEW`，随后在原回合继续。不会生成新的 User 指令、任务或外部重启循环。
- 自治模式把 `task.manage` 作为 MustSurface，并在请求定价与 Core 参数校验前加入 `execution_disposition` schema。普通目录与工具面的 schema 不增加该字段或成本。
- 报告种类为 continue、ready_for_review、needs_user_input、blocked；blocked 还需 permission、external_dependency 或 uncertain_effects 分类及当前回合已观察工具 call id。报告有 512 字符理由与 4 个引用上限，不能混写进度字段。
- 报告绑定 Task、anchor/directive/workspace 版本和回合步骤。后续工作、过期 anchor 或虚构引用不能给当前 final 提供新鲜停止依据。理由只保留为工具数据和事件，不提升到 System 指令。
- ready_for_review、needs_user_input、blocked 是模型声明；不会产生 PASS、任务完成、权限或恢复授权。OperatorClosureOnly 保持，普通 final 和 exit0 仍不等于持久 Task 完成。
- 原有完成修复、权限耗尽、预算终态优先；未知效果、审批拒绝、取消和 RecoveryRequired 继续由原 Core/Runtime 路径处理。复核或停止审计失败时发布恢复围栏及失败终态，不继续发模型请求。

## 预算与恢复

Actor 持有按 Task 绑定的进程内预算记录，保存决策数、复核数和截止时间；ExecutionState/检查点只保存观测值。模型准备前保守预扣一次决策，失败或取消不会退还；用户续发、同一 Native 内恢复旧检查点不会重置额度。决策上限取既有 max-rounds，最多 10000；宿主准入时限为 100ms..24h，CLI 使用既有 timeout。

此版不提供跨 Native 的自治预算对账。冷恢复不能证明检查点之后没有新增消费，因此缺少当前 Actor 所有者时在供应商调用前停止 BudgetRecoveryRequired；CLI 直接拒绝 `--autonomous` 与 `--restore`/`--continue` 组合。关闭自治的普通恢复仍遵循原产品契约。截止时间控制新决策准入；已准入的准备/供应商/工具操作由已有宿主超时和取消机制中断，停止报告不表示进程或副作用已经清理。

`session_end.autonomous_stop_reason` 是新增的可选类型化事实。复核耗尽或无法确认预算为 exit4，决策额度为 exit2，截止时间为 exit1；已有审批拒绝等失败退出优先。模型主动交还的 exit0 只表示本回合结束，须同时读取停止原因与 task_completed。

## 验证

| 验证 | 结果与来源 |
|---|---|
| Windows Runtime | 库676通过/1忽略、Actor104、Turn205通过/1忽略、新增自治12；autonomy-windows-v4 |
| Linux Runtime | 前阶段库678通过/1忽略、Actor104、Turn205通过/1忽略、自治12；autonomy-linux-v3。最后仅改变新分支堆分配边界，最终库678通过/1忽略与自治12重新通过；runtime-linux-final |
| Contracts / CLI | Windows Contracts255、TUI129通过；contracts-tui-final |
| task.manage解析 | Windows 9通过，含模式字段、未知字段/边界和混写拒绝；task-manage-final |
| 契约与静态检查 | Linux conformance通过；Windows四包全目标Clippy、workspace全目标check、全仓fmt通过。命令及实际套件数见各command/stdout原件 |
| 实际Native | Debian12离线新ELF，7组本地HTTP/SSE场景，16个合成请求；native-autonomy-results.json、native-run-v1-command.json |

实际Native的同一提示/权限：TB165旧版默认与新版默认各1请求结束、未写文件；新版启用后4请求、1复核，实际写入EXACT_NATIVE_RESULT并用ready_for_review交还。另复核耗尽3请求/exit4、决策耗尽2请求/exit2、等用户2请求/exit0、权限阻断3请求/exit3。process.run/process.session与task.manage首请求均在场，拒绝文件始终不存在；所有持久Task保持active/task_completed=false。继续场景的冷恢复组合在参数检查阶段拒绝。

12项新增集成使用真实Core、builtin工具、SimpleContext和脚本模型：默认关闭、同回合真实写入/报告、两类预算、等用户、Core拒绝、旧报告/过期anchor/虚构引用、同Native旧checkpoint、冷恢复、截止、取消预扣、坏预算及缺字段兼容、审计失败围栏。没有调用真实供应商，也没有重跑冻结付费实验。

## 验证中发现并修复的问题

首轮行为测试暴露复核审计失败只落 RecoveryRequired、缺少失败回合终态，已补用既有 settle_failed_turn。另一个失败是测试把同一输入的生命周期事件误计为三次输入，已按 input_id 验证唯一身份。

扩展回归复现新增异步 final 分支使默认 Windows/Linux 小栈路径溢出，最终由新增函数边界直接返回堆上 future，普通模式不构造该分支；没有提高测试线程栈来掩盖问题。四项默认工具预算测试还复现全局 schema 增大挤出 task.manage，已把该字段限定在显式自治请求投影，保持原预算和默认目录。

## 覆盖和限制

完整读取与修改集中在新增契约/预算/Actor 协议和直接接线、CLI、工具解析及新回归；周边现有 Core、恢复、模型装箱、检查点和取消路径为针对调用点的局部读取，不是全仓源码审查。测试是离线脚本模型与真实生产组合，不能证明模型会选择正确算法、原百万行迁移成功、供应商缓存/降费或长期业务质量。未重跑原题、未新建付费窗或自动后继。

证据目录：`experiment-evidence/tb166-bounded-autonomous-execution-20261026/`。最终命令回执、源码 SHA、原件校验和实现差异由 FINAL_AUDIT.json / terminal-evidence-manifest.json 收口。

实现入口：`crates/agent-contracts/src/autonomy.rs`、`crates/agent-runtime/src/autonomy.rs`、`crates/agent-runtime/src/actor/autonomy.rs`；生产接线为actor/model/tools/turn/lifecycle、tool-runtime/tools/task_manage和agent-tui/main/args/cli/state。新增集成为`crates/agent-runtime/tests/autonomous_execution.rs`。
