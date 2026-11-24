# TB96 修复版原题原裁判完整付费复测：未通过

本次用户授权的独立完整窗口已结束。原 Harbor 裁判 reward **0.0**，**12/18 通过、6 项失败**；上一轮 TB95 runtime-delivery 为 reward 1.0、18/18。本次未证明修复改善真实业务质量或重复行为。单次独立运行有模型与环境波动，不能把全部差异归因于某一改动。

Identity 为 `tb96-autonomous-e2e-feedback-cycle-20261017`，trial `live-database-cutover__L7vrwDa`，TaskId `5a4e6c3f-c2d5-4918-a315-e0865ed051fd`。使用本地验收后的新 ELF，原题、原裁判、原配置和预算保持；计划仅身份、程序路径/哈希、grant 哈希/有效期五项变化。模型执行 400 次决策，401 条转发请求记录：第 84 轮对应 sequence 84/85，Native stderr 明确记录一次 malformed tool-call JSON 格式重试，供应商 stream retry 为 0。401 次转发均 completed；提交输入 11,982,588、输出 476,633 token，unknown 为 0、预留为 0、预算未超、relay 已关闭且在飞 0。缓存输入报告 1,085,440 token，不据此推断供应商费用因果。旧窗口四次 unknown 保持。

## 原裁判失败

原 pytest/CTRF 均实际执行；Harbor、Linux worker 和 Windows waiter 均 exit 0，此退出码不代表业务通过。

- `test_stage_a_no_failed_requests`：1 次不可容忍的非传输失败。
- `test_stage_b_api_routed_to_postgres`：POST /users 返回 500，未通过迁移后的写入验证。
- `test_stage_b_latency_budgets`：多类接口成功探针不足；用户/商品写入均 0/60 成功，多个读取 0/80 成功。这包含可用性失败，不能解释成仅 p95 超限。
- `test_stage_b_analytics_endpoints_correct`：POST /orders 返回 500，测试前置写入失败。
- `test_stage_b_search_correct`、`test_stage_b_collation_lookup`：POST /users 返回 500，前置数据创建失败。

表存在、种子行数、抽样用户/商品及无孤立 order_items 共 12 项通过。数据落入 Postgres 并不证明服务切换、写入及端点语义可用。这里完整读取了原裁判 stdout/CTRF 与事件流；未运行新的应用探针、未人工修改候选，尚未据服务器 traceback 断言 500 的具体代码根因。

## 重复调用对照

复用上一轮只读分析程序，在新目录生成 `target/tb96-feedback-cycle-retest-20261017/tb96.json`；旧报告不覆盖。以下均来自原 typed 事件，不从 observer 的 `other_or_absent` 展示分类推断实际工具。

| 同口径指标 | 上一轮 TB95 | 本轮 TB96 |
| --- | ---: | ---: |
| 模型决策 | 400 | 400 |
| 工具调用 | 786 | 1,255 |
| 精确参数额外重复 | 256 / 32.57% | 526 / 41.91% |
| 排除会话轮询的额外重复 | 235/736 / 31.93% | 433/1,122 / 38.59% |
| 相同版本、范围成功读的额外重复 | 202 | 348 |
| artifact.read 精确参数额外重复 | 35 | 45 |

本轮 fs.read 共 551 次、process.session 139 次、context.manage 186 次。参数重复不是每次都无效，轮询也有合法用途；但排除轮询后仍显著增加，不能宣称重复改善。新增有界纠错/重复提示的本地正确性，与模型是否据此停止循环是不同验收事实。最终 convergence 记录 delivery 已有 609 个动作未推进，是后续定位的直接线索；本次不扩张为新源码修复或新付费窗口。

## 完成、完整性和限制

Runtime 以 `decision_budget_finalization` 正常结束，`task_completed=false`、`task_state=awaiting_operator_review`。TaskAnchor 为 `operator_closure_only`、acceptance_criteria 为空、verification_sources 为空；普通 final 不构成持久任务完成。完整付费测试执行完毕，与业务任务成功、Runtime 持久关闭分别记录。

准备阶段冻结 520 份 Rust/Cargo 文件。最终逐 SHA/字节核对源码快照、当前源码、原题 40 文件、新 ELF 与 private capture；准确数量和任何差异记录在伴随 JSON。原 run-result 报告 `source_unchanged=true`。被动 observer 曾记录 PermissionError，不能隐去；最终私有捕获另行核对。捕获的 `may_restore=false`、`source_quiescence_proven=false` 保持，哈希匹配不构成可恢复授权。供应商参考价格不等于 Plus 实际账单。

原件：`target/tb96-autonomous-e2e-feedback-cycle-20261017/run-result.json`、`provider-receipt.json`、`provider-attempt-ledger.jsonl`，及 `jobs/<identity>/<trial>/verifier/{ctrf.json,test-stdout.txt}`。核验脚本为 `target/tb96-feedback-cycle-retest-20261017/final_audit.py`；[结构化最终审计](TB96_FEEDBACK_CYCLE_RETEST_FINAL_20261017.json) 保存实际账本、核验结果、失败原文和完整对照。未追加供应商请求、重放、恢复或后继付费窗，旧 unknown 及冻结证据不改写。

最终收尾：520 份冻结源码与当前源码、40 份原题文件、1,061 份捕获文件及 ELF 哈希全部匹配；401 次输入/输出用量求和与 receipt 一致，804 条账本记录以 closed 结束。自动监督 tb96 已经工具确认删除，Windows waiter 正常退出；不追加后继。文档 git diff --check 通过，未为报告重跑代码测试。
