# 点名追问时的操作与文件状态摘要

2026-12-09 · 供应商实测基线 `b7fa0d51` · 本地候选 `9f5425e1`

前一轮候选移除了冷恢复首包的四个无关路径，最近操作摘要仍点名了 `archive/18.txt`。这次先只收敛操作摘要，在被腾出的空间里，已检查文件清单又列出 `archive/22.txt` 和 `archive/23.txt`。两个摘要共用提示预算，缩减单个摘要会让另一个摘要占用余量。[上一轮实测](TASK_NOTE_CONTINUATION_FOCUS_20261209.md)

点名追问有文件取证的任务笔记时，恢复候选、最近操作、已检查文件共用对追问范围的判断。模型侧摘要优先保留笔记关联文件及其历史版本的取证范围。显式或可解析的文件指代、当前回合主动读取的文件、验证与历史复核使用的来源也可以进入摘要。筛选使用执行记录中的路径、来源类型和读取覆盖。原始执行账本、公开进度视图、按版本查询和按需恢复正文仍保有各自的证据。[模型侧接线](../../crates/agent-runtime/src/actor/model.rs#L3570) · [执行记录的投影](../../crates/agent-runtime/src/execution/state.rs#L2264)

## 本地同题对照

使用同一 Task 的原 31 步历史、原追问题面及同一套回环模型脚本。脚本先跟进一个被标出的归档线索，再做相同的源文件读取和笔记版本核对。运行使用同一决策上限与上下文窗口。字节数为回环收到的请求按同一 UTF-8 JSON 编码计量，统计从追问决策开始。

| Windows 冷恢复版本 | 归档线索出现的位置 | 实际归档补读 | 本地请求 | 首包字节 | 累计请求字节 |
| --- | --- | ---: | ---: | ---: | ---: |
| 现有基线 | 恢复候选及最近操作 | 1 | 7 | 16,557 | 221,999 |
| 上轮试验候选 | 最近操作 | 1 | 7 | 15,954 | 221,396 |
| 只在上轮基础上收敛操作摘要 | 已检查文件 | 1 | 7 | 15,967 | 221,409 |
| 本地终版 | 三处均未列出无关归档 | 0 | 6 | 15,882 | 160,904 |

相对现有基线，Windows 和 Ubuntu 的冷恢复首包各少 675 字节，累计请求字节均少约 27.52%。Ubuntu 累计从 221,993 到 160,896 字节。滚窗保留当前调查中刚完成的读取，两臂的本地请求数和字节数相同。两端的候选都找回失败笔记第二版，看到来源已变化，读取后来出现的文件并核实数据行为空。不存在的笔记版本继续返回不可用。

在题面明确要求归档文件的对照里，`archive/18.txt` 的第 1 至 84 行经校验后直接进入首包。两端的脚本随即检查后续条件，归档补读为零。一般归档引用仍可供模型自行检索。上述请求来自本地回环，本轮实际供应商请求与消耗均为零，暂无真实模型交付和供应商缓存的新数据。[逐平台发包和文件版本证据](task-note-evidence-projection-20261209/evidence.json)

## 复验入口

Windows 的 `agent-runtime` 通过 827 项，Ubuntu 通过 829 项，两端各忽略 2 项。两端通过原有 24 项改源、五项对照及附加范围检查。Windows 严格 Clippy 通过，文档一致性检查通过。

~~~text
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime --lib -- --test-threads 2
cargo clippy --offline --locked -p agent-runtime --lib --tests -- -D warnings
python -B scripts/task_note_history_native.py --binary CANDIDATE --local-baseline BASELINE --work NEW_LOCAL_DIR
python -B scripts/reply_evidence_native.py --binary CANDIDATE --work NEW_REPLY_DIR
~~~
