# TB237 命名会话的自主预算恢复

## 实现

`agent-session` 在取得命名会话锁、配置好自主策略后，为 Runtime 启用自主预算持久化。Core 的权威日志仍验证恢复的检查点前缀，RuntimeActor 仍负责回合和决策。预算文件绑定原 Task、Core 日志身份、主模型配置和操作员预算策略。恢复采用原开始时间、原截止时间和已扣减计数，保留原始运行身份以核对旧检查点。

Runtime 在进入模型准备前持久扣减决策额度，在主模型派发前持久记录操作 ID。单次请求的输入和输出用量都有明确回执时，Core 先写入用量事件，Runtime 再更新预算记录。已扣减但未派发的决策可从匹配的检查点续跑，已扣减的额度仍占用原预算。预算记录只在匹配回执的检查点上恢复执行权。更新的派发记录、部分用量、无法独立证明完整用量的多次发送和未核销请求都保留围栏。

预算文件有大小上限和校验和，先同步临时文件再原子替换。恢复前验证文件、任务身份和原策略。读回失败或证据不匹配无法获得预算接管。保留有账本的旧任务文件，以便仍受保护的检查点能够核对原记录。已发请求缺证据时，已恢复任务的状态和制品仍可读取。 `steer` 和 `continue` 会在指令维护之前拒绝，显式检查点可直接捕获已有状态。

重开有检查点的命名会话时，进程内计数的有限次授权暂停装入。就绪消息报告 `withheld_finite_grants`。同类调用可走现有逐次审批。Core 独立管理待决授权、效果身份和未确认副作用。

## 验收范围

- 真实 `agent-session` 子进程在持久扣减后、第一次主模型发送前退出。HTTP 夹具应收到零请求。重开后的第一次新决策沿用已扣减额度和原截止时间。
- 真实隔离会话在已完成回合和持久检查点后被终止。两次重开使用同一个 Task、制品和原预算，重开后的新回合必须实际到达本机模型夹具。
- HTTP 夹具收完请求体后保持连接，子进程随后被终止。没有用量证据的请求应在连续两次重开后阻止续跑，夹具不得收到额外主请求。
- 重开时改变决策上限应拒绝接管。有限一次的进程授权先实际执行一次，重开后同类调用应进入逐次审批。
- 单元测试覆盖较旧派发回执和篡改预算记录的拒绝。

## 本地验证

```text
cargo test --locked --offline --no-fail-fast -j 2 -p agent-tui -p agent-runtime -p agent-host -p agent-storage -p agent-compose --lib --test named_sessions --test operator_session --test autonomous_execution --test host_process_variant --test turn -- --test-threads 2
cargo test --locked --offline --no-fail-fast -j 2 -p agent-runtime -p agent-tui --lib --test named_sessions --test usage_audit_failure -- --test-threads 2
cargo clippy --locked --offline -j 2 -p agent-runtime -p agent-tui -p agent-storage -p agent-compose -p agent-host --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

Windows 和 Ubuntu WSL 的扩大回归分别通过 1126 和 1132 项，各跳过 2 项。扩大回归后修正了用量事件与预算回执的失败边界。Core 已记账后，即使预算回执写入失败，Runtime 也保留该操作的记账标记，并继续保留预算恢复围栏。定向回归向同一个操作重复提交用量，确认只发出一条用量事件。最终版两端分别通过 724 和 726 项定向测试，各跳过 1 项，包含每端 5 项真实命名会话进程回归。双端严格 Clippy、格式检查和文档一致性检查通过。

本轮范围是 Runtime 的自主决策、复核次数、传输恢复次数和原截止时间。真实供应商扣费、维护调用的独立用量、未知请求的人工对账流程、有限次授权额度的持久接管仍需要独立实现或验收。缺少持久预算回执的旧会话保留读取路径。测试使用本机 HTTP 夹具和本机短命令。
