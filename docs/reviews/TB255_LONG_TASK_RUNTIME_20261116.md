# TB255 长任务 Runtime 恢复、时限和效率

2026-11-16。工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。实施范围沿用 TB254 的四组优先级。[上一轮基线](TB254_LONG_RUNNING_TASK_AUDIT_20261115.md)

## 原任务接管

- 决策在模型派发前扣减。用量确认时，Core 同步写入用量和绑定到 Task、回合、操作及决策序号的回执。恢复只在原检查点序列、预算前驱和最后一条源 run 账目都对得上时补写预算。旧回执解码兼容，缺少证据时续跑保持围栏。[预算对账](../../crates/agent-runtime/src/actor/autonomy.rs)
- Core 的命名会话授权账本在放行前保存使用次数。凭据绑定完整的操作员授权配置。旧会话缺失、配置变更或过期时，单次交互审批仍可接管。JSONL 暴露已持久的预算阶段和受围栏影响的操作身份。[授权账本](../../crates/agent-core/src/approval/grant_uses.rs) [原生会话协议](../AGENT_RUNTIME_SESSION.md)

## 执行时限与清理

- 原任务截止时间转换为在途单调时限，覆盖主模型、工具、Context 维护和异步证明刷新。Context 把输入快照移入现有可取消操作。任务到期走原 Actor 的取消和回滚路径，已进入持久提交的事务按原事务结算。工具清理有自己的截止时间，逾期时保留操作身份和恢复围栏。JSONL 的状态、取消及审批可在普通命令等待回执期间处理。[Actor 循环](../../crates/agent-runtime/src/actor/mod.rs) [原生会话命令](../../crates/agent-tui/src/bin/agent-session.rs)

## 长会话与效率

- 热预算随已确认完成的任务退出。保留持久原账目。恢复检查点若会遗漏现有自主预算或重开热表中已完成的任务，拒绝该恢复。连续任务实测跨过原 128 项上限。新检查点头绑定逻辑序列与正文摘要，重开校验所有保留文件的完整性，已索引的历史文件只对选中的正文做完整反序列化。包含旧格式时仍按其兼容规则处理。[任务预算生命周期](../../crates/agent-runtime/src/actor/autonomy.rs) [检查点存储](../../crates/agent-runtime/src/checkpoint.rs)
- 任务完成位置索引按原 run 和 Task 查询，返回前读取原日志并验证位置、完整行摘要和身份。旧日志或失效索引回退到有界扫描。源码修订查询在既有候选上限内最多并行四项，按原优先级应用结果。缓存诊断一次遍历 JSON 输入，同时计算整段和各项指纹。模型用量单附上本机测得的请求耗时和首段内容耗时。[完成索引](../../crates/agent-storage/src/trace_completion.rs) [版本复核](../../crates/agent-runtime/src/execution/freshness.rs) [供应商诊断](../../crates/provider-openai/src/cache_diagnostics.rs)

## 验证与剩余边界

- Windows 实际启动命名会话，覆盖派发前中断、发送后用量未知与用量回执落盘后中断。分别核对原 Task、决策扣减、截止时间及请求数量。两次重开时逐步消耗同一有限授权，第三次调用转交审批。Context 摄入卡住后按原限期取消，恢复前一条指令及上下文。
- Windows 卡住的本机模型连接在约一秒到期。五次取消延迟为 1,027、1,021、1,016、1,018 和 1,018 毫秒，最近秩 P95 为 1,027 毫秒。15 秒验证配方在任务 3 秒到期后于 3,066 毫秒回收进程。阻塞输入快照的夹具验证状态与取消仍可处理。
- Windows 同一个 Runtime 顺序完成 129 项任务，再两次重开各完成一项。128 节点任务包含一次读取故障，134 次模型夹具决策后由独立检查器确认交付。重复的同条件验证复用了实际通过凭据。单次 Windows 夹具的交付阶段耗时 5.078 秒。
- 合成日志的完成记录位于 8 MiB 尾扫之外。重开后 32 次索引读合计 14.9 毫秒，一次有界尾扫 38.5 毫秒。截断原日志会使旧索引拒绝命中。这一组数来自单次 Windows 夹具。
- Ubuntu WSL 的启动与实例终止命令在有界等待内未返回。`x86_64-unknown-linux-gnu` 目标已通过 `agent-runtime`、`agent-storage` 全目标交叉检查。Ubuntu 实机和委派 cgroup 的本轮运行回归仍待补验。
- 外部模型请求零次。真实供应商命中率、费用和数小时稳定性仍待同题对照。旧 run 的历史搜索保留分区覆盖上限，进程效果日志的 65,536 条恢复上限仍待安全轮换。

## 复验命令

Windows 六个库目标共通过 1,542 项，命名会话与预备阶段活性目标通过 21 项，最终回合目标通过 221 项。自主执行、装包、长链、供应商回环和依赖边界通过另外 73 项。八个相关 crate 的全目标严格 Clippy、仓库格式及文档门通过。

```text
cargo test --locked --offline -j 2 --lib -p agent-contracts -p agent-core -p agent-runtime -p agent-storage -p agent-compose -p provider-openai
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions -p agent-runtime --test runtime_preparation_liveness -- --nocapture
cargo test --locked --offline -j 2 -p agent-runtime --test turn -- --test-threads=8
cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-core -p agent-runtime -p agent-storage -p agent-compose -p agent-tui -p agent-host -p provider-openai --all-targets -- -D warnings
cargo check --locked --offline -j 2 --target x86_64-unknown-linux-gnu --all-targets -p agent-runtime -p agent-storage
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

原始日志保存在 `C:\Users\Ye_Luo\.cache\codex-tb255-runtime`。供应商路由和自适应缓存的回环 HTTP 验收使用 `runtime_provider_efficiency`、`cache_routing_wire_acceptance` 和 `adaptive_cache_flow`。
