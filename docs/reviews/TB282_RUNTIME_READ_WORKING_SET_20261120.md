# TB282 长回合读取正文回填

TB281 第四段的 59 次重复读取中，57 次对应的模型请求没有携带此前读过的完整正文。末段请求多次有 14–16 个仍符合回填条件的读取窗口，实发请求在协议压缩后只回填 4 个。重复证据提示原先读取压缩后的协议尾部，未能提示末段循环。[原始长测](TB281_RUNTIME_FOUR_PHASE_LIVE_EXERCISE_20261120.md)

## Runtime 实现

- 收尾组装按实发请求与对照投影的较大估算检查预算。回填窗口与协议尾部共同占用 16 个可见窗口上限。回填沿用单份 16 KiB、总量 32 KiB 上限。固定协议尾部先独立计价，预算吃紧时可收紧可选回填，并重新计算实际发送的窗口覆盖。
- Context 组装前只使用已保留协议窗口的覆盖。回填核对当前路径、修订和行范围。完整 `fs.read` 回填可去掉工具传输用的行号，恢复原换行后逐字节摘要匹配当前修订才采用。范围窗口、混合换行和无法确认的表示沿用原正文。
- 压缩后的尾部缺少提示时，Runtime 从回合最近 24 条结果寻找重复的、身份精确的只读证据。提示是低权限消息，既有工具调用入口与 Core 权限判定继续适用。

实现位于 [最终组装与预算](../../crates/agent-runtime/src/actor/model.rs)、[正文与覆盖装配](../../crates/agent-runtime/src/prompt.rs)、[正文校验](../../crates/agent-runtime/src/execution/body_cache.rs) 和 [重复证据识别](../../crates/agent-runtime/src/recent_work.rs)。

## 离线对照

两组使用 Windows 命名宿主和独立候选目录。从冻结的 TB281 第四段复制十份原始源码，注入同样的前置阶段指令并重放前五波实际读取参数。之后本地脚本供应商只请求缺少完整正文的文件，收到全部十份正文才调用授权写入。宿主执行原生 Node 测试，校验工作区中的写入结果。计数范围为末段，包含固定的五波读取。

| 指标 | TB281 宿主 | TB282 宿主 |
| --- | ---: | ---: |
| 决策请求 | 13 | 10 |
| `fs.read` 调用 | 34 | 31 |
| 同参数重复读取 | 15 | 12 |
| 十份正文首次同时可见的请求 | 第 11 轮 | 第 8 轮 |
| 最终序列化请求总字节 | 616,040 | 462,190 |
| 检测到重复证据提示 | 无 | 有 |
| 授权写入及原生验证 | 通过 | 通过 |

旧、新宿主的 SHA-256 分别为 `585b8922d59a2cb06f284066f2fe65e7c367cc392c7846aba2f694a5a1dd2b00` 和 `e61e65c98b87b2053f61eb3b3bcfbb7919fda0a3edae0853483a8b8327d98085`。本机 `C:/Users/Ye_Luo/.cache/codex-tb282/replay-final` 保存两组最终请求统计、宿主事件、授权写入和验证结果。原 TB281 候选与评分保留。

## 核验记录

- `cargo build --locked --offline -j4 -p agent-host --bin agent-host` 通过。
- `cargo test --locked --offline -j4 -p agent-runtime --lib -- --test-threads=4` 通过 745 项，保留 2 项忽略。新增回归覆盖多文件、可选窗口变窄、修订变化、压缩后重复提示、LF 与 CRLF 原字节恢复及摘要不符时回退。
- `cargo test --locked --offline -j4 -p agent-runtime --test fs_read_feedback_budget --test text_shape_feedback -- --test-threads=2` 通过 4 项。覆盖紧预算下必需正文、可选提示及换行信息的实际请求。
- `cargo test --locked --offline -j4 -p agent-runtime --test actor protocol_bodies:: -- --test-threads=2` 通过 2 项。验证压缩后正文回填及末次预算决策保留任务状态。
- 使用最终宿主运行 `context_memory::` 与 `duplex::` 命名会话回归，通过 3 项，保留 1 项延迟测量忽略。覆盖默认和 Dynamic 上下文冷恢复、外部改写、流中纠偏及定向旧指令拒绝。
- 最终宿主离线探针通过 5 个场景。原生验证后冷恢复可回填新鲜正文，源码改写后不回填旧正文。预算拒绝只发到本地端点一次。正常结算与终态刷盘后冷启动能查回原失败，终态刷盘前强制退出则保持未知。
- `cargo clippy --locked --offline -j4 -p agent-runtime -p agent-host --all-targets -- -D warnings` 通过。
- 受影响 Rust 文件的 `rustfmt --check`、`git diff --check` 和 `python -B scripts/doc_consistency.py` 通过。

该对照测量 Runtime 提供给下一次决策的正文及请求体。真实模型在第四段的交付质量、供应商缓存命中和扣费仍待同题独立复测。
