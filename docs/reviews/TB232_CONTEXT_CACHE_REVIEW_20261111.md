# TB232 上下文与缓存复查

## 已修复的问题

- 自适应 Responses 缓存原先先选最长断点，再检查字节限制。最长点超限时，预算内的完整工具调用前缀也会被放弃。现在先检查范围，再选最长的合法断点。回归核对最终请求只在合法块上放置断点，并保留后续工具结果和当前证据。
- 工具集合或供应商渲染配置临时变化时，原规划会立即删除不匹配的前缀记录。现在在原有数量和有效期内保留候选，重新匹配时同时比较供应商配置、当前完整边界和内容摘要。预算预留、尝试用量和恢复停写仍由原账本处理。
- 已准备的缓存请求只校验可序列化请求和供应商配置，缓存会话身份没有参与校验。替换会话后，内容相同的请求可能继续使用上一任务的预留。适配器现在在发送前拒绝这个组合，并让原请求独立结算。
- Windows 完整 Runtime 单元测试发现三处工具预算回归。真实工具组合里，`search.grep` 的描述增长挤掉了 `task.manage`。这轮缩短重复说明，保留续扫、路径和匹配参数。三项原回归通过，实测未装技能时为 4018/4096，装技能时为 4032/4096。这里使用仓库的本地 token 估算。

## 已完成的上下文优化

`ModelInput` 只渲染一次保留的回合正文，并从同一次渲染记录协议边界。缓存请求摘要直接写入哈希器，省掉整份 JSON 的临时副本。前缀摘要编码和工具调用与结果的配对方式沿用原实现。

Simple Context 的驻留候选使用已有的 ID 与精确实体索引处理 PromptRequired 声明，省去每条声明扫一遍驻留堆。同一引用既是某条记录的 ID，又是另一条记录的实体时，两者仍会入候选。冷正文规划、缺失报告和 GC 根校验继续由各自原有路径处理。

## 复查范围与下一步

本轮读取了驻留候选与依赖选择、必需正文的冷读和预算路径、Runtime 最终装包与消费确认、Responses 断点和账本、工具预算失败的直接调用链。检查点恢复根和 ContextCore 适配做了相关路径抽查。整包测试覆盖了更多行为，源码复查范围仍以上述路径为限。

原生默认布局已把动态工作集放在保留协议之后，工具定义在装包前也已有确定顺序。后续若要提高默认自动缓存的命中率，先用现有最终请求诊断区分真实工具定义变动、旧回合被压缩和供应商返回的缓存计数。上下文本地耗时优先测冷正文读取和超预算时的重复装包，再决定是否需要改索引或 I/O 调度。

本地测试可以确认可用的断点和请求内容。供应商实际缓存命中、费用和长任务质量需要独立的真实端点验证。

## 验证命令

```text
cargo test --locked --offline --lib -p agent-contracts -p provider-openai -p context-simple -p agent-runtime -p tool-runtime
cargo test --locked --offline -p agent-runtime --lib control_surface_with_and_without_skills_keeps_task_tools_and_budget_headroom -- --nocapture
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

第一条命令在 Windows 和 Ubuntu WSL 运行。Windows 通过 2186 项，Ubuntu 通过 2188 项，两端各有 5 项标记为忽略。预算复核直接执行 Windows 编译出的 Runtime 测试二进制，以同一用例和 `--exact` 取得上述数据。Windows 的严格 Clippy、格式和文档检查均通过。供应商请求数为零。
