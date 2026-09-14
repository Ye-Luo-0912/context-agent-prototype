# 当前事实与工作范围

本页是当前状态入口，不是历史流水账。执行任务及状态只维护在 [NEXT_TASKS.md](NEXT_TASKS.md)。旧报告中的“当前”只属于其固定基线。

## 已核对基线

上一轮远端核对源码基线：`4aaa8bea89336e2ec0fd21c76d04967814b24020`（2026-09-14，接手时 main，工作树干净）。采用本文前仍须核对实际分支与工作树。

远端 CI 已核对：[run 34788369834](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/34788369834) 绑定上述完整 SHA，七 job 全部 success，包含 Linux/Windows fmt、clippy、build 和测试，以及文档与 .NET 客户端检查。B2/C wire 实现提交 `44cdd6dd32216e7687b5e0b54806bae99b7742ad` 的 [run 34787650231](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/34787650231) 也已 success。前一轮回执中的“CI 运行中”保留为历史记录。

A1–A3、B2 调用方完整性与 C1–C2 wire 验收均已合入上述基线；此前阶段常规任务已关闭；真实小任务发现的 headless 失败收尾问题现已修复，见下方本轮验证。本次文档收尾的本地检查不等于这些新增文档已获远端 CI；也不从绿色 CI 推出全部源码逐行审查完成或真实供应商降本。

本次新增本机功能验证：源码 `51e053ab02504df98068f9ee28f8ed6e4a5a6daa` 的 7 个相关 crate 共 1,564 passed、0 failed、7 ignored；辅助进程重建后另复验 54 项通过。Windows、确定性模型和本地 HTTP 范围，详见 [功能验证记录](reviews/2026-09-14-functional-validation-51e053ab/REPORT.md)。这与上方远端 CI 是不同验证记录。

本次真实小任务：DeepSeek Flash 在隔离工作区完成链接校验模块提取与 URL 修复，第二次尝试后 13 项固定测试及 4 组外部独立检查通过。初次响应输出截断并暴露 headless 等到总超时的问题（现已由本轮修复关闭）；详见 [真实任务记录](reviews/2026-09-14-live-small-task/REPORT.md)。本次没有将示例产物应用到主仓库源码。

本轮修复基线 `7bd0da201f72442515754c987545285d3e46dcb8`：在 `codex/headless-output-budget` 完成失败清理后的 `TurnFailed` 终态、headless/TUI/replay 接线、输出默认与窗口校验、工作集预算重复扣除修复，以及预算停止 checkpoint 错误围栏。Windows 受影响套件 1,344 passed、0 failed、6 ignored，workspace 全目标 Clippy 与格式/文档检查通过。32K 配置下真实 DeepSeek 小任务一次完成（7 调用/38.37 秒，13 项固定测试与 4 组独立检查通过）。[修复依据与证据](reviews/2026-09-14-headless-output-fix/REPORT.md)；这是本机与真实小样本证据，不是本轮远端 CI。

## 当前范围

优先完成可持续执行、可纠正、可取消、可冷恢复、结果可核验的后端长流程。核心、上下文、GC、搜索、工具、最小平台与供应商 KV/Prompt Cache 同属主体。GUI 只维持必要兼容与正确性修复，不扩展产品功能。

工作线固定为：A 执行核心与工具；B 上下文/GC/搜索；C 平台/供应商缓存与成本。旧报告的 A/B/C 字母仅是历史别名，不能单凭字母推断本轮所有权。

## 已落地主体与限制

B1–B3（本轮 N01–N03）修复已进入 main：保护性卡片清理、pending owner 取消安全、卡片有界及哈希/结构校验。依据：[B 线回执](reviews/2026-09-14-backend-review-6eda2474/B_LINE_RECEIPT.md)。这些已修行为不原样重开。

A1–A3 与 C1–C2 原回执记录的是旧时间点的本地实现；相关代码已合入，A2 grace 遗留短路随后修复。原记录：[A 线](reviews/2026-09-14-backend-review-6eda2474/A_LINE_A1_A2_A3_IMPLEMENTATION.md)、[C 线](reviews/2026-09-14-backend-review-6eda2474/C_LINE_C1_C2_IMPLEMENTATION.md)。包含后续修复及 wire 验收的完整基线 CI 见上方。

B2 的调用方残余已关闭：hydration 完整性现在传播到 GC/reconcile（pending 未读时不可逆删除延期、search 不把未读页报成完整零命中），[回执与回归](reviews/2026-09-14-backend-review-6eda2474/STAGE_CLOSING_JOURNEY_RECEIPT.md)。

正式 `agent-host` 未指定策略时仍默认 Rolling；Dynamic 是可选实现。不能用 `state.json` 中旧的 dynamic 默认记录替代实际入口配置。配置依据放在 [CONFIGURATION.md](CONFIGURATION.md)，更改默认值属于单独产品决定。

尚不能宣称：无限历史热内存有界、全部源码逐行审查完成、供应商 KV 已实测降低任务费用。真实模型实验按预算和凭据条件执行，不阻塞无须模型的生产接线。

## 按需阅读

架构边界：[ARCHITECTURE.md](ARCHITECTURE.md)；上下文规则：[CONTEXT_LIFECYCLE.md](CONTEXT_LIFECYCLE.md)；恢复操作：[RECOVERY_RUNBOOK.md](RECOVERY_RUNBOOK.md)。只读当前任务相关部分。

历史报告及冻结证据保留原位置。`state.json` 已迁移为 v2 导航与来源元数据，文档检查脚本已同步；旧里程碑数据保留在归档快照，不参与当前派工。
