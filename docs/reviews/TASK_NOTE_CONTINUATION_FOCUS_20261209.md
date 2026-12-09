# 点名追问时缩减恢复候选的对照

2026-12-09 · 基线 `b7fa0d51` · 试验候选 `7fd25e1f`

基线冷恢复首包把四个零匹配的归档文件列为待确认路径。用户问的是 `priority-route` 的失败记录和重查条件，当前及旧版本已有原始取证路径。当用户准确点名一条有文件取证的笔记，请求中没有独立文件指代，而且已读文件无正匹配时，候选跳过归档路径猜测。历史照常保存，明确文件路径、可识别的隐含文件线索和独立文件请求沿用原选择。模型仍能主动读文件、查笔记或查找其他证据。[候选选择](../../crates/agent-runtime/src/actor/model/reply_evidence.rs#L935) · [版本来源绑定](../../crates/agent-runtime/src/execution/task_notes.rs#L160)

## 同模型、同预算

两臂均支持笔记历史，使用同一脚本调查记录、同一题面和原评分。固定 `opencode-go/deepseek-v4.1-flash`，各臂缓存分区独立。每臂八次真实请求上限、累计输入 180,000 token、单次输出 2,048 token。滚窗和冷恢复各进行一次配对，模型自行决定后续取证和交付。

| 场景 | 版本 | 交付合格 | 请求 | 输入 token | 缓存读取 token | 实扣 Go 额度 |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| 滚窗 | 基线 | 是 | 3 | 42,369 | 5,760 | 0.00722452 |
| 滚窗 | 候选 | 是 | 3 | 42,601 | 5,760 | 0.00725908 |
| 冷恢复 | 基线 | 是 | 6 | 108,413 | 31,232 | 0.01482653 |
| 冷恢复 | 候选 | 未交付 | 7 | 127,208 | 36,864 | 0.01673807 |

冷恢复候选首包少 98 个输入 token，恢复候选 4 → 0。两臂仍都在最近操作摘要里看见 `archive/18.txt`，并各重读一次。候选还分别重复读取 `reports/queue-only.json` 和 `reports/header.txt`，两次读回的版本与范围一致。一次错误的 `task.notes op` 参数被拒，模型随后发出正常查询。第八次请求因累计输入预留越过上限，在转发前被拒。基线交付了失败标签、条件和独立假设，并准确指出新文件里的 `rows` 为空。它把自报的布局标签视为匹配，仍缺少独立布局证据。[并行的操作摘要](../../crates/agent-runtime/src/execution/state.rs#L2270) · [输入准入](../../scripts/terminal_bench_pilot/credential_relay.py#L2484)

两臂四个首包的供应商缓存读取均为零。冷恢复两臂各有四次命中，候选的缓存读取 token 较多，实际 Go 额度也高 12.89%。两题合计合格 2/2 → 1/2、请求 9 → 10、Go 额度高 8.83%。19 笔转发均逐笔对账，合计 0.04604820 Go 额度，供应商记录现金扣费为 0，试验凭据已撤销。对照只有两道题，证据支持保留该反例，未建立归档候选删减与交付变化的普遍因果关系。[原始结果与逐笔证据](task-note-continuation-focus-20261209/evidence.json)

## 原生验收与接收结果

Windows 和 Ubuntu 均看到滚窗及冷恢复保留笔记第二版，精确查询报告当时缺失且目前变化。运行时库各通过 826 和 828 项，两端均忽略 2 项。两端通过原生 24 项改源案例、五项对照及额外范围检查。Windows 严格 Clippy 通过。直接指名文件、按文件名词义选中、独立询问过往文件、无笔记的普通恢复，以及只有一条背景阅读的情形均有定向覆盖。

接收依据仍为 `b7fa0d51`。本试验候选留在独立分支，真实样本中余下的归档线索来自单独的操作摘要。上轮 `b7fa0d51` 的 Ubuntu 终版验收已补齐。[Ubuntu 终版证据](task-note-revision-history-20261209/ubuntu-final.json)

~~~text
cargo test --offline --locked -p agent-runtime --lib -- --test-threads 2
python -B scripts/task_note_history_native.py --binary CANDIDATE --work NEW_NATIVE_DIR
python -B scripts/reply_evidence_native.py --binary CANDIDATE --work NEW_REPLY_DIR
python -B scripts/task_note_history_native.py --binary CANDIDATE --baseline BASELINE --baseline-with-history --work NEW_LIVE_DIR
~~~
