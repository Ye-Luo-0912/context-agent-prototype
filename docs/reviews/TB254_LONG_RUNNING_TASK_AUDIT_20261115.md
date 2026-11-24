# TB254 长任务续跑和运行效率审查

2026-11-15。工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。核对了运行时的检查点写入、保留和命名会话重开，事件日志的尾部读取和历史完成查询，以及这些路径的直接测试。对自主预算、有限次授权、JSONL 调度、Core 操作日志、Context 装包、工具索引和供应商缓存做了相关调用链抽查。本轮运行本地 Rust 测试和回环 HTTP 夹具，外部模型请求 0 次。

## 已复现并修复

| 优先级 | 最小复现 | 修复 |
| --- | --- | --- |
| P1 检查点成功回执可指向已删除的文件 | 保留上限为一，旧文件修改时间向未来移动一小时。写入成功后，立即按返回的文件名读取得到文件不存在。 | 本次保留清理优先保留它附在回执里的确切文件。其他历史文件仍按修改时间排序，复用目录枚举取得的大小。 [保留实现](../../crates/agent-runtime/src/checkpoint.rs) |
| P1 长日志中的合法 UTF-8 可让历史查询失败 | 将 8 MiB 尾部窗口的起点放在旧中文记录的 UTF-8 字符中间。旧代码在丢弃行片段时尝试解码，查询返回 UTF-8 错误。 | 日志写入队列为指定 run 提供已同步的字节边界。读取在队列外进行，按字节跳过旧行片段，保留恰好从行首开始的完整记录。完整行继续严格检查 UTF-8、JSON 和单行上限，后续写入不进入已捕捉的边界。 [尾部读取](../../crates/agent-storage/src/lib.rs) |
| P1 两次冷恢复可漏查已退出热表的完成记录 | 当前 Runtime 知道直接前驱，但任务的完成事件位于前驱的前驱。查询只搜索进程内记住的 run，误返回 `Unknown`。 | 从既有持久 `RuntimeRestored` 事件遍历有界历史。当前 run 优先，去重，最多 65 个分区。祖先日志缺失或窗口不完整时返回 `BeyondJournalWindow`。历史查询保持只读。 [历史完成查询](../../crates/agent-runtime/src/work.rs) |

这些修复保护单次检查点写入自身的回执和历史证据查阅。命名会话在重开时仍按逻辑检查点序列选最新。跨写入者的逻辑序列保留策略和按任务检索历史的索引仍有单独工作。

## 长期稳定执行的剩余优先级

| 优先级 | 当前缺口 | 验收方向 |
| --- | --- | --- |
| P0 把恢复诊断接到可处理的续跑路径 | 资源回收已经接通，Core 未结算操作会保持恢复围栏。自主预算恢复要求检查点与持久派发回执精确匹配。Runtime 对当前自主请求只在单次调用且供应商用量可确认时清除其待结算状态。已耗用但未可核对的请求或有限次授权会阻断无人值守续跑。 | 给恢复状态展示原 Task、操作和请求身份、最后确认阶段、可取证制品，以及允许的操作员动作。先用三种重启时机验证，分别覆盖请求派发前、发送后用量未知、确认用量后。决策数、原截止时间和已使用授权次数不回补。 [自主预算持久记录](../../crates/agent-runtime/src/autonomous_budget_store.rs)、[用量结算](../../crates/agent-runtime/src/actor/turn.rs)、[命名会话恢复约定](../AGENT_RUNTIME_SESSION.md) |
| P0 把准入时限延伸到执行和清理 | `timeout_secs` 用于下一次模型决策的准入时限。已运行的请求和工具分别等各自的超时或取消。原生 JSONL 主循环等待当前命令，命令处理期间的后续状态、审批和取消需等待同一循环。 | 给在飞模型、工具和 Context 操作传递剩余执行时限。清理使用单独的有界时限和类型化回执。让状态、取消和审批可在慢命令期间仍被接收，执行次序由原 Actor 保持。验收注入等待中的模型、验证和慢磁盘，记录取消确认 P95、超期工作时间及重启后的原任务状态。 [准入时限](../../crates/agent-runtime/src/autonomy.rs)、[JSONL 命令循环](../../crates/agent-tui/src/bin/agent-session.rs) |
| P1 让会话跨多个任务长期保持可写 | 静态代码显示每个 Actor 的自主预算表在 128 项后停止登记。TaskManager 会退栈已完成的热任务，当前预算表没有同样的退出路径。重开命名会话逐个读取、校验保留的检查点，进程 effect 日志也有固定记录上限。 | 先补 129 个顺序任务及多次重开测试。把可恢复预算、待核对用量与终态历史按权限和生命周期收口，保留终态原凭据。为检查点验证最新逻辑位置并有据复核历史引用，为冷完成查询建立可验证的按 Task 索引。保持损坏和容量耗尽可见。 [预算登记](../../crates/agent-runtime/src/actor/autonomy.rs)、[任务热目录](../../crates/agent-runtime/src/task.rs)、[会话重开](../../crates/agent-compose/src/sessions.rs)、[进程日志上限](../../crates/agent-workspace/src/process_journal.rs) |
| P1 优先减少达成验收所需的模型往返 | 现有按需工具、验证证据和缓存路由可在本地验证。大项目的语义索引仍需宿主生成覆盖和刷新。此前单个七小时运行中，模型调用等待占 87.1%，其中时间无法进一步直接归因于推理或网关。该比例只适用于那次运行。 | 以同题、同权限、同独立裁判做 100–400 次决策的故障注入对照。先减少同修订文件的重复读取、无增量的验证和无效决策。分别记录首 token、装包、工具 I/O、检查点、恢复时间及用量覆盖。按每个通过任务的时间与总成本评价缓存和压缩。 [历史耗时归因](TB184_LONG_TASK_LATENCY_20261029.md)、[现有索引和供应商缓存边界](TB248_INDEX_AND_PROVIDER_CACHE_AGENT_COMPARISON_20261114.md) |

建议把下一轮收敛到带原 Task 的故障注入场景。用一次长链验证和两次进程重开覆盖正常恢复、未知回执围栏、取消与独立验收。先把恢复时丢失多少工作量和是否有重复派发测清，再选择缓存、索引和调度的性能切片。

## 已执行验证

- Windows 和 Ubuntu WSL 都通过检查点 20 项、完成记录查询 4 项、自主执行与输入预算 61 项、原生命名会话 7 项、强杀恢复和依赖边界 7 项。存储库测试 Windows 41 项，Ubuntu WSL 40 项。命名会话中需要委派的 Linux 强杀场景在临时 systemd 用户 scope 单独运行通过。
- 两个平台另各通过 8 项长链、最终请求和缓存接线测试。长链夹具取齐 24 个节点，在一次读失败后完成独立验收并持久关闭任务。回环 HTTP 夹具重开同一任务时读取了新修订，过期结果对照被裁判拒绝。缓存接线用例验证线上的请求字段、路由和工具结果保留。
- Windows 与 Ubuntu WSL 的相关严格 Clippy、仓库格式和文档一致性检查通过。真实供应商端到端耗时、费用和数小时稳定性仍待使用同题同裁判验证。

```text
cargo test --locked --offline -j 2 -p agent-storage --lib
cargo test --locked --offline -j 2 -p agent-runtime --lib checkpoint::
cargo test --locked --offline -j 2 -p agent-runtime --lib review_completion_lookup_tests
cargo test --locked --offline -j 2 -p agent-runtime --test autonomous_execution --test input_budget_repacking
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions
cargo test --locked --offline -j 2 -p agent-compose --test crash_resume -p agent-conformance --test dependency_boundaries
cargo test --locked --offline -j 2 -p agent-compose --test long_chain_completion --test runtime_provider_efficiency --test cache_routing_wire_acceptance --test adaptive_cache_flow
cargo clippy --locked --offline -j 2 -p agent-runtime -p agent-storage --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机证据在 `C:\Users\Ye_Luo\.cache\codex-tb254-long-task`。包含三个修复前失败日志、双平台回归结果，以及 `linux-verification-host-crash.log`。
