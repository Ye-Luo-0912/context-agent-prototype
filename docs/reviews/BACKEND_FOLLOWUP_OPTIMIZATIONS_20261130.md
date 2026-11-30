# 复核交付与后端后续优化

本轮沿用后端复查的四个工作项。公开交付、业务记录核对、学习归档导入和复核恢复在同一 RuntimeActor 上接通。组合分支以 `9310b46b` 集成目标主线 `fa2b1e30`，精确验证候选为 `01ecf8b9`。[上轮问题与反例](BACKEND_VERIFICATION_AND_GAPS_20261130.md)

## 公开交付

场景回合将模型增量缓冲到公开投影。最终答复只交付结构有效的 `cases`。最后一次复核无有效公开正文时，可以保留同回合的公开草稿并标为未确认；没有可交付草稿时以前台可读的失败状态结束。公共 Host 和 CLI 的工具诊断也剥离内部复核参数，Core 原生账本继续保存完整操作事实。任务、回合与提交状态绑定后，重开审阅可查询同一 `scenario_review` 结果。历史审阅通过读时投影处理旧的内部信封。[公开交付验收](../../scripts/scenario_public_delivery.py)

## 业务记录与来源核对

显式声明的 `record.v1` 可从原始输入键选择当前源码版本中的记录，将产出字段追溯到该行提供的操作数，并核对指定条件与提前返回。输入指令中可以附加一个单独的 JSON 块。

```json
{
  "scenario_review_schema": "record.v1",
  "scenario_record": {
    "path": "pricing/stock.py",
    "table": "ITEMS",
    "key": "/0",
    "outputs": {"/grams": "grams"},
    "on_absent": {"error": "unlisted"},
    "guard": {"input": "/2", "field": "route", "op": "eq", "on_mismatch": {"error": "blocked"}}
  }
}
```

核验依赖完整可信的读取回执与匹配的文件摘要。支持静态 JSON 映射、单一 Python 数据常量赋值及其受限的比较条件。通用业务程序正确性仍由独立裁判评定。[记录绑定实现](../../crates/agent-runtime/src/scenario_record.rs)

## 学习归档与冷恢复

学习入口可以直接从两轮已封存的研究三组归档生成事件，原生答复、原裁判与逐笔结算都经过复核。每轮导入 13 条。归档文件的引用摘要与导入前保持一致，历史裁判和账本以原身份读取。[学习入口](../AGENT_LEARNING_SYSTEM.md)

复核安排前写入同一 Task 已结算的预算锚点，使用现有检查点机制直接抓取当前状态。复核已安排或已结算时，恢复继承原期限、指令和扣额，操作员显式继续后才发起新操作。已发包而用量未知的对照保持恢复阻断。[冷恢复验收](../../scripts/scenario_review_crash.py)

长期上下文的工作集和检查点表现用独立 Rolling 服务验证。容量脚本记录进程工作集、未压缩引擎快照、落盘时间和重启后首次内容投影延迟。不同任务分别校验，结论适用于测试负载与本地环境。[容量验收](../../scripts/rolling_context_scale.py)

## 原生结果

| 验收 | 结果 |
| --- | --- |
| 公开交付 | Windows 和 WSL Ubuntu 各通过 8/8。Chat 与 Responses 均覆盖 Host 实时订阅、`task.manage` 工具提交、畸形复核保留草稿和无可交付草稿。重开后的公开正文和核验状态匹配。 |
| 业务记录与其余复核 | 两个平台各通过 10/10。错误记录、错误提前返回、错误进位和越界来源行各触发第二次核验，脚本提供修正后分别通过独立裁判 5/5。窄窗口、过期来源与子模型限长场景继续通过。 |
| 复核中断 | 两个平台各通过 3/3。已安排对照账本已有 2 次请求，复核额度为 0。已结算对照已有 3 次请求及 1 次复核额度。两组显式续跑后分别新增 3 个有独立操作 ID 的已结算请求。已发包且用量未知对照保留 3 次尝试、2 次确定结算，恢复新增请求为 0。 |
| Rolling 容量 | Windows 上对 1、32、128、512、1,024 个 Task 各完成 12 次独立进程恢复。1,024 个 Task 的未压缩引擎快照为 2,608,311 字节，本机冷读、启动、恢复到首次内容投影的 p95 为 170.326 ms。恢复后进程工作集中位数 15,405,056 字节，所有聚焦对照按任务隔离。 |
| 两轮真实归档 | 共 26 条学习事件。分别验证了每轮 32 份冻结输入回执的字节摘要。历史实跑分数和扣减继续使用原归档。 |

最新 Windows 三组本地预演 6/6，每份终稿处于原生确认状态。本轮供应商请求为零。Windows 首次组合候选的 Responses Host 验收出现一次管道提前断开，同一二进制复跑通过，精确候选的完整矩阵再次通过。探针已补进程退出码诊断。冷恢复离线审阅读取检查点预算，最新已结算与待确认状态由重开的 Runtime 持久预算回执给出。

Windows 验收原始目录为 `D:/Users/Ye_Luo/APP/cap-evidence/sfol-20261130/verified`。三份二进制摘要见 `build-identity.json`，运行日志和命令见 `verification.json`。Linux 结果保存在 `D:/Users/Ye_Luo/APP/cap-evidence/backend-followups-linux-20261130/final`。学习归档核对见 Windows 证据根目录的 `learning-revalidated.json`。

Windows 工作区构建、全目标严格 Clippy 和依赖边界 3/3 通过。Windows Runtime 库 794 项通过，WSL Ubuntu Runtime 库 797 项通过，各有 2 项既有忽略。两端自治执行均为 57/57，只读子调查均为 8/8，学习回归均为 23/23。Windows 的历史评测脚本回归 9/9。

WSL Ubuntu 的 Host 冷续回归也通过。默认 Rolling 和 Dynamic 在原 12,288-token 场景中各通过独立裁判 8/8。Ubuntu 的八个阶段和源码快照校验均成功，证据记录在 `final/status.tsv` 与 `final/host.log`。
