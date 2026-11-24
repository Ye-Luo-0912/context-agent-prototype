# TB280 长任务可靠性与冷恢复复用

本轮完成 [TB279](TB279_RUNTIME_LONG_TASK_LIVE_VALIDATION_20261120.md) 实跑暴露的三个改动。Windows 原生 Node 验证实际执行，模型累积预算拒绝带有耐久的停止结果，冷恢复可复用仍有效的读取正文。工作树 HEAD 为 `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。

## 生产接线

- **Windows 验证。** 宿主仅为已声明的字面 `node --test` 文件列表绑定绝对 Node 启动路径。带 npm 生命周期钩子、其它脚本语法及 pnpm、Yarn 配方保留原命令语义。配方 ID 和确切 argv 来自同一宿主目录，沿用 Core 审批、进程监督和验证事实。宿主启动失败报告 `process_launch` 和 OS 错误，测试退出仍走独立的结果路径。[配方发现](../../crates/tool-runtime/src/verification.rs) · [启动事实](../../crates/tool-runtime/src/tools/process.rs)
- **预算拒绝与终态。** 新 profile 选项 `OPENAI_TRUST_RELAY_STOP_REASONS=1` 将预算停止头绑定到直连 literal loopback HTTP 的确切请求 URL。确定的 429 累积预算拒绝进入 typed `RunInputBudget` 等分类，第一条拒绝停止重试。普通 429 沿用现有传输策略，未知用量仍由原账务路径结算。成功提交屏障增加可选的任务和回合身份。只读 `work/snapshot_with_turn_result` 在原快照上投影最近的耐久结果，以快照水位为界查阅有限日志，覆盖不足返回 `Unknown`。旧 `work/snapshot` 继续使用原线形。[Provider](../../crates/provider-openai/src/lib.rs) · [终态投影](../../crates/agent-runtime/src/turn_result.rs)
- **冷恢复正文与当前覆盖。** 任务检查点有界保存封存的原生读取引用。沿用文件哈希复核和上下文预算，已变、缺失、超限或摘要不符的正文跳过复用。可选引用在用户指令、验收证据和任务笔记之后保护。Rolling 投影保留可信文件版本和范围，识别已随本次请求提供的正文。已变源码的历史观察标注为旧版本。模型继续能按需读取缺失范围或显式要求复查的文件。[检查点读取引用](../../crates/agent-runtime/src/execution/body_cache.rs) · [复核](../../crates/agent-runtime/src/actor/revalidation.rs) · [请求组装](../../crates/agent-runtime/src/prompt.rs)

## 同题复跑

保留原始库存对账夹具、裁判、三条操作者指令、16,384 token 窗口、Go 模型、路由及中继准入上限。新会话从相同的 1/20 初始结果开始。提交后在真实文本流中投递纠偏，原先两项读调用均未派发。暂停后强杀宿主，新宿主恢复同一 Task、原回执和第一段的耐久结果，解除暂停前未发出下一次请求。

| 指标 | TB279 | TB280 |
| --- | ---: | ---: |
| 已结算供应商请求 | 37 | 21 |
| 输入 token | 468,610 | 257,606 |
| 输出 token | 8,145 | 9,883 |
| 冷恢复后的成功读取 | 24 | 6 |
| 冷恢复后的同路径、参数、正文重复读取 | 22 | 0 |
| Windows 原生验证通过的调用 | 0/3 | 3/3 |
| 第二段耐久终态 | `TurnFailed` | `TurnCompleted` |
| 冻结裁判 / 同断言的环境复算 | 19/20 / 20/20 | 19/20 / 20/20 |

三次 `verify.run` 均实际启动进程，各通过五个公开测试。冻结裁判唯一未通过的仍是权限模式禁用 `fsync` 时的原子替换。保留冻结结果后，在隔离副本使用普通 Node 复算同样断言，唯一变化是该项通过。账务核对确认 21 次均已结算且在途和未结为零，余额扣款为 0，Go 额度扣减为 0.01830907 美元。表中性能覆盖这一对真实试验。

## 核验

末版 Windows 宿主的可控回归通过五个场景。未改文件的冷读正文只投影一次。外部修改后未重新注入旧正文，历史观察显示旧版本。正常的预算拒绝只收到一次本地请求，耐久终态可在另一个宿主查回。终态刷盘前后的故障点退出分别报告 `Unknown` 和已知预算失败。原生双工回归通过八个场景，另验证默认和 Dynamic 上下文对外部改写的处理，两组均通过独立裁判 8/8。

真实复跑版与末版二进制各自保留。末版进一步约束直连中继、让可选正文保护排在必要证据之后，并缩短读取提示以保留原有的长度回归。末版使用相同的可控回归验证这些边界。实跑和离线记录位于 `C:/Users/Ye_Luo/.cache/codex-tb280`，`evidence_index.json` 对照了原试题和预算身份、二进制摘要及已结算台账。

末版 Runtime、provider、协议、Context baselines 四个库共 1,069 项通过、5 项忽略。Tool Runtime 库测试 417 项通过、6 项忽略。宿主、CLI、重放及评测目标通过带测试目标的编译检查。受影响的宿主和库通过严格 Clippy。

```text
cargo test --locked --offline -j 4 -p agent-runtime -p provider-openai -p agent-platform-protocol -p context-baselines --lib --no-fail-fast -- --test-threads=4
cargo check --locked --offline -j 4 -p agent-host -p agent-eval -p agent-tui -p agent-replay --tests
cargo clippy --locked --offline -j 4 -p agent-host -p agent-runtime -p provider-openai -p context-baselines -p tool-runtime -p agent-platform-protocol --all-targets -- -D warnings
python -B scripts/doc_consistency.py
```
