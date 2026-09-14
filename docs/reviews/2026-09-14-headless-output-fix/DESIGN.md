# 输出预算与失败终态：修复依据

审查日期：2026-09-14；起始源码 `7bd0da201f72442515754c987545285d3e46dcb8`，工作树干净。用户明确要求参考主流 Agent 后修复已复现问题，并设置合理 token 上限。

## 一手资料与取舍

| 来源 | 已核对的做法 | 本项目采用的部分 |
|---|---|---|
| [Claude Code 环境变量](https://code.claude.com/docs/en/env-vars) | 输出默认/上限随模型变化；不识别的模型名使用 32,000 默认，超出模型上限会收紧；增加输出预留会减少可用输入窗口 | 输出必须有足够空间，同时不能把任意模型都当成支持同一个上限 |
| [OpenCode transform.ts](https://github.com/anomalyco/opencode/blob/228e9095ba3988a02664c3816cb51f98584e86c2/packages/opencode/src/provider/transform.ts) | `OUTPUT_TOKEN_MAX=32_000`，`maxOutputTokens` 取模型输出上限与请求上限的较小值 | 本机 DeepSeek 编码任务采用 32K；保留模型配置和显式覆盖，不建供应商专属 Runtime |
| [Codex App Server](https://learn.chatgpt.com/docs/app-server) | 客户端等待回合终态；`turn/completed` 的状态区分 completed/interrupted/failed，失败含错误信息 | 将错误诊断与清理后的失败终态分开，客户端等待后者 |
| [DeepSeek Chat API](https://api-docs.deepseek.com/api/create-chat-completion/) | thinking 默认启用；当前文档的思考模式默认输出预算高于 4K；输入与生成 token 共同受上下文窗口限制；length 表示生成被截断 | 保留既有 thinking/协议配置，仅调整输出预算；截断不作为网络重试，不执行部分工具调用 |
| [GPT-4o mini 官方模型说明](https://developers.openai.com/api/docs/models/gpt-4o-mini) | 本仓库默认模型支持 16,384 输出 tokens | 通用默认取 16,384，而不是把全部模型无条件提高到 32K |

这些是实现与文档的当前快照，不是多个产品的完整源码审计。OpenCode 源码固定到上述提交；官方模型能力仍以所用端点实际支持为准。

## 已复现的两个缺陷

1. Provider 返回输出上限错误后，Runtime 发出 `Failure` 与 `ModelUsed` 并清理回合；headless 的终止判据没有对应的已清理失败终态。因此它等待总超时，真实案例最终把输出截断显示成 timeout。新增生产路径回归在修改前超过 3 秒仍未结束。
2. 原上下文预算为 `min(kernel cap, provider window) - output reserve - fixed layers`。当 kernel cap=24K、output reserve=32K、provider window=128K 时，工作集预算被错误压成 0。新增真实 Runtime→ContextQuery 回归在修改前失败。

## 实现边界

- 新增 `TurnFailed`：RuntimeActor 沿现有清理路径结算 usage、输入与 action batch，丢弃回合后，经 Core 的 durable event barrier 发布。携带 turn/task identity、class、retryable。失败日志、usage 或终态落盘失败时进入 `RecoveryRequired`，不能宣称清理成功。该终态不提升为成功恢复屏障或任务完成。
- headless 与 TUI 投影从失败终态退出忙状态；单个 `Failure` 是诊断。即便错误本身 retryable，只要 transport 已返回最终错误，当前回合也会终止。轮次预算停止等待既有所需 checkpoint 完成后才发布终态。
- 保留 provider 对截断的 fail-closed 行为：不 dispatch 部分工具调用、不静默提高用户上限、不重放已发生或不确定的 effect。后续继续仍走现有 RuntimeHandle 与 Core 权限路径。
- ContextQuery 的输入预算改为 `min(kernel input cap, provider window - output reserve) - fixed layers`。系统/Focus/TurnFrame/工具仍收费；最终 wire guard 仍预留完整输出；ContextEngine、GC、Focus、lease、工具可见性不获得例外。
- 未显式配置时，输出预算为 `min(16384, declared context window / 4)`；显式较低值仍生效；0、超过声明上下文窗口或超出 u32 wire 字段的值在启动时拒绝。本机被忽略的 `eval.env` 仅将 `OPENAI_MAX_OUTPUT_TOKENS` 从 4096 改为 32000，未改变模型、协议、凭据或其他字段。维护请求的独立输出覆盖不变。

生产改动集中于 contracts event、Runtime 清理/预算、compose 配置、TUI/headless 和 replay 的对应消费点。相关函数与直接调用路径已读取；没有声称逐行审计全部源码。历史失败实验及其固定输出上限不改写。
