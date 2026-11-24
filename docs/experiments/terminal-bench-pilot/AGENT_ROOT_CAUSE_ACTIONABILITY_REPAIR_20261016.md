# 工具可调用性与当前失败证据根因修复（2026-10-16）

本轮已按用户“完成全部优化任务，并修复根本问题”及“继续”，在当前共享工作树修复 [TB79–TB94 审查](TB79_TB94_REGRESSION_CAUSE_REVIEW_20261016.md) 确认的两个 Runtime 根因，并完成本地 supplier0 验收。原题候选和原裁判未改，未启动新的付费窗。改动尚未提交，当前分支 main、HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。

## 实际故障与修复后的行为

| 实际故障 | 生产修复与验证 |
| --- | --- |
| 进程 schema 增长后，task.manage 在 TB94 仅 2/400 轮可调用；load 只保留目录状态，未改变下一轮选择 | 精简两份进程工具说明，参数结构和验证约束保持；同一 TB94 第32轮候选集合从 4644 降至 **4030 估算 token**，14 个工具全部可选，task.manage/context.manage 同时出现，4096 上限保留，余量66。 |
| 更大的显式加载工具可能继续输给更便宜的 task/context 偏好 | Actor 将既有 pending_loaded_tools 单独交给选择器；可选顺序为待调用显式加载、任务偏好、目录候选。整体输入预算的淘汰沿用相同顺序。真实 Actor 四轮验证 load→调用→结果交付→恢复普通上下文优先级，显式工具 schema 大于原偏好工具。 |
| 同节点最早失败长期固定为主见证，最新切换失败在原100轮夹具中出现0次 | 最新失败成为主见证，原失败保持；同一夹具修后最新失败 **100/100** 次可见，原失败50次轮换可见。原1536字符证据额度、512字符原始片段额度保留，另节点仍有呈现机会。 |
| 新会话正在运行时，旧未解决失败仍建议重复检查 | 当前观察先呈现 pending，保留 prior_unresolved 和失败计数，等待当前执行结果。旧失败不会因此被宣告解决，也不产生新的完成授权。 |

4030 是既有序列化估算器的工具层成本，未测量供应商真实计费 token 或费用下降。复核仍能用原捕获 schema 重现原4085选择结果，再只替换两个当前生产进程 schema；去掉 description 后，两者 JSON schema 与原捕获逐结构相等。完整 `agent.validation.v1` 示例、执行断言计数、正负成功、失败/未知非零退出、reference/candidate/delivery、最终消费者在导入/重启后的检查、recheck_of 与 Host/Core/judge 权威边界均保留。

显式加载继续受预算、schema准入和 Core 权限约束。超大或缺失工具不会被制造成必需工具；不能容纳时保留 typed schema_budget 省略。目录 load 的输出改为报告目录就绪并查看下一轮 TOOL SURFACE，避免承诺 schema 已经可调用。既有精确调用消费、结果交付和 turn 结束生命周期继续生效，任务自有需求及其 revision 不变。

## 代码位置与接线

- [surface.rs](../../../crates/agent-runtime/src/surface.rs)：`RoundSurfacePlan::build_for_decision`、可选分级、provider-budget 淘汰、完整生产工具组合及大工具边界回归。
- [actor/model.rs](../../../crates/agent-runtime/src/actor/model.rs)：把当前 turn 的 pending_loaded_tools 接到本轮计划；沿用 RuntimeActor、目录快照及既有租约。
- [capability/mod.rs](../../../crates/agent-runtime/src/capability/mod.rs)：首次/重复 load 的真实反馈。
- [validation_report.rs](../../../crates/tool-runtime/src/tools/validation_report.rs)、[process.rs](../../../crates/tool-runtime/src/tools/process.rs)、[session.rs](../../../crates/tool-runtime/src/tools/session.rs)：精简说明，保留根 schema 报告规则和参数约束。
- [validation.rs](../../../crates/agent-contracts/src/validation.rs)、[prompt.rs](../../../crates/agent-runtime/src/prompt.rs)：当前 pending 跟进、最新失败主见证、原失败配对/轮换、未关联失败原文引用。
- [validation_projection_tests.rs](../../../crates/agent-runtime/src/validation_projection_tests.rs)、[actor/surface.rs](../../../crates/agent-runtime/tests/actor/surface.rs)：组合回归覆盖最新失败/原失败/其他节点/运行后继，以及真实 Actor 大 schema load 生命周期。

## 已执行验收

所有以下命令在 Windows 当前工作树执行，均通过。受影响库及 Turn 的3项忽略为既有忽略，未解除忽略或放宽阈值。

| 命令 | 结果 |
| --- | --- |
| `cargo test -p agent-contracts -p agent-runtime -p tool-runtime --lib --offline --quiet` | Contracts215通过；Runtime551通过/1忽略；Tool357通过/1忽略。 |
| `cargo test -p agent-runtime --test actor --offline --quiet -- --test-threads=2` | 102通过。 |
| `cargo test -p agent-runtime --test turn --offline --quiet -- --test-threads=2` | 178通过/1忽略。 |
| `cargo test -p agent-compose --test native_fact_channel --offline --quiet -- --test-threads=2` | 4通过；真实原生子进程、Core、broker、Actor及后继ModelRequest组合。 |
| `cargo test -p agent-conformance --offline --quiet` | 16/11/5/3四组通过。 |
| `cargo clippy -p agent-contracts -p agent-runtime -p tool-runtime -p agent-compose --all-targets --offline -- -D warnings` | 四个受影响包所有target通过。 |
| `cargo check --workspace --all-targets --offline` | 全工作区所有target编译检查通过。 |
| `cargo fmt --all -- --check` | 全工作区格式检查通过。 |

另外运行原输入 supplier0 复核：`cargo run --manifest-path target/agent-root-cause-repair-20261016/repro/Cargo.toml --target-dir target --offline --quiet`。它直接编译当前生产选择器、逐字摘取当前证据函数、从真实 BuiltinToolDispatcher 取两个进程 spec；仅加载工具目录和临时工作区，不执行业务候选或模型。两次初始夹具编译错误为 new 返回 Result 未解包、compact 方法消费 ToolSpec；只修正夹具，首/次日志分别保留，随后通过，未改生产代码来迁就夹具。

文档保存后执行 `python -B -X utf8 scripts/doc_consistency.py`，并检查新报告相对链接、JSON及本次差异空白。命令结果与完整SHA保存在[机器记录](AGENT_ROOT_CAUSE_ACTIONABILITY_REPAIR_20261016.json)及 `target/agent-root-cause-repair-20261016/`。

## 保护与结论范围

对照 TB94 的524项源码冻结清单，本轮仅10个Rust文件变化；冻结副本524项逐SHA保持。406份旧报告、旧审查引用的18份来源、TB94停止收据中8份最终报告均逐SHA保持；原TB94成绩与 unknown 不改写。未提交、未启动远端CI、供应商调用0、业务候选修复0、自动监督/后继付费窗0。

完整阅读本次改动的选择/load/证据函数与直接回归，Actor调用链及证据生命周期为局部阅读；不是全仓审查。完成的是本地生产代码与接线验收。既有最终消费者检查及源码/状态变化后的待复核回归通过，但新模型能否实际修好序列、完成切换和通过原裁判仍未测量。本轮未重建/冻结新的付费交付ELF，没有新的业务得分或供应商降本结论；未来真实模型评价需要独立授权。
