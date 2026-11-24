# TB230 Runtime、Core、Context 与工具调用链审查及修复

日期：2026-11-09。用户要求继续审查未覆盖的 Runtime、Core、Context 和工具调用链，确认问题直接修复并补回归，保持现有时限和 unknown 边界。

本片在共享工作树实施；分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。未重置、清理、暂存或提交他人的源码，未创建 release/tag，未改写冻结付费候选或重放原 unknown。本轮只做离线及环回验证，真实供应商调用 0。本片实现及下列离线验收已完成，事实范围为当前共享工作树。

## 1. 六类确认问题和修复

| 编号 | 触发与旧行为 | 当前实现 | 证据层次 |
| --- | --- | --- | --- |
| F1 / P2 | 可替换引擎返回空 hits、但 coverage 不完整时，Core 空分支丢弃未读页及 continuation，向模型作确定性的无匹配结论 | 空命中也传递 coverage、未读页和有效续读 token；无前进 token 仍说明不完整。Simple 的原子 report 返回空命中加 coverage，Simple 与服务适配器的旧 Vec/continuation 转换口都拒绝无法表达的不完整空集 | 受控原子报告红测曾实际触发断言；最终同名回归及冷页续读重跑 |
| F2 / P1 | Context 多步事务失败且 rollback 再失败，只返回恢复错误，Core 自身仍能准入新操作；查询中的类型化恢复错误也可能只被当成工具失败 | 失败 rollback、类型化 Context `RecoveryRequired` 写入既有 Core 恢复栅栏。成功 rollback 保留原可重试错误；工具结果传播 Core 状态，Actor 在恢复栅栏下不执行迟到 directive | Core 准入、读恢复的受控红测；成功回滚、当前代 directive 的正反对照 |
| F3 / P2 | pending 冷卡片 I/O 失败被 fetch/inspect 变成 `None`；后备目录读取失败时，模型正文仍可能说没有条目 | 公共冷读显式失败、保留 locator、允许再读；后备目录失败的正文及 metadata 一致说明可用性未知，普通读错保持可重试；目录来源保留 I/O 失败类型，坏 JSON/校验失败仍是损坏 | 公共 fetch 红测、fetch/inspect 注入回归；后备目录失败为静态发现加行为回归 |
| F4 / P1 | 损坏/缺失卡片被移除 owner，GC 将未读出的依赖当成无引用，删除仍被引用的证据 | 批量、per-ID、restore 均保留 unread locator；scope 探测对坏卡片保留未知，闭包不完整则延期删除。恢复原卡片后可前进；无法前进的续读不再发无限新 token，也不宣称完整 | 实际破坏卡片文件的旧反例曾观察到 `deleted=1`；最终回归要求 `deleted=0`、修复原字节可读且引用证据存活 |
| F5 / P1 | GC 前保护投影仍在 Actor 内 await，慢引擎挡住取消；投影失败仍可继续 GC，边界忙时还有内联维护回退 | 沿既有 GC worker 完成 checkpoint、投影及 pass。取消先 join 后 rollback，共享原 5 秒期限；restore 发出前记录一次尝试，失败或被打断不自动重放。保护投影确认前禁止交错修改；确认后恢复原后台 GC 衔接方式。新回合 GC 和终态检查点在原 owner 后有界等待，按原 TurnId/generation 继续，取消剔除尚未派发的 GC。`RecoveryRequired` 的 pass 后不做存储删除；worker 已停但 rollback 未知时 shutdown 返回恢复错误 | Actor 响应红测；取消、失败投影、回滚中断、完成后下一任务、默认线程栈、并发 capture、存储删除及 shutdown 回归 |
| F6 / P2 | 已过期维护的 compaction 审计写入失败被忽略，仍将 usage 标为 settled，重复结果还可能重试不确定 append | 部分审计失败保留该 operation 的 usage debt 并升起恢复栅栏；完整报告写入成功后才 settled；不确定 append 不自动重放 | 拒绝 `ContextCompacted` append 的红测；重复交付只尝试一次的行为回归 |

后续服务复验还复现了适配器只取 `.hits` 导致 legacy 空集漏掉 coverage 的问题；现由两个 legacy 方法共用完整性守卫。协议字段不变，原子报告保留 typed unknown，旧 Vec 接口保持 fail-closed。

工具继续只发出类型化 query/directive；RuntimeActor 继续唯一编排，Core 保持授权、效果、提交及恢复权威。新增 CorePort 方法只能升起恢复栅栏，不能授权或清除它，不成为远端命令。共享 git diff 含此前工作，本片不把整个文件的历史改动算作本轮产物。

## 2. 生产接线和保持的边界

主要入口：Core 的 `context_result`、`resolve_engine_query`、`finish_context_transaction`；Simple 的冷卡片批次/per-ID/restore、scope 引用探测和搜索续读；Actor 的 `gc_projection_ingress`、`spawn_gc_op`、`restore_gc_basis`、`run_gc_engine_work`、GC 续体及 stale 工具结果处理。具体位置：

| 当前源码位置 | 入口 |
| --- | --- |
| `crates/agent-core/src/kernel/mod.rs:563` | `context_result` |
| `crates/agent-core/src/kernel/mod.rs:593` | `resolve_engine_query` |
| `crates/agent-core/src/kernel/mod.rs:1636` | `finish_context_transaction` |
| `crates/context-simple/src/engine.rs:1765` | `hydrate_pending_cards` |
| `crates/context-simple/src/engine.rs:2351` | `hydrate_card_for` |
| `crates/context-simple/src/engine.rs:2483` | `probe_pending_scope_references` |
| `crates/context-simple/src/engine.rs:4427` | `restore` |
| `crates/context-simple/src/store.rs:544` | `open_regular_read` |
| `crates/agent-runtime/src/actor/lifecycle.rs:75` | `ensure_idle_for_capture` |
| `crates/agent-runtime/src/actor/lifecycle.rs:353` | `gc_projection_ingress` |
| `crates/agent-runtime/src/actor/maintenance.rs:1125` | `spawn_gc_op` |
| `crates/agent-runtime/src/actor/maintenance.rs:1343` | `spawn_or_queue_turn_gc` |
| `crates/agent-runtime/src/actor/maintenance.rs:1448` | `begin_checkpoint_maintain` |
| `crates/agent-runtime/src/actor/maintenance.rs:1813` | `cancel_pending_gc_work` |
| `crates/agent-runtime/src/actor/maintenance.rs:2008` | `restore_gc_basis` |
| `crates/agent-runtime/src/actor/maintenance.rs:2051` | `run_gc_engine_work` |


维护 cleanup、shutdown drain 的常量保持原 5 秒，工具 scope 的 2 秒/总 5 秒等原预算保持。GC 取消的 join 和投影 rollback 共用一个绝对期限，没有串联两个新的清理窗口。已落地的存储删除仍是事实，不通过恢复旧内存快照冒称撤销。

显式完成回执在持久任务完成之后，由既有 GC owner 等待保护投影确认；其后的物理 GC 继续后台运行。这个回执证明已提交的任务事实，不代表 GC、全部清理或真实模型质量通过。普通 final 与 OperatorClosureOnly 的持久完成仍分别处理。

新回合的 GC 以及后续终态检查点沿原 owner 挂起，避免把旧后台 pass 的占用当成新回合故障。队列只保存一次待执行的既有续体及 TurnId/generation，不创建第二份任务真相；取消后它不能自动派发，手动 continue 保持同 Task 和原指令。

只读 capture 在已有边界后有界等待，避免再次在 Actor 上内联维护。一个既有假引擎用例没有真实引擎的 op_gate，原先在释放 GC 之前要求取得 capture；现改为先确认 capture 等待时 status 仍在 2 秒内响应，再释放 GC、在 5 秒内取得快照，原终态提交拒绝 restore 和随后成功 restore 的断言保持。此处不以并发取得不稳定快照证明安全。

GC rollback 复用既有 panic/超时保护；注入 panic 后 Actor 仍能响应检查，普通修改被恢复栅栏拒绝，restore 只尝试一次。

新增内部异步状态曾在默认 Windows 测试线程栈溢出，已在 `spawn_gc_op` 边界装箱；未增大线程栈或放宽测试期限。连续 1,000 个完成任务保留原断言，未缩小规模。

永久损坏的冷卡片会持续阻挡相关删除，需要修复原卡片或显式管理。不能从当前回归推出任意第三方同步阻塞、任意 OS 故障下的常数时延；未确认清理仍不报告成功。

## 3. 验证与环境事件

五包完整命令（两端同一主修复版，原测试规模与期限）：

```text
cargo test --offline --locked -p agent-runtime -p agent-core -p context-simple -p tool-runtime -p agent-compose --all-targets --no-fail-fast -j 2 -- --test-threads=2
```

| 完整目标 | Windows 通过 | Linux 通过 | 失败 |
| --- | ---: | ---: | ---: |
| agent-core | 189 | 189 | 0 |
| agent-runtime | 1263 | 1265 | 0 |
| context-simple | 543 | 545 | 0 |
| tool-runtime | 405 | 407 | 0 |
| agent-compose | 124 | 124 | 0 |
| 合计 | **2524** | **2530** | **0** |

每端 86 个顶层目标；16 项按设计 ignored，包括冻结付费窗口和内部 fixture，不计为通过。工具包输出中的 9 个子进程摘要及 1 个无结尾的内部 fixture 起始行未重复累加；顶层摘要逐一与 Cargo 的 Running 目标配对。

五包验收后，服务端点复验确认并修复了 legacy adapter 的 coverage 转换遗漏。该补正只新增适配器/服务回归改动，五包主修复片中选定的 19 个文件保持相同 SHA；随后对下列最终版本入口完整重跑：

- `cargo test --offline --locked -p agent-tui --test operator_session -j 2 -- --test-threads=2`：双端各 **13/13**，包括同 Task、已花预算、中途传输故障、取消/恢复和写入拒绝/未验证任务不关闭。
- `cargo test --offline --locked -p agent-context-service -p context-contextcore -p agent-conformance --all-targets --no-fail-fast -j 2 -- --test-threads=2`：双端各 **77/77**（32 服务、10 adapter/wire、35 conformance）。原子空结果保留 coverage 的服务内外一致性、legacy 拒绝不完整空集、冷恢复及存储删除保护通过。
- `cargo clippy --offline --locked --workspace --all-targets -j 2 -- -D warnings`：双端通过。
- `cargo fmt --all -- --check`：通过。

五包为记录 v5，服务补正、原生入口和最终严格检查为记录 v7。最终 21 个选定文件的 SHA、各次运行实际 argv/退出码/耗时，以及文档和 diff 检查结果见 [完整验收记录](../../experiment-evidence/tb230-runtime-core-context-audit-20261109/final-receipt.json)；未将中间版本或重复定向执行相加成通过数。每次记录校验运行前后源身份不变，主修复片的 19 个哈希也与最终版本对应子集一致。编译配置仅使用独立本地 target 与 debug=0/incremental=0，完整环境在随附 runner 中可查。

维护/取消定向目标最终双端各 21 项，包含等待旧 owner 的 GC 被取消后不派发、同 Task continue 不重复 ingest、rollback panic 可检查且不重试等行为。注入 panic 的日志可出现默认 hook 输出，但其捕获、恢复栅栏和进程退出结果由测试断言及 exit 0 核对。前述三条 Runtime 失败与目录 I/O 分类失败的中间完整目标均保留，不改写成一次全绿。


先前有一次 D 盘空间不足的链接失败，随后本轮构建改用 C 盘独立 Cargo target（debug symbols 和 incremental 关闭，优化级别未提高）。Linux Ubuntu 的 VHD 位于 D 盘，后续出现 `/tmp` 创建及进程启动均报 `os error 5` 的系统性故障；这些不算代码行为通过或代码缺陷复现。用户明确授权后已执行 `wsl --terminate Ubuntu`，重启后的临时文件写入、读取及 `fsync` 健康检查通过，再重跑最终目标。

在这期间整个工作区 `target/` 被观察到已不存在，包括早期 source-before 副本、原始红测日志和范围日志。本片无法归因该目录移除，也不补造原件。早期红测只按会话中实际观察记录；独立可交付的最终原始日志从 `C:/Users/Ye_Luo/.cache/codex-tb230-audit/` 重建，每次命令记录前后源码 SHA、argv、退出码和耗时，源码改变的运行不算最终验证。四个本轮生成的旧测试二进制此前已迁入 C 盘独立目录保留；不据此冒称旧源码和所有日志仍完整。

完整目标曾发现 `task_process_isolation` 仍只查旧 PID-only `exited`，而生产已写 `exited_bound`。断言现要求退出行匹配 spawn 的 PID、创建身份 token 和完整 operation/effect context；生产进程算法及其时限未改。

## 4. 实际审查范围和限制

完整读取 `context-simple/src/checkpoint.rs` 和 `tool-runtime/src/tools/context.rs`。对 Runtime 输入、维护、materialization、模型消费回执、工具结果、取消、GC、检查点及停止；Core epoch、准入/发布、审批/派发、查询、回滚及冷恢复；Context 冷读、owner、scope 保护、续读、restore；工具目录和进程退出账本的直接调用方作局部读取。最终源身份及读层次另存 `review-coverage.json`，原始请求范围日志丢失的限制如上。

受控引擎/账本注入、真实损坏卡片文件、双端完整目标、同 Task 原生恢复及静态检查分别记账。未声称四个大模块全部源码逐行审完、全仓远端 CI、GUI、真实模型长任务质量或供应商缓存/降本通过。未自动开启新的付费窗口，未重放原 unknown；target 内历史构建和证据的完整性未作重新保证。

最终证据目录：[验收、原始输出、源身份与阶段限制](../../experiment-evidence/tb230-runtime-core-context-audit-20261109/final-receipt.json)。[源身份及完整/局部读取层次](../../experiment-evidence/tb230-runtime-core-context-audit-20261109/review-coverage.json)。原子报告到 legacy 的服务适配守卫在 `crates/context-contextcore/src/adapter.rs:203`，续读与普通检索均使用它。
