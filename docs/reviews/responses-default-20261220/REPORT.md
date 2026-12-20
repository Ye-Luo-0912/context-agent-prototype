# Responses 默认协议切换

## 变更

OpenAI-compatible provider 的默认协议从 `auto` 改为 `responses`。

- `OpenAiProtocol::default()` 现在是 `Responses`。
- 生产 Compose 在没有设置 `OPENAI_API_PROTOCOL` 时选择 Responses。
- `OPENAI_API_PROTOCOL=auto` 仍然可显式启用 Responses 探测和明确不支持时的 Chat fallback。
- `OPENAI_API_PROTOCOL=chat` 继续保留给 DeepSeek Chat 等明确使用 Chat Completions 的端点。
- eval env、配置文档和 DeepSeek 示例同步到 Responses 默认，示例显式写出 Chat。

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

真实 GPT-6.3 Astra 还需要用 Responses 版本的 harness 复测。当前 coding fixture 的 provider helper 仍显式使用 Chat，用于兼容 DeepSeek 和历史测试，不代表生产默认。
