# 可执行任务队列

有效范围见 [CURRENT.md](CURRENT.md)。本文件是唯一执行队列；历史缺陷和验证日志保留在回执，不自动产生新任务。

## 当前可执行任务

### Headless 模型失败及时收尾（本轮真实任务发现）

真实小任务已跑通，但初次模型响应触发输出上限后，headless 一直等待总超时并返回 timeout。[真实记录与独立 localhost 复现](reviews/2026-09-14-live-small-task/REPORT.md)。

入口：`crates/agent-tui/src/cli.rs::run_headless`、`Drain::is_terminal/finish`，直接关联 Runtime 模型失败/usage/回合清理事件。结果：非重试模型失败在清理完成后及时返回正确失败状态，保留 usage；不要只见 Failure 就截断后续 ModelUsed 或将尚未清理误报完成。

验收：本地固定输出截断响应复现先失败后通过；有 usage 的失败、无 usage 的失败、取消/恢复围栏与普通成功不回退；不需要重新调用付费模型。本轮仅记录，尚未修复。

此前文档入口收口、A/B/C 集成与功能流程验证保持已完成。

收口依据：

- [文档迁移回执](reviews/2026-09-14-docs-entry-review-2b43186b/APPLICATION_RECEIPT.md)：稳定约定、当前事实、执行队列、路线和导航职责分离；state.json v2 与文档检查已落地。本次补齐 README 尾部残余状态来源、刷新 CI 事实并移除已关闭工单正文。
- [阶段旅程回执](reviews/2026-09-14-backend-review-6eda2474/STAGE_CLOSING_JOURNEY_RECEIPT.md)：A/B/C 行为回归与生产接线证据；其中 CI 运行中属于历史时间点，最新结果见 CURRENT。各环既有回归不等于单次真实模型端到端任务验收。

接手时先核对分支、HEAD 和未提交 diff；不重新实现已关闭修复，不把历史报告整份追加回队列。

## 条件任务与后置项

C3：真实供应商接受/缓存读写/总费用对照保持 NOT_RUN。本次用户优先要求跑通功能流程，已完成 [本机功能验证](reviews/2026-09-14-functional-validation-51e053ab/REPORT.md)；费用对照不在本次验收范围。后续成本实验使用固定任务和有界调用，单独记录供应商证据。本地 HTTP wire 验收只证明客户端接线。

后置：总历史元数据驻留分页与整体维护工作预算，按已知规模边界继续。出现实测瓶颈或新的用户目标后再选定可验收切片；GUI 功能、一般性排名研究和新的编排架构不自动开工。
