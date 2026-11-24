# 桌面端权威对话历史：可行性评估（2026-11-10）

范围：评估「重连/换客户端后仍能看到同一任务完整对话」所需的 host 侧接口。结论基于当前工作树
（`apps/Agent.Desktop`、`crates/agent-host`、`crates/agent-platform-protocol`、`crates/agent-runtime`）
与一次真实运行的产物，不修改生产代码。

## 现状：host 侧有哪些可用的历史数据

| 数据源 | 位置 | 是否含对话正文 |
|---|---|---|
| 事件轨迹 `traces/<run_id>.jsonl` | 工作区 `.focus-agent/` | **否**。实测 97 条事件只含 `user_message_accepted`、`tool_started/finished`、`model_used`、`context_*` 等结构化事实；`assistant_message` / `model_delta` 是 live-only，不落轨迹 |
| 操作日志 `authority/operations.jsonl` | 同上 | 否。只有操作/效果/回执身份，没有模型文本 |
| 检查点 `checkpoints/*` | **agent-host 不写**；只有 `agent-session` 的 state dir 有 | 可能含回合帧，但宿主侧不存在该目录 |
| 内存中的 Runtime | 进程内 | 只有当前回合的 `TurnFrame.steps` |

即：**当前没有任何持久化的对话正文**。客户端缓存（`%LOCALAPPDATA%\FocusAgent\transcripts`）是目前唯一能回放消息文本的地方。

## 三种方案

### A. host 侧转录日志 + 新协议路由（权威、跨客户端）

1. host 在收到 live 事件时，把「用户消息 / 助手正文 / 工具摘要」追加到
   `<state>/transcript/<task_id>.jsonl`（有界：单任务最近 N 条、单条最大字节、写入失败不影响运行时）。
2. 在 `agent-platform-protocol` 增加只读路由 `work.transcript`（请求：task_id + 上限/游标；响应：有界行数组）。
3. host 实现该路由，从转录日志读取并分页返回。
4. 客户端把返回行映射到现有 `TranscriptRow`。

代价：改共享契约（按仓库约定需集成人收口）、新增持久化面与磁盘配额、需要处理 redaction（模型文本可能含敏感内容）。
收益：跨机器/跨客户端一致；不再依赖本机缓存。

### B. 客户端本地缓存（已实现，非权威）

- 覆盖：同一台机器、同一账户；不跨客户端，不跨机器。
- 已知边界：只记录本客户端观察到的行；不受 Core 保护，损坏即丢弃。
- 适合作为「离线回放」的兜底，不替代 A。

### C. Core 侧转录投影

把转录作为 Core 的受信记录写入事件日志，再由 host 投影。语义最重（要定义它和任务完成、审批、证据的关系），
不建议为了 UI 回放引入。

## 建议

- 短期：保留 B（已上线），把 UI 的空状态与「本地回放」标识写清楚，避免用户误以为是服务端历史。
- 中期：按 A 做一个独立切片，先只读、只回放、不改完成语义；契约改动单独评审。

## 附带发现（与历史无关，但同批验证中暴露）

- `work.task_detail` 在 `agent-host` 上持续返回失败（界面显示「任务详情：读取失败（unavailable）」），
  客户端与宿主都实现了该路由，失败原因尚未定位（可能是请求校验或宿主侧未持有该 task 的详情）。
  该问题在引入本轮自动选中修复之前就存在（此前显示「未选择任务」只是因为从未触发读取）。
