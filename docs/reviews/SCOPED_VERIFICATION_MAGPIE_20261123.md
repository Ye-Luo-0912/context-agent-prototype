# 按当前要求判定验证覆盖

2026-11-23，在基于 `ca9a83af` 的共享工作树上接入按配方保存的验证观察与按宿主条目判定的覆盖情况。两条配方可同时选用。调整它们的顺序后，只要任务、源码版本和各配方的结果相同，收尾指引与必需项判定相同。Magpie 原失败样本本次在第 8 次请求提交最终答复，独立验收 46/46。[原生对照、请求和提交凭证](scoped-verification-20261123/evidence.json)

## Runtime 如何判定

- Runtime 在现有 `VerificationFact` 里保存来自原生验证工具的配方标识、修订、定义摘要、用途及已观察到的执行状态。投影取每条配方的最新结果并固定显示顺序，最后一次进程调用另有简短回执。无宿主验收绑定时，模型看到“范围待判断”，对照当前请求决定用哪条证据、是否继续探索。普通答复由原有回合提交路径发布。[记录与版本判定](../../crates/agent-runtime/src/execution/state.rs#L1196) · [提示投影](../../crates/agent-runtime/src/prompt.rs#L3720)
- 已声明的必需项继续使用 `TaskAnchor` 的宿主验收绑定。只有当前配方、声明、指令和工作区版本一致的可信 PASS 才能覆盖条目。同一配方后来失败，或同一必需域有当前失败，都会令已有回执无法满足条目。另一个明确声明的非必需域中，已确认退出的只读失败仍保留在执行账本里。当前必需项全部有有效回执时，这类失败可以保留为额外发现。缺少绑定、进程未结算或存在运行恢复债务时，持久关闭继续按现有权威判定。[条目回执](../../crates/agent-runtime/src/task.rs#L1496) · [执行账本](../../crates/agent-runtime/src/execution/state.rs#L1105)
- 源码变动使旧回执失效。冷恢复重验已记录的文件来源，原 Task、指令版本和当前证据可接续。继续运行一个无关配方不能恢复受已观察到的源码变动所影响的旧回执。没有已记录来源的外部改动仍超出本次本机文件复核覆盖。[恢复与文件重验](../../crates/agent-runtime/src/execution/validation.rs#L163) · [原生对照](scoped-verification-20261123/evidence.json)

## 本地验收

| 原生 `agent-session` 对照 | 结果 |
|---|---|
| Dynamic 与 Rolling 各执行正序和反序 | 四组的配方覆盖行、收尾建议一致。普通读取后两条配方仍在，源码均为 46/46 |
| 宿主必需项绑定基础配方，正序和反序执行 | 基础通过、扩展失败，覆盖均为 1/1，两组都持久关闭并记录一份 Current 验证引用 |
| 宿主必需项绑定扩展配方，先失败再运行基础配方 | 必需失败 1 项、覆盖 0/1，基础通过后 `task.complete` 仍被拒 |
| 已通过后在回合内改动源码 | 旧回执变为 stale，覆盖降至 0/1，关闭被拒 |
| 检查点封存后冷开同一 Task，源码一致 | 无绑定组保留两条观察，绑定组保留 1/1 覆盖并正常关闭 |
| 停机期间改动已观察的源码，再冷开 | 无绑定组两条回执均为 stale，绑定组 0/1，关闭被拒 |

上下文对照均为本机回环脚本驱动，真实运行文件工具、验证子进程和 Core/Runtime 提交。对照中的系统消息与工具数组逐请求一致。两条验证后首次请求的任务进展与决策观察合计从 3,593–3,694 字符降到 3,108–3,200 字符，减幅为 13.4% 左右。普通读取后保留配方信息带来 41–42 字符增量，正文桥接与工具结果仍走原有输出边界。[逐帧字符和配方顺序](scoped-verification-20261123/evidence.json)

## Magpie 原样本

从原计费缺陷、同一用户指令和两条只读检查开始，沿用 `auto/deepseek-v4.1-flash` 自动路由与每次最多 2,048 个输出 token。此前宿主使用 28 次决策预算，转发入口上限是 14 次。本轮把宿主预算对齐为 14 次，首次请求起由真实模型做全部选择。

模型在第 4 次修改 `meter.py`，第 5 次自行同批执行两条验证，看到基础通过和扩展失败后继续查看工具和当前源码，并再次验证基础行为。扩展失败后源码写入为 0 次。第 8 次以独立 `task.manage` 提交 `final_answer`，引用 `OBS-A2P9` 解释先按任务舍入再相加的区分作用。宿主将 2,453 字符正文作为序号 175 的助手消息，在序号 180 的屏障内提交。冷重开前后只检索到同一份答复，重开本身用了 0 次模型请求。原样本的普通回合交付后，Task 仍为 active。扩展检查为 25/45，独立当前契约裁判为 46/46。[原答复](scoped-verification-20261123/model-answer.txt) · [独立裁判](progress-guidance-20261122/grade_meter.py)

## 缓存与额度

| 可核对的回执 | 首次双配方失败 | 最近一次答复提交失败 | 本次 |
|---|---:|---:|---:|
| 转发到 Magpie 的请求 | 14 | 14 | 8 |
| 输入 token | 101,143 | 111,415 | 44,518 |
| 输出 token | 10,812 | 16,618 | 6,451 |
| 嵌套缓存读字段汇总 | 52,608（52.01%） | 61,312（55.03%） | 20,224（45.43%） |
| 存在 `cache_read_input_tokens` 时优先用该字段的汇总 | 10,752（10.63%） | 2,304（2.07%） | 18,944（42.55%） |
| 缓存字段不一致的回执数 | 9 | 12 | 1 |
| OpenCode Go allowance | 0.00173791，5 份 | 0.00039835，2 份 | 0.00664918，7 份 |
| WorkBuddy credit | 2.40，9 份 | 3.73，12 份 | 0.89，1 份 |

与最近失败相比，本次减少 6 次 Magpie 请求、60.0% 输入和 61.2% 输出。七份 Go 回执的缓存输入为 18,944 / 36,277（52.22%），该通道列出的余额扣款是 0。最后一份 WorkBuddy 额度回执在同时出现 Go 与 WorkBuddy 模型名称的响应中返回，缓存读字段分别为 1,280 和 0。整轮实际缓存比例待结算口径明确。上表逐通道记录消耗，自动路由和采样变化也参与了比较。实际跑过的八份请求只出现一种系统消息数组和一种工具定义数组。[发包摘要及逐笔计量](scoped-verification-20261123/evidence.json) · [首次失败](RECIPE_SCOPE_MAGPIE_20261123.md) · [最近失败及回放](ONE_DECISION_FINAL_REPLY_20261123.md)

## 工程核验

在 Windows 上构建原生宿主，Runtime 库通过 753 项，自主执行集成通过 57 项，Turn 集成通过 225 项，验证进展集成通过 7 项。Runtime 库有 2 项、Turn 集成有 1 项标记忽略。Turn 首次使用默认测试栈时有一条冷恢复用例发生栈溢出，复跑使用 `RUST_MIN_STACK=8388608`。原生夹具及原始日志位于 `target/prompt-behavior/scoped-verification-20261123-100244-845`。两份历史付费轨迹按其原有回执重算。本轮付费轨迹是新采样。

```text
cargo build --locked --offline -p agent-tui --bin agent-session
cargo test --locked --offline -p agent-runtime --lib --test autonomous_execution
cargo test --locked --offline -p agent-runtime --test turn
cargo test --locked --offline -p agent-runtime --test verification_progress_visibility
cargo check --locked --offline --workspace --all-targets
cargo clippy --locked --offline -p agent-contracts -p agent-runtime --lib -- -D warnings
python -B scripts/doc_consistency.py
```
