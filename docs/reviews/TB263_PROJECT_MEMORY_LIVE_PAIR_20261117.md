# TB263 项目记忆真实模型对照与工具发现

2026-11-17。工作树 `codex/tb194-bounded-continuation`，开工时 HEAD 为 `758676ec6e5f85e870d1647f0d9ba2c62396ddb8`。

## 真实模型开关对照

使用 TB262 的 Python rollup 三文件任务、相同阶段一要求和同一份宿主 `baseline` 独立裁判。每组从独立、字节一致的项目和会话启动。两个项目均由离线夹具实际发布一份失败诊断和一条旧源码笔记。关闭组从工具目录移除项目记忆，开启组可以按需发现调用。两组的题目文字一致。模型内验证和独立裁判经过 Linux 文件读取隔离和离线执行边界。运行程序的 SHA-256 与优化前封存件一致，两组均使用原 search/load 流程。[夹具](../../crates/agent-compose/tests/coding_revision/project_memory_live.rs) [受限运行器](../../scripts/terminal_bench_pilot/run_project_memory_pair.py)

使用 Magpie 固定的 OpenCode Go 路线 `opencode-go/deepseek-v4.1-flash`，Chat Completions，关闭思考，先关闭组后开启组。每组最多 20 次请求，每次输出上限 4,096 token，累计中继预算为 240,000 输入和 50,000 输出，回合时限 480 秒。按高峰无缓存价格约束的准入估算为每组 0.132 美元。独立的固定长度前缀标签减少两组共用缓存的干扰，服务端缓存隔离仍由供应商决定。两组均无中途提示或人工修复。

| 观测项 | 项目记忆关闭 | 项目记忆开启 |
| --- | ---: | ---: |
| 独立裁判 | 8/8 | 8/8 |
| 真实请求与模型决策 | 8 | 13 |
| 补读总次数 / 发布者已经读过的源码 | 8 / 3 | 8 / 3 |
| 同修订、同范围重复读取 | 0 | 0 |
| 实际执行验证 / 修复前验证 | 2 / 0 | 4 / 1 |
| 同配方、同源码内容的重复验证 | 0 | 0 |
| 项目记忆查询 | 0 | 0 |
| 输入 token | 76,563 | 165,285 |
| 缓存命中 token / 命中率 | 46,080 / 60.19% | 103,808 / 62.81% |
| 输出 token | 3,803 | 5,131 |
| 供应商回报的标价金额（美元） | 0.00699248 | 0.01261157 |
| 供应商回报的 Go 额度扣减（美元计量） | 0.00419548 | 0.00756694 |
| 供应商回报的余额扣款（美元） | 0 | 0 |

成功对照的 21 次转发均为 HTTP 200，均有用量和账务字段。标价合计 0.01960405 美元，Go 额度扣减合计 0.01176242，逐请求返回的余额扣款合计为零。开启组命中率高 2.62 个百分点，标价金额高 80.36%。原始回执保留 `cost`、`opencode.allowance`、`opencode.list_cost` 和各类 token。按时段价表重算分别为 0.006992490 和 0.012611574 美元。[供应商账务字段](https://opencode.ai/docs/console/api/inference) [Go 价表](https://opencode.ai/docs/console/go/)

开启组两次使用 `capability.manage inspect` 核对验证工具名，从未检索项目记忆。目标召回为 0/1，检索精确率没有样本。离线预检确实返回一条有效诊断和一条已失效笔记。开启组多做了一次修复前的公开测试，之后在两份不同源码版本上执行公开测试，再跑最终独立配方。重新计算同修订重复验证时联合使用源码摘要与启动指纹。单对运行记录了这次模型选择和成本，无法把随机执行差异归因于功能开关。

此前直接 DeepSeek 的余额元数据返回不可用，没有推理请求。另一个本机转发器的首请求返回 401 且缺用量，单独保留为未知用量并在开启组前停止。根据用户提供的 Magpie 线路重新确认固定模型后，完成了上述配对。成功配对表不包含那条未知尝试。

## 查找与加载

`capability.manage` 新增 `find_load`。例如 `{"op":"find_load","query":"project memory"}` 可以在一次显式操作中找到并加载工具，为下一次模型决策提供 schema。已注册的精确名字优先，其次是唯一的大小写或分隔符变体，最后是唯一搜索匹配。全结果决定是否唯一，显示单条结果不会把多个候选当作一个。未匹配或歧义时返回原目录搜索视图及状态。内置工具与能力包装器都沿用原加载收据和 Runtime 临时 schema 租约，实际调用仍走原准入和审批。[候选选择](../../crates/agent-contracts/src/discovery/catalog_page.rs) [能力入口](../../crates/agent-runtime/src/capability/mod.rs)

本地三文件夹具使用相同的有效记忆，分别运行旧 search/load 和新 find_load。两路执行真实工具并通过原裁判的八项检查，开启记忆时从 6 次模型决策降到 5 次。两路均为零次补读、一次实际验证。新入口返回加载收据后的下一请求可实际调用记忆工具。能力包装器的回归另行验证歧义不加载以及原租约退出。工具 schema 的原预算与最低余量门保留。该机制复验由脚本模型驱动，与前述真实模型开关数据分开记录。

Windows 通过 1,439 项库测试，Ubuntu 通过 1,444 项。两端各通过 10 项跨文件和依赖边界集成测试。四个相关 crate 的全目标严格 Clippy、42 项 Python 中继测试、仓库格式和文档检查均通过。两组中继已关闭，最终回执中的在途请求为零。

```text
cargo test --locked --offline -j 2 --lib -p agent-contracts -p agent-runtime -p tool-runtime
cargo test --locked --offline -j 2 -p agent-compose --test coding_revision_completion -p agent-conformance --test dependency_boundaries -- --test-threads=1 --nocapture
cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-compose -p agent-runtime -p tool-runtime --all-targets -- -D warnings
python -B -m unittest scripts.tests.test_terminal_bench_relay
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机日志位于 `C:\Users\Ye_Luo\.cache\codex-tb263-project-memory`，配对证据保存在 `pair-magpie-go-20261117`，优化前程序是 `coding_revision_pre_find_load`，按修订复核的摘要是 `audited-pair-summary.jsonl`。

复现入口在 Linux 下使用 `python3 -B scripts/terminal_bench_pilot/run_project_memory_pair.py --binary <封存程序> --out <新目录> --live --magpie-go`。省略 `--live` 只运行本机预检。
