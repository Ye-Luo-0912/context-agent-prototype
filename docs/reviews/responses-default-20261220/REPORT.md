# Responses 默认协议切换

## 变更

OpenAI-compatible provider 的默认协议从 `auto` 改为 `responses`。

- `OpenAiProtocol::default()` 现在是 `Responses`。
- 生产 Compose 在没有设置 `OPENAI_API_PROTOCOL` 时选择 Responses。
- `OPENAI_API_PROTOCOL=auto` 仍然可显式启用 Responses 探测和明确不支持时的 Chat fallback。
- `OPENAI_API_PROTOCOL=chat` 继续保留给需要显式 Chat Completions 的兼容端点。
- eval env、配置文档和 DeepSeek 示例同步到 Responses 默认。

## 原因

Responses 已经是 provider、缓存、reasoning 和 GPT 系列端点的主要生产路径。此前默认 `auto` 让同一份配置在第一次请求时拥有协议协商分支，也让供应商版本、缓存形状和请求身份需要额外解释。最近的 PinAI GPT-6.3 Astra 探针使用 Chat 形状返回 HTTP 400，说明模型和协议需要在配置层清楚区分。默认 Responses 能让 GPT 这类端点直接走正确形状。

## 兼容边界

- 旧的 Chat 端点不会被偷偷改写为成功。它们需要显式设置 `OPENAI_API_PROTOCOL=chat`。
- `auto` 的探测能力仍存在，适合必须兼容未知端点的用户。
- 现有显式 Chat fixture 和 provider 回归不改协议形状。
- 缓存模式约束保持不变。`chat_keyed` 需要 Chat，`responses_keyed` 和 `responses_explicit` 需要 Responses。

## 核验

- `provider-openai --lib` 258/258 通过，3 ignored。
- Compose model selection 16/16 通过，包含默认协议断言。
- Runtime 全量回归此前 916/916 通过，2 ignored。
- Windows workspace clippy 通过。
- Ubuntu workspace clippy 通过。
- formatter 和文档一致性检查通过。

真实 GPT-6.3 Astra 的协议核验分成三层。一个最小 Responses 请求带有工具、`stream`、`store=false` 和 reasoning include，在 PinAI gateway 历史探针中返回过 HTTP 200。当前本机主 caller key 的 `/v1/models` 一度列出 `pinai/gpt-6.3-astra`，代理修正后 gateway 明确要求路由名 `pinaic/gpt-6.3-astra`。使用该路由名的最小探针返回 HTTP 200，完整 Runtime autonomy/off 配对也完成并通过隐藏裁判，11/11 usage 行完整。此前的 HTTP 403 和过期临时 key 的 HTTP 404 已被当前代理和路由配置修正。直连 OpenAI 的 `gpt-6.3-astra` 配对仍保留为独立基线。coding fixture 已按模型选择 Responses，DeepSeek 和 GPT 的 live harness 不再混用 Chat 协议。随后用 Responses 入口探测 PinAI DeepSeek 1214 时，网关 `/models` 没有列出该模型，实验在发出推理前停止，未产生 usage。这个路由发现限制与 Responses 协议切换分开记录。
