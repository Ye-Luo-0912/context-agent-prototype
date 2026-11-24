# TB234 Agent 可用性与缓存复查

本轮以 Windows 共享工作树为审查对象，分支为 `codex/tb194-bounded-continuation`，HEAD 为 `50bccd2086bb7a6cce6adb7638635bb74440f027`。开始时有 1112 条工作树状态记录。直接读取了命名会话打开与恢复、原生工具注册、符号搜索、Responses 断点规划和缓存用量观察的相关实现。任务隔离、权限、运行状态、评估和客户端做了调用链抽查。市场对照取自 2026-11-12 核对的官方公开文档。它能比较工作流和能力边界，无法比较同题成功率或内部缓存实现。

## 主流工作流对照

| 工作环节 | 公开产品能力 | 本仓库现状与缺口 |
| --- | --- | --- |
| 开工与隔离 | Codex 提供 Git worktree 启动独立会话，并按目录加载项目约定。 [OpenAI Docs worktrees](https://developers.openai.com/codex/app/worktrees) · [AGENTS.md](https://developers.openai.com/codex/guides/agents-md) | 已有可校验的隔离任务副本和排他租约，TUI 提供显式入口。普通命名会话仍共享项目文件，只隔离运行状态。新任务入口还需整合基线、隔离目录、适用约定和恢复。 [隔离实现](../../crates/agent-workspace/src/isolation.rs) · [命名会话](../../crates/agent-compose/src/sessions.rs) |
| 上下文与委派 | Claude Code 的 Explore 和 Plan 可以用独立上下文做只读探索。Codex 也支持并行子代理与结果汇总。 [Claude Code 子代理](https://code.claude.com/docs/en/sub-agents) · [OpenAI Docs 子代理](https://developers.openai.com/codex/subagents) | 有文件、词法符号、诊断与有边界的上下文搜索。生产任务管理维护一个 active Task。抽查的入口未发现带父任务、授权和结果回收的委派流程。大范围探索的中间输出仍会占主模型工作集。 [符号搜索](../../crates/tool-runtime/src/tools/code.rs) · [任务管理](../../crates/agent-runtime/src/task.rs) |
| 恢复与撤回 | Claude Code 支持代码和会话检查点，也说明了 shell-only 文件和会话外修改的撤回范围。 [Claude Code 检查点](https://code.claude.com/docs/en/checkpointing) | 已有验证过的检查点、Core 权威日志和未知副作用围栏。命名会话对未证实的恢复点拒绝启动。操作者还需要在一个入口看见拒绝原因、受影响操作、证据以及可用的下一步。 |
| 环境与交付 | Cursor Cloud Agents 提供隔离 VM、环境配置、独立分支和可检查制品。GitHub Copilot cloud agent 在临时环境运行检查，产出可追踪会话和草稿 PR。 [Cursor Cloud Agents](https://cursor.com/docs/cloud-agent) · [GitHub Copilot cloud agent](https://docs.github.com/en/copilot/how-tos/use-copilot-agents/cloud-agent/troubleshoot-cloud-agent) | 有本地 doctor、验证配方、任务预算、产物和操作日志。环境就绪、同一快照上的验收、失败重开和差异交付仍分布在不同入口。可以先实现本地完整交付，再评估云执行和连接器。 [doctor](../../crates/agent-tui/src/doctor.rs) · [验证配方](../../crates/tool-runtime/src/verification.rs) |

## 从执行者视角看

这次开发使用的是 Codex 执行环境。仓库 Agent 的行为来自源码和本地夹具。实际开工时，最大成本是先分清共享目录里的既有改动、当前请求的基线和可验证结果。LLM 只有知道哪些文件可改、哪些任务已经完成、哪个失败需要复查，才能把计算用在解决任务上。仓库的持久预算、精确正文版本和验证配方是基础。入口还应给模型提供有来源的工作约定、工具可用性、受影响依赖、验收命令，以及恢复后仍未解决的事项。

已有真实任务证据也支持把交付语义排在前面。TB218 记录了一次 Core 已完成但语义检查未通过的 APK 任务，另一次用完决策预算仍未完成。该结果只代表原任务及其验收。 [TB218 原始证据](TB218_NATIVE_APK_COMPLETION_AND_CACHE_20261108.md)

## 已确认并修复

- **检索覆盖。** `code.symbols` 已统计不可读取文件，但旧完整性条件只看遍历和命中上限。无法读取受支持源码时，空结果会看起来像完整扫描。现在先按语言选文件，只读取受支持源码。无法读取的源码计入部分覆盖，空结果只描述实际扫描范围。回归经真实输出 broker 验证正文和结构化计数。
- **缓存规划开销。** 自适应 Responses 先前会为稳定边界之后的完整协议尾继续生成候选摘要，也会在超出上限后继续做这项工作。现在复用一个有界序列化缓冲区，达到边界后停止生成候选，工具调用与结果配对仍校验到协议末尾。没有任务缓存会话的调用跳过候选规划。配置摘要使用借用字段，合法前缀摘要的编码沿用原格式。

## 按可用性排序的缺口

1. **P0 统一任务启动、环境就绪和恢复。** 让实际任务入口可从一个冻结基线启动隔离副本，输出所选供应商、工作区、可用工具、验证能力及失败原因。复用现有宿主和恢复协议。验收包含两个会话编辑同一文件名、断流、宿主退出、未知远端效果和损坏检查点。恢复必须保留 Task ID、已用预算和真实制品，已提交副作用重复数为零。
2. **P0 统一交付与独立验收。** 把差异、命令和退出状态、验收范围及缺失证据写成可核查记录。加入启动、跨模块变更、失败恢复和全新环境验证的固定题。分别报告任务成功、误完成、人工介入、恢复耗时和请求次数。仓库已有配方与评估框架，可以从它们收口。
3. **P1 提高代码导航的证据密度。** 将路径约定的来源与作用范围提供给模型。给词法搜索补定义与引用的语言服务能力，保留读不到、尚未索引和确实无命中的区别。先验收跨模块改动所需的读取次数和回归覆盖。
4. **P1 做有限委派和供应商健康。** 先开放只读探索、验证这两种子任务，给它们独立上下文、上限、取消和明确返回证据。主任务继续统筹整合与写入。供应商方面先分清未发送、明确拒绝和结果未知，再设计降级和可观测状态。需要保证缓存参数降级不会改变已有重试授权、写入成本承诺或未知用量归属。

缓存验证建议固定任务、权限、工具与端点，分别记录最终请求共同前缀、缓存读写用量、未知用量、端到端延迟和原验收结果。常规入口的真实命中率和费用目前待测。本轮没有实际供应商调用。

## 验证

```text
cargo test --locked --offline --lib -p provider-openai -p agent-contracts
cargo test --locked --offline -p provider-openai --lib adaptive_cache
cargo test --locked --offline -p agent-compose --test adaptive_cache_flow --test cache_routing_wire_acceptance
cargo test --locked --offline -p tool-runtime --lib tools::code::tests
cargo clippy --locked --offline -p provider-openai -p tool-runtime --all-targets -- -D warnings
cargo clippy --locked --offline -p agent-compose --test cache_routing_wire_acceptance -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

Windows 的 contracts 和 provider 分别通过 286 和 239 项单元测试，provider 有 3 项忽略。Ubuntu 通过 13 项自适应缓存单元测试。双平台各通过 4 项本机 HTTP 请求集成测试和 15 项符号与诊断测试。Windows 的上述定向严格 Clippy、全工作区格式和文档检查通过。

请求集成首次运行时，两项 `cache_routing_wire_acceptance` 用例在双平台失败。一项收到零断点，另一项把工作集里的历史任务文本误判为当前任务。这组用例原本针对 `CurrentStateLast` 的分段，却通过生产默认布局启动。用例明确指定待测布局后通过，`adaptive_cache_flow` 继续通过 `ProtocolBeforeContext` 验证自适应路径。生产布局与重试策略没有因用例调整而改变。
