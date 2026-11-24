# TB223：TB222 审查问题修复（2026-11-09）

## 范围与状态

按用户指定次序修复 [TB222](TB222_REMAINING_AGENT_AUDIT_20261109.md) 的 F1–F8：先处理三个 P1，再处理提交去重、缓存统计及其他三个 P2。生产接线及 Windows/Linux 定向验收已完成。没有启动真实供应商窗口，没有暂存、提交、合并或创建 release/tag。

分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。结论针对当前共享工作树，不等于 main 或远端 CI。既有 TB221 修复、TB222 原审查及冻结实验独立保留。

## 已实施的行为

| 问题 | 生产修复 | 回归重点 |
| --- | --- | --- |
| F1 / P1：同 ID 正文被重外置覆盖 | 新正文以完整 SHA-256 写入不可变版本文件；使用同步临时文件与原子 no-replace 发布。checkpoint 的 checksum 精确选择版本。旧 FNV/无 checksum 检查点继续使用旧 locator 和原校验规则 | 默认与小缓冲配置均执行外置 A → Admit → 普通 GC 再外置同 ID → 新 Engine 恢复原 A，原字节及 Task focus 不变；新旧格式并存；多版本孤儿保持歧义，不按枚举顺序猜最新版 |
| F2 / P1：本地异常被记作确认 ACK | dispatched 之后的异常保留无 ACK 状态，并以 RecoveryRequired 传回；仅实际收到的 Value/EffectRequest 才记录 ACK。历史 Failed 标记保持 Ambiguous 和去重占用，直到可信新观察确认 | 真实 Dispatcher 返回可重试 Transport 错误，磁盘 WAL 重开后真实 Core 保持恢复栅栏、原 Task/operation/effect 身份及单次派发；收到的业务失败值保持已知结果；legacy Failed 不因重启变成功 |
| F3 / P1：Linux 离组后代漏清理 | exec 前安装继承的内核过滤器，限制脱组、新会话及相关 namespace 逃逸；清理使用严格整组终态检查，错误/超时不写 exit ACK，不提前释放监督 | 真实 Linux CommandChild 负向脱组与正常派生对照；正式 BuiltinToolDispatcher 的超时、取消及宿主 SIGKILL；按 PID 创建身份清理测试资源；冷开 Workspace 核对有/无持久终态的差别 |
| F5 / P2：未知提交丢失去重身份 | Desktop 按 EffectState/Retry 分类。OutcomeUnknown、Applied 或 QueryBeforeRetry 保留原提交身份，并查询精确 client_request_id＋payload digest；明确未执行结果才释放。ResumableSession 保留类型化错误事实 | 三种非否定协议错误均保留 ID、同目标重试复用 ID、精确账本确认后释放；NotApplied 释放；既有并发快照/断连/旧代际回归保持 |
| F4 / P2：缓存冲突进入命中率 | Chat 与 Responses 使用同一冲突构造器；保留首个原始冲突别名对和 sticky invalid 标志，跨累计帧/重试/序列化保留。冲突不进入命中率或可选缓存成本学习 | 两协议正式 Provider 的四个 loopback HTTP 对照；0/80、80/0、相等、缺省和显式 0；后续正常帧不能洗掉冲突；重试累计保留原计数而不重命名为 miss/write |
| F6 / P2：评测证据并发覆盖 | claim 阶段原子 mkdir 占用 repeat/attempt；失败在模型调用前传播。cell 最终写入者使用独占标记，JSON/事件文件一律 create_new，已有证据拒绝覆盖 | 16 并发 claim 在任何证据写入前得到 16 个已占用目录；重写已存在文件报错且旧字节不变；真实 bundle 写入和读取回归 |
| F7 / P2：发布缺目录屏障 | Unix 对新建目录链及正文/卡片发布目录执行 fsync，并传播失败；失败不确认外置/卡片完成，重试检查同一不可变版本 | 发布后注入目录同步错误，确认返回失败；恢复后幂等重试；正文与 cards 两路径分别验证 |
| F8 / P2：Unix endpoint 清理缺对象身份 | 只把确定的 ConnectionRefused 当作 stale；未知 probe/metadata 错误保留对象。全 bind/serve/unlink 生命周期持有该路径的排他租约；退出前核对 socket 的 device/inode/uid，并持有 listener 资源 | FD 耗尽、拒绝访问、暂时失败均不 unlink；probe 中替换对象与退出前替换为新 socket/普通文件均保留替代对象；确认 stale 的对照仍可清理；租约跨代际串行且锁 inode 不被删除 |

F1 的 reconcile 和 Storage GC 已接上新版本布局，保留恢复根保护下的所有必要版本，合法删除按 ID 回收该条目的版本组。多个无主版本只保留一个待定候选，遇到歧义立即释放正文候选内存，不累计同 ID 的全部正文副本。空删除计划不扫描整个 store。

F3 的边界是**阻止脱组**：正常 fork/exec 后代可运行；受管 Linux 命令的 `setsid/setpgid` 以及相关 namespace 操作被拒绝，clone3 返回 ENOSYS，使支持回退的库使用受检查的 clone。该限制已出现在 process.run/process.session 说明中，不把它描述为完整 POSIX 行为或任意脱离式服务的支持。过滤器校验 syscall ABI，安装失败拒绝 spawn；继承语义参考 [Linux 内核 seccomp 文档](https://docs.kernel.org/userspace-api/seccomp_filter.html)。Windows Job 路径保持其独立保证。

F7 的目录 fsync 保证适用于支持该操作的 Unix 文件系统；文件同步与目录项持久化的区别见 [Linux fsync(2)](https://www.man7.org/linux/man-pages/man2/fsync.2.html)。Windows 仍使用文件同步及原子发布，未在这里声称 std::fs 提供同等目录掉电屏障。未做断电或内核崩溃实验。

## 同一任务的执行与完成验证

已执行的 Windows 场景分别记录，不拼成一条不存在的真实任务：

- 原生 `agent-session` 命令在同一 Task 内取消、保存、恢复、继续，决策扣减、deadline 与 owner 均不回退。
- 原生长目标经过 132 次决策和一次中途传输失败，保持单一 Task、已用决策额度及 1 条未报告用量事实，拒绝执行被截断的调用，最后由 Core 验证并持久完成。HTTP 对端为本机夹具，不作真实费用推算。
- 长依赖链经历失败读取、正确交付、可信验证及模型完成提议；提前完成的负向对照拒绝，完成态恢复后不重新进入执行。
- 主机 T7 在同一个测试进程中关闭旧 Runtime、重新组合新 Runtime，恢复原 Task 后继续交付并由操作员关闭；这是新 Runtime 的冷恢复，不冒称新的 OS 进程。

未知远端效果的场景要求**继续保持恢复阻塞**，不以假 ACK 或自动重放换取完成。上述机制通过不等于真实模型一次长期任务准确完成，也不证明缓存降本。

## 验证记录

| 实际检查 | 结果 |
| --- | --- |
| Windows `cargo test --offline -p context-simple --lib -j 2 -- --test-threads=2` | 540 通过，含一万轮 Context 压力用例、新旧版本读回、版本歧义及发布屏障失败 |
| Windows contracts 全库 / conformance | contracts 284 通过；conformance 各目标 16 / 11 / 5 / 3 通过 |
| 远端屏障与磁盘恢复 | Workspace 7、Runtime capability 29 通过，含未确认异常、legacy Failed、可信失败值和真实 Core 冷开恢复 |
| Provider 全库 | 235 通过、3 ignored；四次新增 loopback HTTP，外部供应商 0 |
| Desktop 提交身份 / 全客户端套件 | 定向 10 通过；完整 143 通过、1 真实供应商链路按既有规则跳过 |
| 评测 bundle | 11 通过，含 16 并发目录认领、已有证据不覆盖、真实 cell 写回读取 |
| Windows 原生会话 / 已验证长链 / 主机冷恢复旅程 | 13 / 2 / 2 通过；长链的付费变体 ignored |
| Linux `agent-process --tests` / 正式原生清理 | 全测试目标退出 0；新增脱组负向对照通过；正式超时、取消和宿主死亡 2 项通过，并核对冷开效果状态 |
| Linux Context | 默认/小缓冲 2、目录屏障 2、legacy 1、缺失 store 删除 1 通过 |
| Linux endpoint / 原生会话 | endpoint 6、operator_session 13 通过 |
| Linux MCP / Context 服务 | MCP 单元 32、进程集成 26、e1 1 通过；Context 服务单元 11、read-window 1、完整进程契约 20 通过 |
| 严格静态检查 | Windows workspace/all-targets 与 Linux 受影响包 all-targets Clippy 均退出 0，`-D warnings`；格式检查退出 0 |

本地原始命令、退出码、耗时和日志位于 `target/tb223-audit-repair/`。Windows 主记录为 `windows-final-validation.json`，完整 Context/contracts 与 conformance 见 `contract-context-final.json`，末次补验为 `closing-windows.json`、`last-static-validation.json`。Linux 主记录为 `linux-final-validation.json`，补验为 `closing-linux.json`、`linux-interfaces-final.json` 及 `linux-context-service-closing.log`。C# 与其他专项分别见 `dotnet-final.log`、`evidence-claims.log`、`desktop-submit.log`、`provider-cache.log`。

阶段记录区分失败与后续通过：原物理布局断言失败见 `context-all.log`，第一次格式失败见 `workspace-fmt.log`；服务契约曾把版本化文件名当成纯 UUID，首次 19/20 的失败保留，改为针对实际版本文件注入故障后 20/20。夹具编译/路径错误另见工具输出及相应阶段说明，不算产品缺陷或最终通过。部分同名专项日志由后续运行更新，不宣称所有调查日志均为不可变归档。旧 TB222 冻结反例未修改。

两次主要验收窗口均对 625 个 Rust 源码/manifest 文件做前后哈希核对，窗口内无漂移；最后的小范围 Unix 租约、说明文字、缺失 store 删除及服务夹具补验分别有独立结果，没有把旧编译结果当成全仓一次绿跑。

主要生产位置：

- [Context store](../../crates/context-simple/src/store.rs)：版本发布、精确读取、reconcile、Storage GC 与目录屏障。
- [Capability Dispatcher](../../crates/agent-runtime/src/capability/mod.rs)、[remote journal](../../crates/agent-workspace/src/remote_journal.rs)：未知结果及 ACK 恢复语义。
- [Linux group boundary](../../crates/agent-process/src/linux_group.rs)、[process child](../../crates/agent-process/src/command_child.rs)、[native terminal barrier](../../crates/tool-runtime/src/tools/mod.rs)：内核边界与清理终态。
- [Desktop ViewModel](../../apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs)：提交身份与精确账本核对。
- [ModelUsage](../../crates/agent-contracts/src/model.rs)、[Chat parser](../../crates/provider-openai/src/sse.rs)、[Responses parser](../../crates/provider-openai/src/responses.rs)：原始冲突证据与统计边界。
- [Evaluation bundles](../../crates/agent-eval/src/bundle.rs)、[Unix host endpoint](../../crates/agent-host/src/lib.rs)：证据认领及端点对象生命周期。

## 边界

本片关闭 F1–F8 的所选故障切片；不能恢复修复前已被覆盖且没有备份的旧字节，也不能替对端补造确认。进程/远端日志既有生命周期上限、跨进程预算接管、分发包的入口/源码身份以及 TB219 Web/图片仍按各自事实保留，未从本片扩成新的产品或付费任务。没有宣称全部源码逐行审完、全仓一次绿跑或远端 CI 通过。
