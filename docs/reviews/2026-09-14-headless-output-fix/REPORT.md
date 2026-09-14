# Headless 失败收尾与输出预算修复回执

日期：2026-09-14；Windows / Rust 1.97.1。起始源码 `7bd0da201f72442515754c987545285d3e46dcb8`，分支 `codex/headless-output-budget`。本轮源码修复与 [设计依据](DESIGN.md) 对应；不是只增加实验上限。

## 已完成

- Runtime 在失败 usage 与清理结算完成后，经 Core durable barrier 发出 `TurnFailed`。headless 正确返回 `failed/model_output_limit` 或其他类型化失败，不再等待总超时；TUI 同样不把 Failure 诊断误当清理完成。
- 失败日志/usage/输入结算/终态落盘失败时进入 `RecoveryRequired`。轮次预算停止也等待所需 checkpoint；保存失败不会返回可恢复的 exit 2。
- 通用输出默认由 4096 调为 `min(16384, context_window / 4)`，保留显式较低值并检查数值/窗口范围。本机忽略文件 `eval.env` 仅将 DeepSeek 输出上限由 4096 改为 32000；模型、协议、凭据及其他设置不变。
- 输出预留只扣供应商窗口，输入工作集 cap 不再被重复扣除：32K 输出、128K 供应商窗口、24K kernel 输入 cap 时仍保留上下文预算。系统、Focus、TurnFrame、工具开销和最后的 wire guard 继续生效。
- 新终态不代表任务完成、不推进 replay 的成功恢复屏障；截断工具参数不执行，不新增自动重放策略。

## 已执行验证

```powershell
cargo test -j 2 -p agent-runtime -p agent-tui -p agent-compose -p provider-openai -p agent-contracts -p agent-platform-protocol -p agent-conformance -p agent-replay -- --test-threads 2
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python scripts/doc_consistency.py
git diff --check
```

最后一轮受影响套件 **1,344 passed、0 failed、6 ignored**，退出码 0：[测试日志](evidence/final-validation.log)。6 个 ignored 均为既有 live-provider 验收；本轮真实任务另列下方，没有把 ignored 算成功。workspace 全目标 Clippy 退出码 0：[日志](evidence/final-clippy.log)。格式、文档和差异检查通过。跨 crate 辅助进程以 `cargo build -p agent-process` 显式重建后，`agent-conformance --test adapter_fault_matrix` 另复验 11/11 通过（不加进主套件计数），见 [构建](evidence/fixture-build.log) 与 [复验](evidence/fixture-recheck.log)。

反例先于生产修改执行：[headless 原失败](evidence/red.log) 超过 3 秒仍不返回；[预算原失败](evidence/budget-red.log) 的 ContextQuery 预算为 0。两项修复后通过。中途一次 Windows rustfmt 文件映射锁错误在重试后消失，最终 fmt 检查通过；测试 harness 的 JSONL 空行处理已修正。

关键新增覆盖：

- 有 usage 的截断、无 usage 的截断、重试耗尽后仍带 retryable 原因的失败：usage 恰好一次且在终态前，回合没有被伪装成成功。
- 日志终态 flush 被 gate 卡住时，不可见 `TurnFailed`；释放后才可见。flush 或 usage append 失败时只进入恢复围栏。
- 真实 `agent-tui` 二进制经 production provider 连接 localhost：Chat（有/无 usage）与 Responses 的截断均及时失败；Chat 完整但截断终止的工具参数也不会 dispatch。检查 wire 的默认 16384、显式 8 与显式 32000。
- 轮次预算下 checkpoint 目录不可写：返回 recovery_required，不返回可继续状态。
- 新事件的序列化/replay 以及原取消、恢复、预算和普通成功回归通过。

## 修复后真实任务

使用既有 DeepSeek Flash / Chat 配置，输出 32K、Dynamic Context，16 主模型轮/180 秒的单次上界，调用 [verify_live.py](verify_live.py)。新隔离工作区采用上一轮完全相同的链接校验重构与 URL 修复任务，起点 **9 通过、4 失败**。

**本轮首次运行成功：7 次模型调用，38.37 秒，exit 0。** 模型自行修改两个源文件、运行 verify.run、检查差异；固定 pytest **13/13**、外部独立检查 **4/4**。测试和无关函数未改，未发生越界写入；没有手工替模型改产物，也没有自动重跑。

见 [运行结果](evidence/live/result.json)、[外部验收](evidence/live/verification.json)、[产物](live-deliverable/scripts/doc_links.py) 与 [源码/二进制清单](evidence/live/manifest.json)。任务状态为 `awaiting_operator_review`、`task_completed=false`，不冒充操作员持久关闭。

本轮主模型报告 input 82,517、output 8,546、cached input 60,160 tokens，0 transport retries，13 次维护无 compaction。此数据不用于推断降本或模型总体质量。

真实运行在主体修复后执行；之后补上的最后一处 checkpoint 等待错误检查由本地故障回归及最终全量受影响套件验证，没有再重复供应商调用。运行清单保存当时全部生产源文件哈希；最终生产源文件哈希见 [summary.json](summary.json)。

## 交付与限制

已同步 CONFIGURATION、EXECUTION_MODEL、ARCHITECTURE、CONTEXT_LIFECYCLE 与 COMPATIBILITY。历史失败实验及上限保持原样，本轮证据独立保存。导出前以实际凭据字节扫描，未发现秘密；没有将 eval.env 纳入版本控制。

本机验证不代替新提交的远端 CI；本轮未执行 Linux cfg 分支或 .NET 套件。真实任务仅一个模型/一个隔离样本，不是费用对照或大型任务成功率证明。通用默认不是对任意供应商硬上限的自动发现，较小输出能力的模型仍须显式配置合适值。

保存的文本统一为 UTF-8/LF；pytest 基线日志去除行尾空格。运行时清单哈希对应原始文件，保存副本的哈希见 `files.sha256.json`。
