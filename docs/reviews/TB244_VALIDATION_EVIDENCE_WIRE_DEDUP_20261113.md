# TB244 验证失败证据去重

2026-11-13。基于共享工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮只改 Runtime 的验证证据装包和对应回归。

## 实现

TB243 的真实续跑请求包含同一个失败日志引用三次，分别位于决策观察、验证证据字段和日志末尾。现在，证据装包先选出实际进入请求的证据行。只有该行提供可用的封存日志引用，并且调用 ID、工具名、观察时的工作区版本和引用都与决策行一致，才省略决策行中的引用。若证据行轮转到其他检查或因预算未带出完整身份，决策行继续提供自己的引用。

对原生进程结果中形如 `Full output: <locator>` 的末尾，证据片段保留文字和捕获完整性说明，由同行的结构化字段提供可读取的引用。保留的日志片段仍是原始模型工具文本的连续 UTF-8 字节区间。区间终点相应提前，全文摘要与总字节数仍指向原始文本。证据正文继续以 user 角色投递。运行状态、检查点、验证权威及原始制品均沿用现有记录。装包诊断的证据 token 按实际渲染文本计量。[Runtime 装包](../../crates/agent-runtime/src/prompt.rs)、[回归](../../crates/agent-runtime/src/validation_projection_tests.rs)

## 同一跨文件任务对照

分别用 TB243 的已验证二进制和本轮二进制在 Windows、Ubuntu WSL 重跑同一真实仓库缺陷。源文件、独立判定脚本 SHA-256、审批步骤和任务预算一致。四次运行各用新的隔离会话。启动后先运行失败测试，保存检查点并关闭进程，再以原 Task、原截止时间和原已用预算继续。模型续跑首轮均能看到失败位置和异常，原日志制品均可读取。最终都在第 11 次决策完成，续跑各四次请求。在另一棵重建的结果树上，各通过八项独立验收。

| Windows 与 Ubuntu WSL 的实测 | TB243 | TB244 |
| --- | ---: | ---: |
| 续跑首个请求的失败引用次数 | 3 | 1 |
| 续跑后续三个请求的失败引用次数 | 每次 2 | 每次 1 |
| 首个续跑请求体 | 18,570 字节 | 18,272 字节 |
| 四个续跑请求体合计 | 109,265 字节 | 108,508 字节 |

Windows 全任务请求体为 245,550 → 244,197 字节，Ubuntu WSL 为 245,508 → 244,155 字节。首个续跑请求少 298 字节，续跑合计少 757 字节。结果来自本机脚本化模型的实际 HTTP 请求，外部供应商请求为 0，真实缓存用量和费用待独立测量。

证据位于 `C:\Users\Ye_Luo\.cache\codex-tb244-evidence`，汇总为 `wire-comparison.json`。Windows 基线和新版分别在 `cross-file-cm3_mdyb`、`cross-file-ws6pd6x7`，Ubuntu WSL 分别在 `cross-file-5r7tpzx1`、`cross-file-_9gnz0f1`。各目录包含最终请求、决策顺序、验收回执与原始日志引用。两个案例业务文件的修复和回归在隔离交付中。

## 复验入口

以 `cargo build --locked --offline -j 2 -p agent-tui --bin agent-session` 编译实际入口。Windows 和 Ubuntu WSL 各通过 211 项定向测试，另有 1 项忽略。包含 prompt 163 项、失败证据与输入重装包 33 项、Compose 缓存 wire 与原生事实 8 项、命名会话 7 项。测试参数为 `--locked --offline -j 2` 和 `--test-threads 2`。双平台 `cargo clippy --locked --offline -j 2 -p agent-runtime --all-targets -- -D warnings` 通过，格式、文档一致性和差异检查通过。证据目录保留分组日志和修改文件的源码摘要。

下一切片可验证大目录按相关性翻页，以及加载工具时稳定 Schema 前缀的实际字节变化。
