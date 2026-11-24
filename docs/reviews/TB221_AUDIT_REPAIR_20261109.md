# TB221：TB220 审查问题修复（2026-11-09）

## 范围与当前状态

用户明确要求修复刚刚审查的问题，本片接续 [TB220](TB220_AGENT_REPOSITORY_AUDIT_20261108.md) 的 F1–F6；不从更早报告扩展新功能。开工分支为 `codex/tb194-bounded-continuation`，HEAD 为 `50bccd2086bb7a6cce6adb7638635bb74440f027`。实现位于已有大量未提交改动的共享工作树；未暂存、提交或合并。本片保留 TB220 原审查结论与失败证据。

F1–F6 的生产修复和必要复验已完成。Windows 全仓运行暴露的最后三项失败属于两个测试目标；修正后两个目标均已完整复验通过，严格 all-targets Clippy 和格式检查也通过。全仓那次命令的退出码仍保留为 101，未在补验后再次重复整套，因此不宣称最终源码经历了一次退出 0 的全仓运行。所有验证使用本地、mock 或 loopback 服务。

## 修复行为

| 审查项 | 已实施的行为 | 回归依据 |
| --- | --- | --- |
| F1：恢复根解析失败后可能误删正文 | SimpleContext 的 State 与 spill 清单均须成功解析；失败返回 Context 错误，由 Runtime 标记恢复根不完整并延后物理删除 | 在校验完整的 checkpoint envelope 内损坏 Context 计数，确认恢复和根枚举拒绝；生产根收集与 store reconcile 保留正文；恢复合法检查点后仍能读取原字节 |
| F2：内联验证阻塞与取消超时丢失跟踪 | 所有主机证明刷新使用 Actor 之外的既有 proof 通道。旧 `defer_proof_refresh=false` 配置和 `--defer-proof` 参数继续接受，但不再选择内联等待。取消先安装原有 Core 代际栅栏，再等待清理；5 秒超时保留 JoinHandle，返回 RecoveryRequired，并阻止输入、继续、任务切换、恢复及完成。只有匹配原 turn/generation 的清理结束才解除等待，迟到 PASS 不提交 | 默认配置下慢验证时 status 可响应；取消超时后不启动新决策；已排队纠正保留并在清理结束后恢复；shutdown 保留 Actor 等待实际清理，未确认时不宣称成功 |
| F3：MCP 未确认清理仍返回停止成功 | 不确定 reap 保留 ProcessSupervisor；stop 返回 RecoveryRequired，保留 poisoned client 作为清理 owner，不发布 Stopped；重连先确认旧进程退出，discovery 清理未确认则拒绝返回可用 adapter | 既有 forced_reap_outcome seam 证明 stop 报错、owner 保留、重连与 restart 额度均未启动；解除故障后可确认停止 |
| F4：Python 配置键错接 | 会话白名单复用 `tool_runtime::PYTHON_EXECUTABLE_ENV`，正式键为 `AGENT_PYTHON`；无人消费的 `AGENT_PYTHON_EXECUTABLE` 不再被接受 | JSON、env_file、显式覆盖优先级、environment plan 与实际 Python resolver 的拒绝回退行为 |
| F5：真实工具 schema 超预算 | 压缩 process.run、process.session 和共享验证报告说明，保留参数约束、报告字段、执行语义及权限边界；不提高 schema 总预算 | 真实 builtin process/control 工具组合保留 task.manage/context.manage，满足原有 64-token 余量断言；含 skills 与不可用 closure 的组合随既有测试覆盖 |
| F6：既有 CI 红测 | 补完整 service-tier 预算 fixture；移动测试模块后的 now_ms；目录回归验证无损解码与仅一份正文；输出上限测试承认原有三次有界新决策；原生检查验证当前报告语义与恢复边界；修正状态投影和慢订阅夹具 | 对应 Rust/Python 测试、严格 all-targets Clippy、全仓格式与文档检查 |

### 原生验证红测中进一步定位的生产缺陷

`ExecutionState::invalidate_validation_checks` 曾比较两个可选 session ID。两边均为 None 时，比较仍为相等，因而无关的一次性进程退出也被当成受检运行目标退出。现在只有实际存在且匹配的 session ID 才生成 RuntimeTargetChanged；缺失身份和不同身份均不能构造同一运行目标。新增五组身份边界回归，真实原生消费者集成继续验证清理后交付、原始失败保留与冷恢复。

状态投影也不再把已完成、仅待后续持久化 barrier 消费的 checkpoint prepare 句柄永久标为 CleanupInFlight；在途 model 明确投影为 TurnRunning，真正未完成的清理和提交仍拒绝继续。主机旅程使用原有真实写入、审批、纠正、取消和冷恢复流程验收。慢订阅测试则以可取消的受控模型固定在实际模型操作阶段，避免随机取消到必须恢复的提交阶段；没有放宽生产提交门禁。

原生生命周期夹具还混用了旧会话检查与最终文件消费者的同一个 check ID。当前契约会保留旧 ID 对应的运行目标终止依据；新的一次性检查不能把该会话变回有效。夹具现在预先声明这两项不同的实际检查，最终按 ID 核对新文件消费者的原生启动身份与未失效依据，同时断言旧会话仍失效，冷恢复后两者继续保持保守状态。未改变生产运行目标绑定规则来抹掉终止依据。

## 验证记录

| 实际命令 / 目标 | 结果 |
| --- | --- |
| `cargo test --offline --workspace --no-fail-fast -j 2 -- --test-threads=2` | 退出 101；20 个 crate 均纳入，3 项失败位于 Runtime 库和 native_fact_channel 两个目标。其余目标完成；不是最终源码的一次全仓绿跑 |
| `cargo test --offline -p agent-runtime --lib -j 2 -- --test-threads=2`，修正后完整目标复验 | 退出 0，708 通过、1 ignored；包含含 skills 的真实工具预算组合、恢复根保护和身份边界回归 |
| `cargo test --offline -p agent-tui --test native_fact_channel -j 2 -- --test-threads=2`，修正后完整目标复验 | 退出 0，21 通过；包括真实 Native 子进程、文件交付、旧失败保留、目标生命周期和冷恢复 |
| 全仓运行中的 Runtime `turn` 目标 | 210 通过、1 ignored；包含默认后台证明、慢取消清理、关停跟踪、排队纠正及输出上限恢复 |
| `cargo clippy --offline --workspace --all-targets -j 2 -- -D warnings` | 退出 0，在最后的源码修改后执行 |
| `cargo fmt --all -- --check` | 退出 0，在最后的源码修改后执行 |
| Python 三个现行 CI 套件，`PYTHONUTF8=1`、`PYTHONDONTWRITEBYTECODE=1`、`python -B -m unittest discover -s <suite> -v` | 主套 571 通过 / 22 skipped，v3 40 通过，v4 31 通过；合计 642 通过 / 22 skipped，664 项 |
| 文档一致性、CI shard 覆盖、`git diff --check` | 通过；未改 CI 分片或放宽预算校验 |

原全仓三个失败的原因分别是含 skills 时离原 64-token 余量还差 1 token、新增身份回归未先登记观察，以及原生夹具混用了两个不同实际检查的 ID。对应修复为继续缩短工具说明、补齐测试登记、明确两项检查及其独立身份；没有删除失败断言、增加预算或使旧终止会话重新有效。

命令、退出码和耗时位于本地 `target/tb221-audit-repair/`：全仓原结果为 `workspace-final-validation.json`，两项完整目标补验为 `runtime-lib-final.json` / `native-facts-final.json`，Python 为 `python-ci-validation.json`，文档检查为 `doc-validation.json`。原始日志按相应名前缀保留。Rust 全仓检查前后对 620 个源码/manifest 文件记录哈希；其间追加修改的三个文件是身份单测夹具、process.run 说明和原生生命周期夹具，均由上述后续目标复验与最终静态检查覆盖，未把两次源码当作同一份。

调查过程的失败保留：初版新增 shutdown 测试存在 Rust 所有权编译错误，已修正；未设置 CI 规定 `PYTHONUTF8=1` 的 Python 首跑出现四项 GBK 解码错误，按既有 CI 环境重新执行。它们不被写成最终通过，也不据此放宽产品预算或修改冻结实验。

主要生产位置为 `context-simple/src/checkpoint.rs::recovery_item_ids`，`agent-runtime/src/actor/{turn,mod,lifecycle}.rs` 的证明执行/取消/关停与准入，`agent-runtime/src/execution/validation.rs::invalidate_validation_checks`，`agent-capability-process/src/mcp.rs` 的 reap/stop/reconnect，`agent-tui/src/operator_settings.rs::provider_key`，以及 `tool-runtime/src/tools/{process,session,validation_report}.rs` 的工具说明。均位于 `crates/` 下。

## 证据边界

这是围绕已确认问题的源码修复、生产接线与行为验证，不是重新逐行审完所有源码。新增慢清理与 MCP 故障使用受控注入，没有制造真实不可杀进程。原生测试的模型对端为本机夹具，不能替代真实任务质量或供应商缓存收益测量。未启动新的付费窗口，未改变旧 Task、unknown 或冻结候选；本轮未声明 Linux 全套或远端 CI 结果。TB219 原生 Web/图片仍是后续功能方向。
