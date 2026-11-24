# TB269 主模型逐次请求用量对账

2026-11-19。工作树 `codex/tb194-bounded-continuation`，开工 HEAD `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。此前每个逻辑回合只记录一次重试汇总。缺少逐次持久回执时，多尝试决策只能保守地留在待核对状态。

每个逻辑派发沿用原操作 ID。Provider 在实际 HTTP 发送前等待 Core 记下尝试，退出时逐次写入供应商报告的用量。账本只保存任务、回合、操作、世代、尝试序号、协议和用量。Runtime 以常量大小的在途状态汇总输入、输出和缓存计数。事件投影保留缺回执以及日志写入故障。审计故障阻止后续发送，并保留已观察的数字供核对。[供应商发送与退出边界](../../crates/provider-openai/src/lib.rs) [Runtime 账本](../../crates/agent-runtime/src/actor/model_attempt.rs) [类型化契约](../../crates/agent-contracts/src/model_attempt.rs)

RuntimeActor 只为能核对全部尝试输入和输出的派发写终局预算回执。沿用原检查点序列、Task、回合、操作和决策身份做重启复核。任何一次缺回执时，已知用量只作为下界。假如中断早于逻辑派发的终局对账记录，即使个别尝试已持久化用量，该派发也保留在待核对状态。[单次汇总和预算交接](../../crates/agent-runtime/src/actor/turn.rs) [原预算恢复](../../crates/agent-runtime/src/actor/autonomy.rs) [运行状态投影](../../crates/agent-runtime/src/status.rs)

## Windows 原生会话实测

| 场景 | 经过的真实本地 HTTP 请求 | 日志与冷恢复观察 |
| --- | ---: | --- |
| 首次流收到用量后提前结束，第二次完整成功 | 2 | 按操作保存四条尝试事件，汇总一次 111 输入、24 输出、31 缓存输入 token。在持久终局回执与预算文件回写之间故障退出。新进程以原操作、已用一轮决策和原截止时间恢复；恢复本身未发送请求。 |
| 首次 HTTP 503 缺回执，第二次成功 | 2 | 汇总保留已报告的 80 输入、20 输出、24 缓存输入 token，整体用量未知。连续两次重开均保留 `usage_pending`，冷续跑请求被拒绝。 |
| 两次 HTTP 503，重试耗尽 | 2 | 两个退出记录都缺用量。连续两次重开保留 `usage_pending`，没有额外请求。 |
| 未知用量之后的下一轮决策完整结算 | 3 | 仅后一个逻辑派发出现终局账本回执。重开保留 `earlier_usage_unknown` 及已用两轮决策。 |
| HTTP 已到达本地端点，响应前强杀子进程 | 1 | 原日志保留唯一的 `admitted`，原操作与回合身份在两次冷打开中匹配，始终无额外请求。 |

故障注入另覆盖发送前和接收用量后的日志写入失败。前者拒绝发送，后者保留已观察下界并设置恢复围栏。协议协商测试验证 Responses 返回 404 后，Chat Completions 的 HTTP 请求有独立序号，首个尝试缺回执的事实仍可查询。[原生回归](../../crates/agent-tui/tests/named_sessions.rs) [故障回归](../../crates/agent-runtime/tests/usage_audit_failure.rs)

评估增加按原始事件计数的 `provider_attempt_admissions`。它涵盖中断前已准入的请求。用量按 `model_used` 汇总，遇到缺少逻辑汇总的请求会标注下界。低频的空摘要错误通过 `Box` 承载用量，降低 `AgentError` 的栈上尺寸。[评估投影](../../crates/agent-eval/src/metrics.rs) [错误契约](../../crates/agent-contracts/src/error.rs)

## 复验命令

Windows 最终构建的六个库目标通过 1,910 项，有 4 项既有忽略项。四个集成目标通过 24 项，评估指标通过 34 项，TUI 状态通过 23 项。全工作空间严格 Clippy、格式和文档检查通过。评估构建同时补齐了 `ProjectMemory` 效果绑定的类型映射。[效果分类](../../crates/agent-eval/src/platform_closure.rs)

```text
cargo test --locked --offline -j 2 -p agent-contracts -p provider-openai -p agent-runtime -p context-simple -p context-baselines -p agent-compose --lib -- --test-threads=3
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions -p agent-runtime --test usage_audit_failure -p agent-conformance --test dependency_boundaries -p agent-compose --test cache_routing_wire_acceptance
cargo test --locked --offline -j 2 -p agent-eval --bin agent-eval metrics::tests -- --test-threads=3
cargo test --locked --offline -j 2 -p agent-tui --bin agent-tui state::tests -- --test-threads=3
cargo clippy --locked --offline -j 2 --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

实测用本地 HTTP 端点和确定性响应完成。供应商实际计费、缓存收益和请求耗时需要真实端点测量。
