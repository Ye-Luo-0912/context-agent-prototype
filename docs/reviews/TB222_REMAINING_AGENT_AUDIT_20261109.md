# TB222：后续仓库审查（2026-11-09）

本片接续用户“继续审查一下后续全部的内容”，补查存储、恢复、进程、供应商、平台、客户端及交付链路。新增 **8 项发现：3 项 P1、5 项 P2；其中 5 项完成行为复现，3 项仅有静态证据**。本片没有修改生产源码，没有暂存、提交、合并或启动真实供应商窗口。

分支为 `codex/tb194-bounded-continuation`，HEAD 为 `50bccd2086bb7a6cce6adb7638635bb74440f027`。共享工作树已有大量改动，审查期间 [TB221](TB221_AUDIT_REPAIR_20261109.md) 的修复也在推进；本片保留其工作，不把 TB220 的旧缺陷直接重列为当前未修复。TB221 已占用报告编号，本片使用 TB222；已建立的证据目录仍保留原名 `experiment-evidence/tb221-remaining-audit-20261109`。

## 新增发现

### F1 / P1：正文重新外置覆盖旧检查点所需的字节版本

位置：`crates/context-simple/src/store.rs:147`、`crates/context-simple/src/gc/full/mod.rs:460`、`crates/context-simple/src/store.rs:312`。

外置正文按 `<ContextItemId>.json` 存储，`externalize_async` 用 rename 覆盖同一路径。条目被 Admit 后，访问、scope、lease 等元数据发生变化，普通 GC 可以再次外置同一个 ID。旧检查点仍引用旧字节的校验值；恢复根保护 ID，不能阻止同 ID 的内容被覆盖。

真实 ContextEngine 接口复现：外置条目并捕获检查点 A → Admit → 切换 Focus → 普通输入、观察及 GC → 恢复原封不动的 A。`restore(A)` 成功，`fetch_external` 返回 `corrupt`。除了设置存储目录，默认配置（`gc_buffer_capacity=256`）也能复现。没有篡改快照或直接修改候选正文。

证据：`blob-version.stdout.log`、`blob-version-default.stdout.log`。应让正文版本不可变，使旧检查点继续解析到捕获的版本；不能跳过 checksum 或改读最新同名文件。这与 TB220 的恢复根解析失败误删问题不同。

### F2 / P1：本地未知错误被写成远端已确认 ACK，冷启动解除恢复栅栏

位置：`crates/agent-runtime/src/capability/mod.rs:1914`、`crates/agent-workspace/src/remote_journal.rs:205`、`crates/agent-core/src/kernel/mod.rs:1779`。

远程屏障把所有 `Err(_)` 写成 `RemoteEffectAck::Failed`，日志恢复又把这个 ACK 归为 `CompletedValue`，没有区分对端明确失败与本地断连、取消、清理未确认。MCP 应用失败本来可以通过 `Ok(Value)` 的 `ok=false` 返回，不能把任意本地异常当成对端回执。

受控能力返回明确的 `AgentError::RecoveryRequired`，实际 CapabilityAwareDispatcher 仍落下 `ack:failed`。进一步用磁盘 WAL 保留合法 Executing 窗口，关闭并重新打开 Workspace，调用真实 Core 恢复：得到 `core_recovery_status=Ready`，效果查询为 `CompletedValue`。这是注入未知错误和构造恢复窗口的机制验证，没有制造真实远端服务故障。

证据：`remote-unknown.stdout.log`、`remote-recovery-v3.stdout.log`（旧版本及其输出仍保留）。应保留未确认的 dispatched 状态与恢复栅栏；只有可靠的未发出/对端终态事实才能收束，不能从异常返回本身推导确认。

### F3 / P1：Linux 进程组清理漏掉另建会话的后代

位置：`crates/agent-process/src/command_child.rs:115`、`crates/agent-process/src/host.rs:1443`、`crates/tool-runtime/src/tools/process.rs:1287`。

`kill(-pgid)` 和同 PGID 枚举只覆盖进程组。后代通过 `setsid` / `start_new_session=True` 建立新会话后不在该组；直接子进程退出不能证明整棵树已清理。

两种真实 Linux/WSL 复现均成立。CommandChild 返回 `ExitConfirmed` 时后代仍为 Running；正式 BuiltinToolDispatcher 的 `process.run` 开启宿主死亡 watchdog、500ms 超时返回后，后代仍活着，效果恢复已是 `CompletedValue`。第二个复现独立 Cargo 构建了本轮源码。两次测试均随后按 PID 与创建身份清理自己的后代并确认退出。

证据：`linux-process-group-escape.stdout.log`、`linux-native-escape.stdout.log`。复现后共享树又压缩了 process.run 的一行工具说明，已比较差异，执行和清理段没有变化；两个源码版本均保留。不能把 Windows Job 的保证外推到 Linux PGID。需提供可靠的任务容器/进程归属边界，或保留无法确认清理的状态；重试 kill 原组无法解决已离组的后代。

### F4 / P2：Chat SSE 的冲突缓存计数仍进入命中率统计

位置：`crates/provider-openai/src/sse.rs:304`、`crates/agent-contracts/src/cache_observation.rs:91`。对照：`crates/provider-openai/src/responses.rs:325`。

Chat 解析优先读取 `prompt_tokens_details.cached_tokens`，再以 `prompt_cache_hit_tokens` 为 fallback，但两者同时存在且不等时没有设置 `cache_accounting_invalid`。Responses 路径已有冲突标记。后续汇总只看到归一化后的一个值，不能识别被丢掉的矛盾。

直接解析与正式 OpenAiProvider 的本地 HTTP SSE 均复现：输入 100、缓存两个别名分别为 0 和 80，汇总得到 `invalid_observations=0`、`reported_ratio=0.0`。这个比例应被标为不可信。只有 1 次 loopback HTTP，外部供应商调用为 0。

证据：`cache-alias.stdout.log`、`cache-wire-locked.stdout.log`。应统一协议间的冲突判定并保留原始计数。本发现不证明此前真实缓存波动由它造成，也不证明修复后会提高真实命中率。

### F5 / P2：桌面端把类型化“结果未知”当成明确拒绝，丢失提交身份

位置：`apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs:1691`；服务端对应 `crates/agent-runtime/src/platform/work.rs:2120`。

服务端超时返回 `work.deadline_exceeded`，明确携带 `QueryBeforeRetry + OutcomeUnknown`。桌面 SubmitAsync 却对所有 AgentProtocolException 执行 ClearOutstandingSubmit，显示“提交被拒绝”。ResumableSession 的相关注释也把结构化错误泛化成明确结果。

实际 ViewModel 接收上述类型化错误：第一次提交后保留身份为 null，精确账本查询次数为 0；再次提交相同目标使用不同 client_request_id。去重保护随之丢失，可能再次启动已受理目标。本片验证了 ViewModel 行为，没有声称在真实主机创建了两个任务。

证据：`client-unknown-submit-v2.stdout.log`。应按 EffectState/Retry 分类，未知结果保留身份并查询受理账本，只有明确的未执行事实才能释放身份。

### F6 / P2：PairSink 没有原子认领目录，并发评测可覆盖证据（静态）

位置：`crates/agent-eval/src/bundle.rs:55`、`:263`、`:990`；调用方 `crates/agent-eval/src/long_live.rs:2302`、`crates/agent-eval/src/main.rs:1143`。

claim 只用 exists 循环选名字，不创建目录或持有独占租约。两个运行在第一份证据写出前 claim 相同 root/fixture/repeat，会得到同一路径。写入使用 create_dir_all、File::create 和 fs::write，后到的写入可截断事件或覆盖 manifest/pair。长时间模型执行位于 claim 与写证据之间，窗口并非一次短暂文件操作。

这是源码与具体交错顺序推导，未启动并发付费评测，也未改写冻结证据。应在 claim 阶段原子认领，冲突时换 attempt，写入仍拒绝覆盖已有证据。

### F7 / P2：Context 外置文件发布缺少目录持久化屏障（静态）

位置：`crates/context-simple/src/store.rs:154`、`:223`。

正文与卡片先 sync 文件，再 rename，然后直接返回。Linux 路径没有同步发布目录；另一个 checkpoints 目录的同步不能替代 context-store/cards。文件 fsync 本身不保证目录项已落盘，需要单独同步目录。[Linux fsync(2)](https://www.man7.org/linux/man-pages/man2/fsync.2.html)

当前逻辑不能证明系统崩溃/掉电后，持久检查点引用的文件名一定存在。这是静态风险；未做断电、内核崩溃或存储设备故障实验，不把它写成已观察到的普通进程崩溃丢失。应明确平台支持边界，在支持的平台完成目录屏障并传播错误。

### F8 / P2：Unix socket 清理凭路径，缺少当前对象身份确认（静态）

位置：`crates/agent-host/src/lib.rs:591`、`:606`。

启动清理把任何 connect 错误视作旧 socket 已死，随后 unlink；资源不足或暂时性错误不等于确认无监听者。退出守卫也只保存 PathBuf，无条件删除当前路径。若旧实例退出前该路径已被新实例或其他文件替换，旧守卫会删除替代对象，与“只删除本实例创建的 endpoint”的注释不一致。

这是本地 endpoint 替换/资源故障条件下的静态发现，未执行端点抢占，不声称远端账户能绕过用户身份检查。应区分确定的 stale 与未知探测失败，并用本次绑定对象的身份/代际保护退出清理。

## 长期自治与交付边界

进程/远端效果日志各有 65,536 记录、256 MiB 生命周期上限，目前没有对应压缩轮换。安全拒绝比丢弃未知效果正确，但复用状态目录长期执行仍可能因累计历史停机；内存有界不是无限长期运行。Core WAL 压缩对旧中间 checkpoint marker 的兼容范围，也不同于保存任意历史检查点。

agent-session 和显式 operator settings 已存在，但不能据此声称完成通用的环境、项目、会话自动管理。dist.ps1/dist.sh 目前显式构建/复制 agent-tui、agent-host，以及条件性的 context-service，没有交付 agent-session；SOURCE.txt 只记录 HEAD，不能唯一描述 dirty 工作树。这些作为交付缺口记录，没有创建 release/tag。

Web/图片仍是 TB219 设计方向，尚无新增可用工具。本片沿用原生工具接口、平台 API/SDK 适配、Core 通用权限/预算/效果恢复的分工；新增接入必须处理未知用量和未知效果，不能沿用 F2 的错误 ACK 推断。

## 覆盖与验证

本轮直接读取请求涉及 **70 个文件、18,531 个去重路径/行位置**，触及全部 20 个 workspace crate 的主要角色，补查 .NET、Desktop、维护脚本及 CI。统计是请求覆盖上限，部分输出发生截断，不是逐行审完的证明。每次读取的版本/范围记录在 `coverage-current.json`，捕获的文件原字节在 `read-versions`；最早一条未记录 SHA，明确标为 unrecorded。保存整份文件不等于完整阅读；TB220 的 53 个文件另列 previous-coverage，不拼接成当前版本的全量覆盖。

| 范围 | 本轮重点与证据 | 未覆盖边界 |
| --- | --- | --- |
| contracts / platform-protocol / conformance | 类型化效果、缓存、用量、角色与依赖矩阵 | 所有 DTO/校验器未逐行读完 |
| Core / Runtime | 操作 WAL、恢复、动态能力、自治、控制请求；F2 实测 | 未枚举全部调度交错 |
| workspace / storage | 锁、WAL、目录句柄、process/remote journal | 未模拟所有文件系统/掉电窗口 |
| context-simple / baselines / adapter / service | 旧字节版本、GC、蒸馏来源、冷读、服务协议；F1 默认配置实测 | 未遍历全部策略组合 |
| process / capability-process / tool-runtime | 退出确认、ACK、原生命令、文件修改与事实；F3 实测 | 非完整多平台工具矩阵 |
| provider / compose | 流式终态与身份、重试、缓存、环境接线；F4 实测 | 未测真实供应商收益 |
| tui / session / host | 显式配置、状态隔离、协议、endpoint 生命周期 | F8 仅静态，Web/图片尚未实现 |
| .NET / Desktop | 断线、队列代际、提交身份；F5 实际 ViewModel 夹具 | 未打开 GUI 做视觉/全交互验证 |
| eval / replay / scripts / workflows | 证据身份、只读重放、进程看护、构建/打包 | F6 静态；未跑旧付费实验 |

| 发现 | 本轮运行 | 结果 |
| --- | --- | --- |
| F1 | blob_version、blob_version_default | 两次退出 0，旧 checkpoint 读取 corrupt |
| F2 | remote_unknown、remote_recovery | dispatcher 与冷恢复复现退出 0，unknown → ack:failed → CompletedValue / Ready |
| F3 | WSL CommandChild、当前源码原生 process.run + watchdog | 两次退出 0，后代存活，随后清理确认 |
| F4 | Chat parser、正式 Provider + loopback SSE | 两次退出 0，冲突未标 invalid |
| F5 | 当前 Desktop 项目 ViewModel + 类型化错误注入 | 一次退出 0，身份丢失且重试换新 ID |
| F6–F8 | 源码、调用方与契约 | 仅静态，不标为执行通过 |

上述退出 0 表示探针复现了缺陷，**不是修复通过**。正式命令、耗时、退出码、stdout/stderr 在同名 JSON/log。所有运行只用本地、mock 或 loopback，没有真实供应商调用，也未打印凭据值。

审计夹具的初始失败原样保留：直接 rustc 混用 rlib 版本；恢复探针缺借用、非法 0 起始 epoch；loopback 探针离线新解锁遇到 yanked 依赖，改以仓库 Cargo.lock 为解析起点；C# 探针枚举名写错。它们不是产品缺陷，不冒充最终通过。

TB221 并行修复的验证独立记录，不算成本片重跑：所观察完整 Rust 运行退出 101，剩 3 测试/2 target；严格 Clippy、fmt 为 0；Python 664 项中 642 通过、22 跳过。随后 TB221 又修正并完整复验对应目标，其最终记录见 TB221 报告，旧全仓失败不能抹掉，定向通过也不等于重新全仓绿。本片没有重新全仓、完整 Linux、macOS 或远端 CI。

## 后续验收顺序

先修 F1–F3：旧快照读回原字节；未知远端效果跨重启保持栅栏；Linux 超时、取消及宿主退出后确认受管进程终态。随后修 F5 与 F4，保持未知提交身份、统一缓存冲突统计，再处理评测证据认领、目录持久化和 endpoint 清理。每项补对应反例回归后走既有 CI；不能通过增大重试、跳过 checksum、增加预算或重放 unknown 掩盖问题。

本片是跨模块风险审查，不是全部源码逐行审完或全仓无缺陷证明。APK 候选、原 Task、旧 unknown、真实成绩和冻结证据均未改动；准确的一次长任务完成、稳定供应商缓存收益仍需独立真实验证。
