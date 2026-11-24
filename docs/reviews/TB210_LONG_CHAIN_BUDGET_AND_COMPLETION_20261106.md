# TB210：长历史预算索引与已验证完成链路

2026-11-06，本地分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮改动基于共享工作树快照，未暂存或提交其他改动。

长历史准备已改为有界精确索引；192 组历史的本地中位耗时从 35.042 降至 1.74746 ms。实际长链测试先暴露了“数据已交付但停在待审阅”的目标表达缺口，加入显式已验证完成目标后，独立新 Task 在 30 次真实模型请求内完成 24 条数据交付、宿主校验和 Core 持久关闭。默认待审阅语义保持。

## 用户动作、原因与生产改动

| 实际触发 | 原因与处理 | 当前生产位置 |
|---|---|---|
| 长历史在充足发送余量下逐个尝试保留更多协议组 | 每个候选重复渲染整段；一次生成有界前缀成本和检查点回执成本，之后每个候选 O(1) 查询 | `agent-contracts/src/model_budget_index.rs`、`agent-runtime/src/budget.rs::retained_turn_exchanges` |
| 默认线程栈下完成记录回归发生 stack overflow | 制品摘要校验中的 64 KiB 数组跨 await 留在 Future；仅此缓冲区改为固定容量堆分配 | `agent-workspace/src/lib.rs::verify_sealed_digest` |
| TurnCompleted 已收到，但另一个任务完成事务尚未提交 | continue 状态未包含提交工作；沿既有 idle 门禁返回 `CleanupInFlight` | `agent-runtime/src/actor/turn.rs::continue_readiness` |
| 明确要求任务持久完成，却在模型声明 ready_for_review 后停止 | 原自治 API 的目标允许待审阅；新增宿主 API `enable_autonomous_execution_until_verified_completion`，显式目标下拒绝 Ready 并指导正常完成入口 | `agent-runtime/src/command.rs`、`actor/commands.rs`、`actor/autonomy.rs`、`prompt.rs` |
| 模型猜错 evidence_call_ids，继而引用控制报告拒绝本身 | 缺少可纠正的工作调用引用；反馈最近至多四个工作调用的 ID、工具名及成功标志；Ready 不再用控制反馈充当工作证据 | `agent-runtime/src/actor/autonomy.rs::recent_report_evidence` |

索引只借用不可变 TurnFrame，最多 8192 steps、1024 组、4 MiB 序列化正文；小窗口不构建索引，opaque continuation 和可能共享的原生读取正文回退原精确渲染。ASCII 在整体序列层舍入，保留 JSON 分隔符和 Unicode 计数。选取仍在第一个超限候选停止，不假定检查点回执成本单调。索引不是驻留、命中、权限或副作用重放依据。

显式完成目标仅改变 Actor 的停止条件，不能修改 Task policy、验收声明或 Core 权限。OperatorClosureOnly 下实际 task.complete 仍拒绝，可报告 needs_user_input；预算、未知效果、取消和恢复边界仍生效。重复配置同一目标幂等，启用后不能切回宽松目标；同实例恢复旧 checkpoint 不放宽目标、不退还决策或截止时间。现有 `--autonomous` 和旧 API 不自动启用新目标。

## 本地性能

release、每项七组配对样本，与 TB209 已优化的流式线性选择路径比较；所有保留结果一致。每组正文约 1152 字符。

| 历史组数 | TB209 线性选择中位 ms | 索引路径中位 ms | 减少 |
|---:|---:|---:|---:|
| 12 | 0.08500 | 0.08540 | 无改善，走小窗口路径 |
| 48 | 1.61168 | 0.33420 | 79.26% |
| 96 | 6.17868 | 0.61469 | 90.05% |
| 192 | 35.04200 | 1.74746 | 95.01% |

原始数据：[benchmark.json](../../experiment-evidence/tb210-long-chain-budget-index-20261106/benchmark.json)。其中另外 12 项消息预算测量沿用 TB209 对照，只作为既有实现回归，不能当作 TB210 新增收益。这里测的是本地准备成本，未证明模型响应或整个编程任务同幅度提速。

## 两阶段真实供应商结果

使用既有 DeepSeek Flash / Chat / non-thinking / 每请求最多 2048 输出 token。场景是 24 个不可预知 cursor/value 顺序节点，一次预设无副作用 temporary_unavailable、原生 report.json 写入、固定私有 Python 校验器、EvidenceRequired 完成门禁。

第一阶段的旧目标在实际 32 次请求后停于 model_ready_for_review：24 条数据和原生 verify.run 正确，但未调用 task.complete。一次报告混用进度和 disposition 被拒，两次引用猜错被拒，最终引用前一个控制拒绝的 Ready 被接受。Task 保持 Active、完成记录为空，整体验收失败，原 exit101 和全部数据保留。

修复后只使用原 64 请求/2M 输入/131072 输出的未用余量，创建独立的新数据、新 Task。第二阶段配置 32 请求及剩余 token/time 上限，未恢复旧 Task 或改写原结果。

| 事实 | 原目标阶段 | 显式完成目标阶段 |
|---|---:|---:|
| 模型请求 | 32 | 30 |
| 成功源节点 / 预设只读失败 | 24 / 1 | 24 / 1 |
| 原生文件写入 | 1 | 5，模型自行分段保存 |
| verify.run / task.complete | 1 / 0 | 1 / 1 |
| 控制报告错误 | 3 | 0 |
| 最终文件准确 | 是 | 是 |
| 持久任务已验证完成 | 否，Active | 是，Completed |
| 任务执行 ms | 39296 | 43508 |
| 上报输入 / 缓存输入 / 输出 token | 185761 / 147968 / 2842 | 197329 / 153216 / 3884 |
| 缓存输入比例 | 79.66% | 77.64% |

第二阶段的 Completed 经公开同实例 checkpoint restore 保持；对旧 Task 再次续行被类型化拒绝，未产生后继模型请求。Core task_completed 事件、checkpoint CompletionRecord、验收 coverage 和当前 verification 一致，完成正文与验证制品实际存在且摘要匹配。审计使用 Windows 长路径读取制品，避免仅凭引用字符串认定文件存活。

两阶段合计 **62/64 请求、383090 输入、301184 缓存输入、6726 输出**，unknown 为 0；62 个客户端最终请求摘要逐个匹配 relay，62 个 Core 主模型用量事件与供应商账本一致。两个账本均 closed、active0，无 transport 重发或输出恢复。按 2026-11-06 核对的[公开峰时费率](https://api-docs.deepseek.com/quick_start/pricing/)统一估算，第二阶段约 $0.018814，两阶段约 $0.034450；这是比较口径，非账户账单。

这是两个独立任务和新随机数据，不是同一 Native 的续跑，也不是供应商缓存或时延的随机配对实验。第二阶段更多分段写入、输入和耗时均有所增加，因此本轮不声称真实调用时延或费用下降。观察到的是缓存复用仍存在，以及已验证完成链路实际达到目标。

原始结果、用量及摘要核对见 [live-audit.json](../../experiment-evidence/tb210-long-chain-budget-index-20261106/live-audit.json)；原阶段在证据根目录，新阶段在 `segment-1/`，原 Task 保持 Active。

## 验证命令与覆盖

本轮 Windows/Linux 各执行 150 个不同定向测试：预算/契约/重装箱 57，自治 42，完成 36，缓存预算恢复 2，制品 9，提交可继续状态 1，长链正反例 2，提示容量 1。完成目标的最后一组改动后，双平台各重新执行受影响的 45 项（自治 42、提示 1、长链 2）；其他组的原始通过记录保留。没有执行全仓测试或远端 CI。

实际命令由证据目录中的 `run_checks.py` 固化，关键入口：

```text
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/run_checks.py windows main
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/run_checks.py linux main
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/run_checks.py windows target
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/run_checks.py linux target
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/run_checks.py windows target-clippy
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/run_followup.py --prepare
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/run_followup.py --run
python -X utf8 -B experiment-evidence/tb210-long-chain-budget-index-20261106/analyze_live.py
```

同目录还保留 `regression`、`artifact`、`readiness`、`fixture`、`clippy`、`clippy-extra` 和 release `benchmark` 的命令、stdout/stderr 与退出码。严格 Windows Clippy 通过。文档、选定文件格式和精确补丁重放记录在 `validation.json` / `FINAL_REPAIR.json`。

没有隐藏初始失败：默认栈溢出在隔离的改动前源码上复现；`-Zprint-type-sizes` 记录制品打开 Future 66320 bytes 及向完成链传播。未用增大线程栈作为修复。提交状态回归先红后绿。夹具曾有初始化顺序、能力声明及 coverage 域接线错误，均在供应商前修正；新目标测试也曾错误假设 task.complete 必然不出现在工具表，已改为真实调用被拒的行为断言。日志都保留。

## 审查及剩余边界

完整读取本轮新增预算索引及其测试、成本计数小模块、长链夹具和实测账本；对较大 Runtime/Workspace 文件读取改动函数、直接调用和相关回归，不是全仓逐行审查。复杂协议组、Unicode、完整回执、共享读取回退与非单调成本由执行回归支撑；供应商因果收益不从静态分析推出。

本轮只证明受控记录任务的真实工具执行与完成。下一步按用户授权，在有界供应商额度内继续带代码修改、需求变更和恢复的实际编程验证，保持每次结果、版本、权限及用量可追溯。跨进程自治预算对账和任意长任务质量不在本轮完成声明内。
