# E4：任务、证据与上下文的生产接线验收

日期：2026-10-15（Asia/Shanghai）。状态：**LOCAL_E4_INTEGRATION_DELIVERED，本地切片完成**。本次用户“继续”推进既定工程化方向；未新开付费窗，未恢复旧预算或向新 agent 导入旧裁判反馈。

E1 的有界需求图、E2 的必要原始证据、E3 的验证生命周期已在本地生产链路接通。本次 E4 修复了三个边界问题，并把它们放入真实 Native/HTTP、Core/broker、公共 checkpoint 恢复和双平台回归。真实付费模型是否能自主选择更好的路径、原题业务能否通过、费用是否下降，仍没有本轮新证据。

## 可观察问题与修复

| 问题 | 原行为 | 本次行为及生产位置 |
| --- | --- | --- |
| 无关调用被填入当前节点 | 当前焦点节点未执行或没有启动身份时，生命周期展示回退到“最近一次 Native 调用”，把无关基线的 op/program 显示在该节点下面 | 有焦点节点时只使用该节点关联的观察；缺少关联就保持 unknown，不借其他调用填空。没有焦点节点时才能显示不带节点的最近调用。[prompt](../../../crates/agent-runtime/src/prompt.rs:2568) |
| verify.run 包装丢失宿主事实 | 包装真实进程后，用空事实重建验证声明，丢掉底层已记录的启动身份、launch context、进程终态和输出诊断 | 保留底层 Native 事实，由原有宿主配方路径继续盖 verification/probe、观察时间窗和 source-mutation bound；子报告不获得配方或验收权威。[verify.run](../../../crates/tool-runtime/src/tools/verify.rs:169) |
| 恢复只验证格式，未验证证据关系 | 一个格式合法的 NativeInvocation 可以带另一 TaskId、错配的普通调用 ID/工具名或改绑的 session start operation | 在公开 decode 与 Actor prepare_restore 共用的 checkpoint 校验内拒绝不一致。检查全局观察、节点最新观察和原未解决观察；普通调用核对有界 call/tool，会话允许 poll ID 与 start ID 不同，但绑定原 start operation。[checkpoint](../../../crates/agent-runtime/src/checkpoint.rs:709)／[Task 关系](../../../crates/agent-runtime/src/execution/validation.rs:108)／[观察结构](../../../crates/agent-runtime/src/execution/validation.rs:547)／[会话关系](../../../crates/agent-runtime/src/execution/state.rs:2990) |

这些是本轮工程化接线发现并复现的问题；没有倒推声称它们就是旧 TB92/TB93 的唯一失败原因。恢复关系校验是结构一致性校验，不能认证一个任意快照或替代 Core 的 authority journal、恢复准入和 epoch 围栏。

兼容规则保持：同 Task 的祖先 Run 证据保留原身份，不重标为当前 Run；合法 256 字节调用 ID 与原 200 字符投影兼容；旧快照缺 invocation、basis、scope、片段快照时保持 unknown，原未解决失败仍保留。缺失 TaskId 不补造已测绑定。

## 实际链路验收

[新的 Native 回归](../../../crates/agent-tui/tests/native_fact_channel.rs:1309)运行真实 agent-tui、RuntimeActor、Core、进程工具和 WorkspaceOutputBroker，Responses 请求只发往 localhost 的脚本夹具。每次该用例有 **22 个 seed 请求和 2 个恢复请求**；这是本地协议请求数，不能当 token、供应商账单或模型自主质量指标。

| 场景 | 已执行的断言 |
| --- | --- |
| 先运行无节点基线，再提出需求图 | 实际后继 HTTP 中，新节点的 basis=unknown，未附上先前基线的 op；没有把“最近调用”当作当前节点执行 |
| 最终消费者失败，然后基线报告成功 | 原始 `expected=final observed=pre` 失败、原调用与 prior_unresolved 仍进入实际后继请求；reference 成功不清除交付失败 |
| 导入最终状态但没有验证报告 | 原 import 节点呈现 exit0_only；依赖关系保持提案语义，不变成另一套执行/完成门 |
| 新进程复核原失败 | delivery 范围显式 recheck_of 原失败；消费者实际拒绝旧状态，随后通过最终状态入口写入并读回文件，才输出正/负断言报告；另一次 fs.read 与宿主读取核对最终文件 |
| 证据关系 | checkpoint 内的 TaskId、真实调用 ID、完整参数 SHA、自然 exit0、报告分区与实际调用对应；公开 decode 拒绝把该真实快照中的启动身份改成另一 Task |
| 同 Task 公共冷恢复 | 保留原调用身份，生命周期标记 restored_runtime；通过既有 artifact.read 的 lineage/digest 检查取回封存输出，不重放写入 |
| 持久完成边界 | 普通 final 后 Task 仍未 completed，terminal/acceptance 没有被子报告或计划关系伪造 |

[Compose 回归](../../../crates/agent-compose/tests/native_fact_channel.rs:373)另走真实宿主注册配方、Core 操作身份、broker、Actor、下一个 ModelRequest 和公共恢复。成功/失败两个 verify.run 的 Task/Run/call/tool/完整参数 SHA、实际自然退出码、launch context 和 checkpoint 观察均保留。原精确配方语义、失败结果和旧快照缺观察的行为保持。它使用脚本 ModelTransport，不能称为真实供应商模型采纳。

## 本地验证结果

所有命令、完整日志与 SHA 收于[验收目录](../../../target/agent-engineering-integration-20261015)；[机器记录](AGENT_ENGINEERING_INTEGRATION_ACCEPTANCE_20261015.json)逐项列出回执和日志 SHA。

| 验证 | Windows | Linux |
| --- | --- | --- |
| agent-contracts / agent-core / agent-platform-protocol 库 | 215 / 163 / 54 通过 | 215 / 163 / 54 通过 |
| agent-runtime 库 | 545 通过，1 项既有忽略 | 547 通过，1 项既有忽略 |
| agent-runtime turn | 178 通过，1 项既有忽略 | 178 通过，1 项既有忽略 |
| tool-runtime 库 | 357 通过，1 项既有忽略；按既有 CI 双线程执行 | 359 通过，1 项既有忽略 |
| agent-tui Native | 15 通过 | 15 通过 |
| agent-compose Native | 4 通过 | 4 通过 |
| conformance 各组 | 16 / 11 / 5 / 3 通过 | 16 / 11 / 5 / 3 通过 |
| 全工作区所有 target 编译检查 | 通过 | 通过 |
| 受影响包 all-targets Clippy，warnings 为错误 | 通过 | 通过 |
| cargo fmt --all --check | 通过，共享同一份源码 | 同一份源码 |

实际命令包括：

```text
cargo test -p agent-runtime --lib --offline --locked
cargo test -p tool-runtime --lib --offline --locked -- --test-threads 2
cargo test -p agent-contracts -p agent-core -p agent-platform-protocol --lib --offline --locked
cargo test -p agent-runtime --test turn --offline --locked
cargo test -p agent-tui --test native_fact_channel --offline --locked -- --test-threads 2
cargo test -p agent-compose --test native_fact_channel --offline --locked
cargo test -p agent-conformance --offline --locked
cargo check --workspace --all-targets --offline --locked
cargo clippy -p agent-runtime -p tool-runtime -p agent-tui -p agent-compose --all-targets --offline --locked -- -D warnings
cargo fmt --all -- --check
```

Linux 在既有固定 builder 内 network=none、workspace 只读、Cargo offline/locked 执行；Clippy 使用现有匹配版本工具链，未安装新组件。精确 Docker 参数见相应回执。这些是本地验证，不是远端 CI、已提交 main 或所有运行环境的证明。

## 保留的初次失败

- `identity-red`：两个回归在修复前实际失败，分别接受了跨 Task 身份和错配 call_id；最终三个恢复回归通过，覆盖所有保留位置、会话原启动和兼容形态。
- `verify-wrapper-red`：实际进程成功，但包装后的 Native invocation 缺失；最终工具库和 Compose 接线回归通过。
- `context-binding-red`：未执行节点下实际出现了无关基线的 operation ID；修复后的单元回归与真实 HTTP 场景通过。
- `native-integration-first`：夹具把没有报告的 import exit0 误期望为 candidate_only。保持生产语义，修正为 exit0_only；初次失败日志保留。
- Windows 初次全并发工具库中 `session_wait_does_not_block_concurrent_stop` 触发原 2 秒超时；其余 356 项通过、1 项忽略。原阈值与生产代码未改，单例复测通过，随后按既有 CI 双线程整组 357 项通过。并发资源竞争可能相关，但本轮没有证明超时因果，也不宣称排除了所有调度抖动。

## 产物与保留边界

- 本轮相对另存的 E3 工作树只改 **8 个 Rust 文件**；524 份 before 副本与 **404 份既有报告/证据逐 SHA 保持**。完整差异在[独立派生 diff](../../../target/agent-engineering-integration-20261015/repair-source.diff)，不把此前共享工作树改动算作本次变更。
- [最终 ELF](../../../target/agent-engineering-integration-build-20261015/bin/agent-tui)：77,108,072 字节，SHA-256 `395ad6e077b1ccb9321930d0ac564e57f477d00d25ebdf686f7748498033addc`。固定原题镜像以只读挂载、network=none 执行 `--help` 成功；该项只证明 ABI，不代表又运行了原题或原裁判。
- 本轮没有修改公共 ContextEngine 接口、读取其私有存储或新增调度权威。TaskAnchor/ExecutionState/RuntimeActor/Core 的职责、六节点、原 512 字符观察和 1536 字符检查/证据块、4096 工具面估算额度保持。
- 完整读取了本轮差异，并局部读取了生产直接调用方、相关契约和恢复路径；没有把此次工作表述为整仓完整审计。
- 本轮供应商请求 **0**、新付费窗 **0**。旧冻结结果、未知用量、原 FINAL 与已停止监督保持；未提交、推送或创建 release/tag。

下一阶段是独立评价真实模型采用与原题业务成绩：观察模型是否选择适用的最终状态、执行同对象消费者路径并闭合原失败；再分开记录重复工作、模型 token 与供应商费用证据。此项需要当次明确的付费窗授权，不能从本轮工程化“继续”自动启动，也不能把这次脚本夹具成功外推成质量或降本结论。外部 DB/服务加载身份、长期连续覆盖和 Native 外部取消 ACK 仍不属于本次已证实结果。
