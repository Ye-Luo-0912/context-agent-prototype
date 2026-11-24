# TB238 IPC 取消与回合提交边界

## 复现和原因

用 Windows 上真实 `agent-host`、命名管道及 `InteropSmoke` 的 .NET 客户端重新复现了 TB236 报告中的 `work.recovery_required`。默认动态 Context 的持久日志先记录第 17 条 `assistant_message`，随后在第 19 条记录 `TurnCommitFailed(phase=after_model_maintain)`，第 20 条记录 `RecoveryRequired`。错误理由是 `turn commit interrupted during after_model_maintain`。这个理由出现在维护 worker 已确认停止而必需提交被主动中断的分支。

同一条链还用真实 `agent-context-service` 做了有门控的旧版与新版对照。侧车代理只暂停首个 `AfterModel` 请求，客户端等该请求进入后再取消。旧宿主触发上述恢复围栏。新宿主在侧车仍暂停时明确拒绝取消。放开侧车后，原回合写入一个 `TurnCompleted` 和其持久提交标记，用量日志只有一条。证据保存在 Windows 临时目录 `codex-tb238-ipc-probe/evidence` 下。

## 修改

- RuntimeActor 在处理 IPC 和 JSONL 的取消请求时先校验 Task 与 Turn 身份。若该回合已进入最终提交，保留现有提交 owner 并返回类型化拒绝，Core generation 和清理操作均不变。IPC 的错误为 `work.turn_commit_in_progress`，取消动作的状态为 `not_applied`，禁止自动重试。JSONL 返回 `commit_in_progress` 和回合身份。
- 正在执行的回合仍走原取消屏障。精确请求身份不匹配时返回当前身份。底层显式中断、真实维护故障和落盘错误继续按现有恢复规则处理。
- .NET SDK 根据结构化错误识别该结果。工作台显示已拒绝取消并刷新快照。全套测试还暴露了并发刷新丢失的问题，定向复现用一个未返回的旧快照阻塞读取，再交付取消拒绝，旧实现错过补刷。现在只有开始实际读取的调用才消费补刷标记，旧请求完成后会补读一次。

## 本地验证

```text
cargo test --locked --offline --no-fail-fast -j 2 -p agent-runtime -p agent-host -p agent-tui --test actor --test turn --test host_e2e --test host_process_variant --test named_sessions --test operator_session -- --test-threads 2
cargo clippy --locked --offline -j 2 -p agent-runtime -p agent-host -p agent-tui --all-targets -- -D warnings
cargo fmt --all -- --check
dotnet test clients/dotnet/Agent.Client.Tests/Agent.Client.Tests.csproj --filter Category!=PaidProvider
python -B scripts/doc_consistency.py
```

Windows 和 Ubuntu WSL 分别通过 360 和 362 项 Rust 定向测试，各跳过 1 项。公开路由回归用同一个 `AfterModel` 门控验证两种真实结局。放行成功走到持久提交，放行后返回存储错误时保留恢复围栏。原有 `AfterTool`、`AfterModel` 强制中断以及仍在执行模型时的取消测试通过。双端严格 Clippy、格式和文档检查通过。

两平台各通过 144 项 .NET 非付费测试。Windows 修复后额外运行 32 次无门控的真实命名管道互通，均返回 `NoActiveTurn`，每个回合都有持久提交标记。正在提交时的拒绝由上述真实 Context 门控对照覆盖。验证使用本机 demo 和夹具，真实供应商请求为零。
