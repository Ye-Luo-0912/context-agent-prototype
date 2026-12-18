# 写入后及时复查搜索证据

2026-12-08 · 基线 `f579bb2c` · 实测实现 `fff1b906`

## 交付故障与处理

上一轮标签题中，模型写对了补丁并读回文件。早期搜索覆盖了该文件，写入后搜索版本未确认，最终答复被拦下。六项独立补丁检查全部通过。[原始开放任务证据](autonomy-open-task-20261208/evidence.json)

开启 `FOCUS_AGENT_REPLY_SEARCH_REFRESH=1` 后，Runtime 在成功写入批次结算时检查上一次模型请求使用的搜索证据。如果本批次有确定的新文件版本，且恰好影响一条有完整覆盖的搜索，Runtime 可以在同一批次补做一次原参数的 `search.grep`。该调用走当前工具表、Core 准入和正常结果记录，再随下一次模型请求进入上下文。模型自行决定如何解释新结果。

自动路径每回合最多一次，仅使用本回合与实际结果绑定的原始搜索参数。仅有外部改源、未知写入、多条受影响查询、局部旧搜索、同批已选搜索、续扫参数和明确拒绝复查继续沿用普通路径。Runtime 标记旧搜索需要复验，最终检查仍核对进入答复依据的搜索是否版本当前且范围完整。扫描部分完成、调用失败或正文未进入模型请求时，补做搜索本身不足以清除这一义务。

## 固定模型与预算对照

在 Windows 原生会话上，用同一二进制和固定 Go 路由 `opencode-go/deepseek-v4.1-flash` 跑原标签题与退役路由留出题。两臂同时开启既有反证和项目召回能力，仅切换写后搜索复查。题面只给业务目标。原标签题的题面、文件哈希、裁判和预算与上轮一致。每臂最多 12 次物理请求、105,000 输入 token、单次 4,096 输出 token、总输出 49,152 token、420 秒，独立会话与缓存分区，第二对交换执行顺序。

| 任务 | 基线 / 开启组合格 | 基线 / 开启组请求 | 基线 / 开启组 Go 额度 |
| --- | --- | --- | --- |
| 原标签题 | 通过 / 通过 | 9 / 5 | 0.00515849 / 0.00280809 |
| 退役路由留出题 | 通过 / 通过 | 7 / 6 | 0.00432757 / 0.00365805 |
| 合计 | 2/2 / 2/2 | 16 / 11 | 0.00948606 / 0.00646614 |

开启组两题均实际执行一次 Runtime 搜索，并在随后发给模型的请求里收到了原生结果。退役路由题基线由模型在写入后另发一次搜索调用，开启组在写入批次复查，并报告旧名称只在归档决策里。标签题基线选择先读后写并尝试测试工具，开启组选择先搜索。该题总请求差也包含模型路径差异。

两对合计输入 88,426 → 56,943 token，Go 额度低 31.84%。输入缓存读取比例为 56.45% 和 56.20%。全部 27 笔与供应商 CSV 按响应标识摘要匹配，输入、输出和缓存 token 逐笔一致。均报告现金 0，Go 额度按供应商回执结算，试验密钥已撤销。两对结果支持继续按需启用，费用和交付结论限于本组。[真实请求、裁判和逐笔用量](search-refresh-20261208/evidence.json)

## 双平台原生验证

Windows 与 Ubuntu 各跑九个新场景。相同脚本模型下，关闭组写入成功后在五次请求内停止交付，开启组在同样五次请求内正确交付。原生复查结果随第一次写后模型请求送达。原参数中的搜索范围、表达式、字面匹配选项和命中上限逐项核对。补做扫描只有部分结果和复查后新增匹配文件分别复现了旧答复无法交付。范围外写入、相同版本写入、多查询、用户拒绝和模型同批主动搜索都没有追加 Runtime 搜索。

Windows 的 Runtime 和 Compose 库通过 907 项，Ubuntu 通过 910 项，两端各有 3 项忽略。原有 24 个改源场景、五个控制、额外搜索范围检查和紧预算交接复跑通过。Windows 定向 Clippy 严格警告模式通过。新增原生场景已接入双平台 CI 工作流，本报告的结果来自本机执行。

~~~text
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime -p agent-compose --lib
python -B scripts/search_refresh_native.py --binary AGENT_SESSION --work NEW_DIRECTORY
python -B scripts/reply_evidence_native.py --binary AGENT_SESSION --work NEW_DIRECTORY
python -B scripts/context_evidence_native.py --pressure --binary AGENT_SESSION --work NEW_DIRECTORY
python -B scripts/open_task_trial.py --search-refresh --binary AGENT_SESSION --work NEW_DIRECTORY
~~~
