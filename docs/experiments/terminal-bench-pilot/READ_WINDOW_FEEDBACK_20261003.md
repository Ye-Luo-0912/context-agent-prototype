# fs.read 参数值纠正反馈：离线生产切片

用户再次要求“继续”后，本片选定 TB68 实际轨迹中的反向读取范围、超过 400 行请求反复出现这一问题。已完成生产接线和真实 Runtime 行为回归；新增供应商调用 0。原 TB68 reward0、损坏证据和旧未知预约保持，本片不是新 benchmark，也不证明真实模型任务质量已经改善。

## 故障、读取范围与实现

[TB68 最终报告](TB68_RETRY_GATE_E2E_20261003.md)记录了反向范围后成功分块，以及超过 400 行读取复发。其统计有明确的脱敏损坏和派生限制；本片不从损坏原件恢复任务或重放工具。

完整读取了当前 `FsReadTool` 的 schema、参数解析、范围拒绝和文件打开边界，局部读取了直接 Core 错误转换、工具 registry、Runtime 失败持久化/下一决策接线及相关回归。不是全仓源码审查。当前 schema 已声明默认 200 行、最大 400 行及绝对 inclusive end；原范围拒绝经 Core 转成 failed tool output 后，模型只能收到拒绝字符串和“按 schema 改参数”的泛化提示。已有 schema-shape 修复提示不能表达 start/end 之间的业务约束。

[生产实现](../../../crates/tool-runtime/src/tools/fs.rs)现在在三类范围拒绝上返回既有 `ToolOutcome::Value` 的 failed output，类型仍为 `InvalidRequest`：

- 超过 400 行提供保留起始位置的有界建议，例如 1..620 → 1..400。
- 反向 end 提供从 start 开始的默认 200 行窗口，例如 501..200 → 501..700，明确 end 是绝对最后一行。
- 整数溢出不能构成安全建议时，只给约束并标记建议省略。

`argument_value_repair` 同时出现在模型正文和结构化 metadata 中，包含 `suggestion_only`、范围约束、`retry_arguments` / 省略标志。`read_performed=false` 明确此次没有打开文件。嵌套路径按 JSON 编码且最多 512 bytes，过长路径不回显建议；没有生成 path/revision/line_count/negative fact 等文件观察身份。原默认值、上限、分页、文件大小及隐藏/越界路径检查保持。

建议仅是失败反馈。RuntimeActor 仍选择下一决策；每次纠正调用重新经过 Core/schema/路径检查。本片没有自动执行建议、替换模型参数、重放副作用或增加独立重试调度器；已有传输重试门和预算不变。

## 已执行验证

[真实 Runtime 回归](../../../crates/agent-runtime/tests/range_repair_feedback.rs)使用 `BuiltinToolDispatcher`、Core read-only approval gate、真实 Workspace、`SimpleContextEngine` 和 event/operation journal。transport 为脚本夹具，离线不调用模型服务。

修复前同一回归实际失败：第一次拒绝到下一模型请求时缺少 `argument_value_repair`，断言失败，随后等待 TurnCompleted 超时，命令 exit1。修复后脚本从实际下一请求正文解码建议并显式发起 1..400，再显式读取 401..620；恰 1 次失败和 2 次成功 ToolFinished、4 次模型请求，原文件字节不变。checkpoint 只有一个 current task，completed 为空；普通 final 未持久关闭任务。显式 Context GC 后纠正反馈仍在 checkpoint 中，证明该夹具的保留接线，不证明 GC 性能或真实召回收益。

| 实际命令 | 结果 |
| --- | --- |
| `cargo test -p tool-runtime --lib tools::fs::tests --offline -- --nocapture` | 29 passed |
| `cargo test -p agent-runtime --test range_repair_feedback --test schema_repair_feedback --offline -- --nocapture` | 2 passed |
| `cargo test -p agent-conformance --test builtin --offline` | 5 passed |
| `cargo clippy -p tool-runtime --all-targets -p agent-runtime --lib --test range_repair_feedback --test schema_repair_feedback --offline -- -D warnings` | exit0 |
| `rustfmt --edition 2024 --check crates/tool-runtime/src/tools/fs.rs crates/agent-runtime/tests/range_repair_feedback.rs` | exit0 |
| `git diff --check -- crates/tool-runtime/src/tools/fs.rs` | exit0 |
| `python -B scripts/doc_consistency.py` | 13 live docs 结构/链接/toolchain检查通过，exit0 |

文件工具回归包含原分页/修订摘要/混合 EOL/文件大小检查，以及新增反向和超跨度建议、整数溢出、JSON 路径编码与长度界、missing/hidden 路径纠正后仍拒绝、拒绝不生成文件证据。conformance 经过真实 broker/catalog 执行；共享契约、crate 依赖方向未改。

## 更广检查的实际失败与环境边界

`cargo test -p tool-runtime --lib --offline` 实际为 **317 passed / 3 failed / 1 ignored**，不是全绿。三项均在本片未修改的 `supervision.rs`：

- `a_forgotten_entry_stays_recorded_and_is_reconciled`
- `reconcile_kills_a_child_the_parent_abandoned`
- `reconcile_kills_a_recorded_leftover_and_clears_the_ledger`

串行 `cargo test -p tool-runtime --lib supervision::tests --offline -- --test-threads 1` 仍为 **16 passed / 3 failed**，因此不能归为并发抖动。独立零供应商诊断使用已编译的未改 `agent-process` 库、自己创建并持有 handle 的 loopback ping 子进程，实际得到 `Unconfirmed { reason: "tree helper failed: exit code: 1" }`；按生产 helper 的 env/current_dir 调用系统 taskkill 输出 `ERROR: Access denied` / exit1。随后仅经自己持有的 Child handle 杀死并 reap 两个诊断子进程，均 exit1。证据位于 `target/read-window-feedback-20261003/process-cleanup-probe.log` 和相邻 probe source。

这确认当前受限 Windows 执行环境的系统 tree helper 拒绝；没有证明其他环境也失败。原恢复/清理逻辑保留 Unconfirmed 围栏，未把 root handle 的退出冒充整个进程树清理完成，没有为测试放宽权威边界。诊断首次手工 rustc 链接缺 native Windows 库失败，补用既有 Cargo build output 指出的库路径后才执行成功；早期构建失败没有创建子进程。

## 收口与剩余限制

开始时分支 main，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`；共享工作树已有其他未提交改动。本片只修改 fs.read 叶工具、增加范围反馈集成回归和本片文档，未暂存/提交/清理他人改动，未运行全 workspace CI。

本片已达到“范围错误可纠正、真实下一决策可使用、边界回归”的有限验收；更广工具检查仍有上述环境限制。GC 算法和阈值没有按 GC0 调参，反复非 repo 查询、业务 Stage A 问题和真实长期任务质量未在本片修复或验收。旧付费窗口、供应商重试门、裁判、候选、授权、未知成本及损坏原件保持；没有新收费窗口或自动恢复授权。

机器回执：[READ_WINDOW_FEEDBACK_20261003.json](READ_WINDOW_FEEDBACK_20261003.json)。
