# Dynamic 的跨阶段缓存与额度

2026-11-23，沿用计费修复和撤回扩展的两阶段夹具。先做三对交错的 schema 实验，再单独做一对最终版复验。每组均从相同夹具新开一个 Task，两阶段共享宿主及转发入口的 28 次上限。最终版在第 20 次请求完成第二阶段，基础 46/46、撤回 45/45，答复引用了四个观测编号。[逐笔回执、发包摘要及交付](dynamic-cache-20261123/evidence.json)

## 上次 Go 额度为什么增加

上一次 Dynamic 的总请求从 28 降到 17，但 Go 结算回执从 11 增到 16。逐笔合计显示，第一阶段 Go allowance 从 0.01165192 降到 0.00599643，第二阶段从 0 增到 0.01304606。两项合计从 0.01165192 增到 0.01904249，增量 0.00739057。Go 回执中的输入从 81,991 到 114,220 token，输出从 7,665 到 14,106 token。第二阶段转到 Go 的 8 次请求解释了账目增长，Go 余额扣款字段为 0。WorkBuddy credit 单独计量。[历史逐阶段拆账](dynamic-cache-20261123/evidence.json) · [前次完整试验](TWO_PHASE_WORKING_SET_MAGPIE_20261123.md)

## 三对工具 schema 实验

三对采用 A、B、A 先发，实际切换 29、30、43 次。两组均使用 Magpie `auto/deepseek-v4.1-flash`，单次输出上限为 2,048，关闭维护模型调用。请求排队在另一组暂时无可发送请求时最多等 4 秒。保留实际签发顺序和请求体 SHA-256。每组完成基础阶段并保存检查点后，第二个进程恢复该 Task，在恢复就绪后才加入撤回要求、新对照和扩展配方。模型选择全部实际工具动作。

| 对照 | A 基线请求 | B 稳定 schema 实验请求 | 第二阶段答复 A / B | Go allowance A → B | WorkBuddy credit A → B |
|---|---:|---:|---|---:|---:|
| 1 | 10+7 | 11+14 | 提交 / 输出超限失败 | 0.00768386 → 0.01263353 | 0.78 → 1.97 |
| 2 | 6+10 | 15+13 | 提交 / 提交 | 0.00240125 → 0.00118442 | 2.51 → 6.40 |
| 3 | 12+12 | 13+14 | 提交 / 输出超限失败 | 0.00180294 → 0.00363645 | 4.70 → 4.89 |

B 把配方枚举及用途转到当前 user 状态，同时保持原生准入校验。三次跨阶段的工具数组均完全相同，A 的三次工具数组均因扩展配方变化。两组在冷恢复边界的原始请求体公共前缀都是 1,194 字节，完整消息前缀仍是两条 system 消息。第三条消息在保留旧用户指令时变化。两对冷恢复首请求都由 Go 结算，对应缓存输入分别是 0 → 1,024 和 2,304 → 2,304。另一对的 WorkBuddy 缓存字段不一致。该机制增加了相同工具条目，实际发包在更靠前的消息处仍发生分叉。

三对总请求从 57 到 80，输入从 415,723 到 655,650，Go allowance 从 0.01188805 到 0.01745440，WorkBuddy credit 从 7.99 到 13.26。Go 回执内的缓存输入占比从 50.41% 到 52.02%。六条轨迹都查回了新旧证据并达到相同源码验收。B 有两条在第二阶段连续输出超限后未提交答复。保留实验结果与二进制摘要，生产默认保留 `verify.run` 的配方枚举。[发包边界、分路由与终态](dynamic-cache-20261123/evidence.json)

## 最终版的调整与实际交付

- 选中证据继续在正文条目旁携带路径、版本和 ID。动态状态用相同 ID 呈现当前性与注意状态，省去重复路径和版本。外部引用在标准 URI 已包含同一个 ID 时只显示一次，路径和摘要照常呈现。两种格式均使用现有的检索、发包和确认边界。[外部引用格式](../../crates/agent-runtime/src/prompt.rs#L1363) · [工作集状态](../../crates/agent-runtime/src/prompt.rs#L4725)
- Chat SSE 有嵌套缓存读数或 `prompt_cache_hit_tokens` 时，对照同一回执里的 `cache_read_input_tokens` 与顶层 `cached_tokens`。已知数值与辅助字段发生分歧时，Runtime 保留输入输出与原诊断值，缓存统计排除这条不明确的读数。来源未经验证的辅助字段无法单独充当供应商缓存读量。最终版的 20 份冲突回执均实证标记。[解析和观测](../../crates/provider-openai/src/sse.rs#L159) · [实际字段与原生用量的逐笔核对](dynamic-cache-20261123/evidence.json)
- 输出超限后，已有当前通过的配方、普通答复仍待交付、当前无需处理模型声明的额外检查项且 `task.manage` 实际可用时，提示提交一份简短、完整的 `final_answer`。确有证据缺口仍可选用小工具调用。固定动作下，两组均舍弃模拟的截断编辑并完成原验收。冷恢复首帧的状态与引用从 847 到 721 字节，13 份实际本地发包的同项正文总量从 10,314 到 6,907 字节。[输出恢复实现](../../crates/agent-runtime/src/execution/output_limit.rs#L44) · [合成响应和发包回归](dynamic-cache-20261123/evidence.json)

第四对 B 先发，切换 34 次。A 与最终版都在实际源码改动前读取了两份证据，基础和撤回验收均通过。A 用 8+10 次后因输出上限未提交第二阶段答复。最终版用 8+12 次，第 19 次触及输出上限，第 20 次提交 1,212 字符的答复，含两组对照及四个观测编号。两组检查点和退出均成功。[最后一次真实答复](dynamic-cache-20261123/model-answer.md)

| 第四对 | 请求 | 输入 token | 输出 token | Go allowance | WorkBuddy credit |
|---|---:|---:|---:|---:|---:|
| A 基线 | 18 | 130,783 | 19,029 | 0 | 4.22 |
| 最终版 | 20 | 143,814 | 15,496 | 0 | 4.06 |

第四对全部使用 WorkBuddy 结算。两组冷恢复首请求都报告嵌套及 DeepSeek 读数 2,176，另两字段为 0，实际读量仍有歧义。该对照验证了最终版的本次同路由账目及成功交付，缺少最终版的 Go 结算样本。模型输出和隐藏上游缓存随真实采样变化。前述固定动作对照提供了独立的投影压缩尺寸验证。[实际发包和额度](dynamic-cache-20261123/evidence.json)

## 核验

四对共实际转发 175 次，未超出任一组的 28 次上限。原始记录、二进制、驱动和本地样本位于 `target/prompt-behavior/dynamic-cache-20261123-120803-725`。Runtime 库 756 项、Provider 库 249 项、输入重打包 13 项和输出恢复 5 项通过。Windows 的集成测试使用 8 MiB Rust 测试线程栈。全工作区目标编译、严格 Clippy 与文档检查通过。重打包回归以最终发出的确切正文核对确认记录，也验证被丢弃的预览不会收到 ACK。

```text
cargo build --locked --offline -p agent-tui --bin agent-session
cargo test --locked --offline -p provider-openai -p agent-runtime --lib
cargo test --locked --offline -p agent-runtime --test input_budget_repacking --test model_output_limit_recovery
cargo clippy --locked --offline -p provider-openai -p agent-runtime --lib -- -D warnings
cargo check --locked --offline --workspace --all-targets
python -B scripts/doc_consistency.py
```
