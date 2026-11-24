# TB233 冷正文读取与超预算装包

## 改动与边界

- Runtime 组装实际请求和诊断对照时，各自保留输入、正文覆盖信息和预算。仅缩减冷引用或移除可选读反馈时，直接更新对应消息，再按原计价器核算完整请求。以前每减一条引用都要重组实际请求，诊断对照启用时还要重组对照。现在这两类改动调用完整组装的次数为零。删正文、删工具定义或改变完成投影时仍走完整重组。
- 装配时已渲染的完整冷引用列表直接保留，需要截短时才渲染较短的列表。普通请求只有一个视图时也省去工具定义的整组复制。
- Context 把打开文件、检查句柄类型和大小、读取受限字节、校验与解码正文放进一次阻塞任务。原来打开、Tokio 文件元数据和读取各有后台调度。卡片对照仍最多读取计划长度加一字节，正文仍有 1 MiB 硬上限。调用方继续管理并发上限和结果顺序。已启动的阻塞任务可能在上层取消后完成有界读取，读取任务本身不提交任何所有权变更。

装包回归对照独立重组后的消息、计价和覆盖统计，包含只有诊断对照能显示读反馈的情况。原集成测试继续检查实际发送预算、消费确认、取消与失败预览。冷存储测试覆盖字节上限、损坏与缺失分类、保留检查点引用，以及 Linux 特殊文件读取。

本轮核对了最终装包循环、组装器的可选消息索引、冷正文读取和直接调用方。收益以少做的组装与调度次数记录，端到端时延和供应商缓存命中率尚未测量。

## 验证命令

```text
cargo test --locked --offline --lib -p agent-runtime -p context-simple
cargo test --locked --offline -p agent-runtime --test input_budget_repacking
cargo test --locked --offline -p agent-runtime --test turn settlement_projection_revocation_republishes_counts_from_the_final_request
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

两个库的单元测试在 Windows 通过 1257 项，在 Ubuntu WSL 通过 1261 项，两端各忽略 1 项。输入预算集成测试各通过 11 项。Windows 的完成投影计价对照通过，Ubuntu 的冷卡片和特殊文件定向测试通过。Windows 全工作区严格 Clippy、格式和文档检查通过。供应商请求数为零。
