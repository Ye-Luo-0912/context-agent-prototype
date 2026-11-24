# TB266 项目记忆的 Magpie 真实模型开关对照

2026-11-18。工作树 `codex/tb194-bounded-continuation`，开工 HEAD 为 `00952e93bd330dc4234594643e0f7445116fdf1c`。关闭组与开启组按原顺序启动，各使用独立项目、会话和缓存前缀标签。供应商缓存的实际路由由服务端决定。

开启组与关闭组均使用 Magpie 的 OpenCode Go `opencode-go/deepseek-v4.1-flash`，Chat Completions，关闭思考。启动前对照了 TB263 保存的原任务、八个初始文件、独立裁判、配方模式、沙箱、预算、组顺序和路由。每组限 20 次请求、累计 240,000 输入和 50,000 输出 token、单次输出 4,096 token、回合时限 480 秒。中继沿用每组 0.132 美元的高峰无缓存准入估算。

原 Ubuntu WSL 的启动和终止探针超时。本次在独立的 Ubuntu 24.04.5 客机运行当前 Rust 构建，模型内验证和独立裁判均使用原 `linux_offline_read_confined` 配置。正式程序的 SHA-256 为 `e048242f3b12749f276f03728247300745214aac3bb2d2ddf18f2bead091c040`。原裁判源码 SHA-256 为 `3e9af5ea050beede8081f8b20baa9945bb61c299653e725086c4836c11388ad7`。两组执行期间只旁路观察进度，结束后取回结果和逐次回执。[本地台账与夹具入口](../../scripts/terminal_bench_pilot/run_project_memory_pair.py) [独立裁判接线](../../crates/agent-compose/tests/coding_revision/project_memory_live.rs)

| 观测项 | 项目记忆关闭 | 项目记忆开启 |
| --- | ---: | ---: |
| 独立裁判 | 8/8 | 8/8 |
| 真实请求和模型决策 | 12 | 7 |
| 主动查找并加载项目记忆 | 0 | 1 |
| 记忆检索 / 游标续页 | 0 / 0 | 1 / 0 |
| 召回预定可用记录 | 0/1 | 1/1 |
| 可用候选精确率 / 全部返回候选精确率 | 无样本 | 1/1（100%） / 1/3（33.3%） |
| 源码读取总次数 | 10 | 6 |
| 读取发布者已读的初始源码修订 | 3 | 3 |
| 同修订、同区段重复读取 | 0 | 0 |
| 实际执行验证 / 修复前执行 | 2 / 0 | 2 / 0 |
| 同配方、同源码、同启动指纹重复验证 | 0 | 0 |
| 输入 / 输出 token | 128,027 / 4,132 | 68,091 / 3,916 |
| 缓存命中 token / 命中率 | 82,944 / 64.79% | 42,752 / 62.79% |
| 供应商标价（美元） | 0.01898096 | 0.01255741 |
| Go 额度扣减（美元计量） | 0.01138858 | 0.00753445 |
| 余额扣款（美元） | 0 | 0 |

开启组首轮收到发现提示，调用 `find_load`，搜 `rollup parse summarize baseline` 得到三条记录。有效诊断在首条，另外两条报告源码已变化。模型在编辑前拿到有效诊断，结束时只报告使用该 ID。首批已找到目标，模型无须翻页。正式样本验证了按需发现、有效记录召回、识别过期记录和有证据支持的使用自报。

19 次转发均为 HTTP 200。恢复台账与逐请求用量对齐，两组中继已结算关闭且在途为 0。合计供应商标价 0.03153837 美元、Go 额度扣减 0.01892303、余额扣款 0。开启组少用了 46.82% 的输入 token，Go 额度扣减少了 33.84%，缓存命中率少了 2.00 个百分点。同一对中重复读原源码和实际验证次数各自相同。单对结果只覆盖这两次执行。Go 额度、标价和实际余额扣款按供应商报告分别统计。[OpenCode 账务字段说明](https://opencode.ai/docs/console/api/inference#cost)

原始会话事件、账务台账、裁判输出、参考字段校验、封存程序和归档夹具源码保存在 `C:\Users\Ye_Luo\.cache\codex-tb266-live-project-memory\pair-magpie-go-tb266`。独立重算见同目录的 `audited-summary.json`。

## 单独授权的全失效首批补跑

补跑沿用原题、原裁判和 Go 路线。四个独立发布会话各用旧修订实读三份源码并执行失败配方，发布同 ID、同诊断词汇的笔记。恢复原源码后，查询按原排名先看见这些已经失效的记录。补跑程序的 SHA-256 为 `3782dc0727560a9986ba88402eb91004cf92efe314844ed6be0abe4f3f18d345`。准入上限使用原开启组余量，为 13 次请求、171,909 输入和 46,084 输出 token，高峰无缓存估算上限为 0.1068735 美元。

模型完成一次 `find_load`，搜索 `rollup parse events diagnostics`。匹配总数 5，首批返回的三条均为 `source_changed`，含 `next_cursor`。通过最终 Chat 请求的逐项摘要核对，原样的工具结果进入了第 3 至第 8 次模型请求。模型发起 0 次续查，随后读取源码完成任务。目标召回为 0/1，三条返回记录中的可用数为 0，可用候选精确率无样本。最终说明基于当前源码重新推导，写下 `memory_used: none`，独立裁判 8/8。

补跑实际使用 8 次请求、86,789 输入和 4,032 输出 token，缓存命中 55,936 token（64.45%）。读取源码 7 次，其中 3 次读取发布者已读的初始修订。同修订同区段重复读取为 0。实际验证执行 2 次，同配方和源码的重复验证为 0。补跑供应商标价 0.01442990 美元，Go 额度扣减 0.00865796，余额扣款 0。原开启组与补跑合计 15 次请求、154,880 输入、7,948 输出 token，满足原开启组上限。三次运行共 27 条已结算 HTTP 200 回执，合计标价 0.04596827 美元，Go 额度扣减 0.02758099，余额扣款 0。

补跑台账、裁判、完整请求摘要核对和候选源码保存在 `C:\Users\Ye_Luo\.cache\codex-tb266-live-project-memory\pair-magpie-go-tb266-pagination`。正式开关样本与补跑分别计量。

## 翻页覆盖与本地复验

正式对照时，四条旧记录只绑定旧解析器读取。真实查询增加配方关键词后，页首出现有效诊断。补跑前补齐旧版三次实读和失败配方。Ubuntu 的确定性预检对 `rollup canonical events`、`rollup parse summarize baseline` 和 `canonical-events` 均复核了首批四条失效、下一页只返回带完好封存证据的目标。这个预检证明 Runtime 的续页能力，模型的实际续页采用由付费记录单独衡量。

Windows 的跨文件集成套件通过 9 项，付费项按原标记跳过。Python 计量和中继测试共 46 项通过，受影响 Rust 目标严格 Clippy、格式、文档和差异检查通过。

```text
python3 -B scripts/terminal_bench_pilot/run_project_memory_pair.py --binary coding_revision --out pair-magpie-go-tb266 --magpie-go --reference-fixture reference/fixture.json --live
python -B -m unittest scripts.tests.test_project_memory_pair scripts.tests.test_terminal_bench_relay
cargo test --locked --offline -j 2 -p agent-compose --test coding_revision_completion -- --test-threads=2
cargo clippy --locked --offline -j 2 -p agent-compose --test coding_revision_completion -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```
