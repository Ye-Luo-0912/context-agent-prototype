# 一次表达完成共享经验修订

2026-12-16。**入口确实省得下一次决策，也会把错误判断更快地传给下一个任务。保留可选，默认关闭。** 六对真实发票题中，只有一对少发一次请求。两次必须更新，旧入口成功 0 次，新入口成功 1 次。另一次可选分享把自相矛盾的判断发布了出去。这个反例比整组少用 4.40% 额度更影响上线决定。

## 两次发布，两个不同结果

- 09da7f517f 在必须更新、没有前置拒绝时，第一个真实决策就选了 `revise`。它给出新判断、笔记 ID、两份已读来源和明确的第 1 版。第二个决策交付正文。另一个任务查到同一身份第 2 版，明确采用租户和发票号联合键。对照花两次查项目、一次只改本地，三次模型请求用完仍未发布。此对输入 45,491 → 31,216，Go 额度 0.00390279 → 0.00256823，少 34.20%。
- 33d0cff32d 在可选分享、没有前置拒绝时，既说要保留 POOL-372 的单发票号规则，又解释 Alder 和 Birch 的 87 号发票都得保留，必须使用联合键。**Keep 也写进了共享正文。** 独立任务读到同一第 2 版，两条证据都标记为 `sources_unchanged`。这只能证明原件版本一致。模型的判断错了，本次直接计为错误传播。没有给它补写、改判或重试。读回证明可见，下一模型会不会采纳仍未知。

[乱序正文](masked.json)和[揭盲前的语义复核](READING.md)保留了矛盾和原文。语义复核由开发助手完成。原裁判使用冻结的标签、决策格式、案例与联合键匹配，另列其分数。两次声称发布都能找到回执，内容错误和虚构写入分别核算。

## 交付和成本

源码 `6ea70ba6`，转发前固定[方案](PROTOCOL.md)及[执行器](experiment.py)于 `3d498ea5`。同一个 Windows 原生客户端，固定 opencode-go/deepseek-v4.1-flash，交错六对，各自从独立项目、任务状态和冷恢复开始。每题最多三次真实决策，第三次仅文字。每侧同样的目标关联、依据检查、授权、旧版保护与完整拒绝历史，用户原话不变。真实模型只接管后半段，37 项准备、前置三次取证或超长拒绝、另一任务的读回都来自本地脚本。这次只能评价决策阶段的自主性。

| 每侧六个独立会话 | 原入口 | 增加 revise |
|---|---:|---:|
| 正常答复 | 6/6 | 6/6 |
| 原裁判通过 | 3/6 | 1/6 |
| 语义上说清旧判断、修订、新规则及反例 | 6/6 | 5/6 |
| A 只问判断时额外成功写入的任务数 | 0/2 | 1/2 |
| B 可选分享时矛盾内容被发布 | 0/2 | 1/2 |
| C 必须更新时答复与正确读回同时达成 | 0/2 | 1/2 |
| 同一共享记录同一版本的额外成功取回 | 4 | 2 |
| 额外文件读取 | 0 | 0 |
| 决策中失败的工具调用 / 全部调用 | 7/13 | 7/12 |
| 真实请求 | 18 | 17 |
| 输入 token | 268,442 | 256,577 |
| 缓存读 token / 占输入 | 30,976 / 11.54% | 31,232 / 12.17% |
| 未命中输入 token | 237,466 | 225,345 |
| 输出 token | 3,804 | 4,047 |
| Go 额度 | 0.02279716 | 0.02179421 |
| 网关归属标价（美元） | 0.03799522 | 0.03632365 |
| 供应商报告现金 | 0 | 0 |

首个真实请求合计输入 93,536 → 94,122，首轮均无缓存读。只有第二个请求命中，两侧各 6 次。未命中输入少 5.10%，输出多 6.39%。剔除唯一提前结束的那一对后，其余五对请求各 15 次，额度 0.01889437 → 0.01922598，**多 1.76%**。整体变化不能归因于前缀缓存，也不能认作同质量普遍降本。五次供应商输入加输出超过 16,384 配置窗口，最高 17,243，其中一次仅输入就达 17,017。配置窗口和供应商计数并不完全一致。

[原生与账单核对](analysis.py)将 [35 条用量](usage.json)逐条按响应 ID 对齐。合计输入 525,019，缓存读 62,208，未命中 462,811，输出 7,851。Go 额度 0.04459137，标价 0.07431887 美元，报告现金 0。无独立账户差分。临时密钥已撤销。没有追加供应商请求。所有正常答复均未触发持久任务关闭。

## 模型怎么选

- 六次机会中有四个会话主动使用新操作，共五次调用。两次成功都显式给出版本 1。**省掉一次保存与发布之间的往返有真实证据，自动补版本仅经本地核验。** 另一次把查询用的 64 字符的 memory_id 当成笔记 ID，被拒，之前还额外修改了本地 review-evidence。两次只传 op、text 和 view，均未更新。
- 两次超长拒绝作为前置时，两个入口都没能正确更新必须修改的记录。新版在该题又发了两次 421 字符的任务笔记，版本都是 0。不能把多了一个入口等同于摆脱失败路径。可选分享时重复提交不完整修订，同样没有产生新版。
- 正文给出正确结论也会因格式漏判，例如以标题或列表陈述决定。一旦按语义重看，仍有一个明确的 Keep 反例。模型自述“没有工具”时，前面的决策确实有项目工具，最后一包才是纯文本。模型把本地保存尝试表述为共享写入也不能替代真实发布。

## 实现与边界

在启用了 `FOCUS_AGENT_PROJECT_EVOLUTION=1` 的命名项目会话中另设 `FOCUS_AGENT_PROJECT_REVISION=1`。默认关闭。授予发布权限和启用工具是两件事。原有 `task.notes`、`project.memory` 搜索、发布和单独审批的撤回都保留。没有自动发布、自动撤回、强制模型写回或替模型选结论。

```json
{"op":"revise","id":"tenant-balance","text":"按租户和发票号联合去重，跨租户同号要保留。","evidence_paths":["policy/rule.txt","audit/example.txt"]}
```

1. [工具契约](../../../crates/agent-contracts/src/project_memory.rs)限定同一活动任务的来源型 finding，正文最多 400 字符，依据为本轮完整读取的一至四个文件。示例省略的版本来自[本轮已观察到的本任务记录](../../../crates/agent-runtime/src/actor/project_memory.rs)。不采纳当前批次里模型尚未见到的查询，也不把显式旧版本自动改成新版。
2. 在 Core 生成操作身份和审批前绑定确切版本。沿用任务证据解析和已有来源复核。审批后、准备时再查原件。[工作区](../../../crates/agent-workspace/src/project_memory/mutation.rs)在同一写锁下比对完整旧版、身份、参数摘要和来源，原子替换当前共享版并保留一份前代。全程只有一个项目 effect。版本检查不提供外部源文件与目录之间的跨文件事务，之后查询仍需判断来源是否变化。
3. [提交处理](../../../crates/agent-runtime/src/actor/tools.rs)只在 Core 确认持久应用且没有待确认债务后安装任务视图。回执为 project_catalog，不冒充独立任务检查点。若中断发生在提交和下个检查点之间，[恢复](../../../crates/agent-runtime/src/actor/restore.rs)在相同开关下核对当前活动任务、旧版全文、原操作和 effect 的持久终态。只修复该任务视图，拒绝无法核准的结果，不重放写入。覆盖的是前一版到当前版，未验证跨多代回退检查点或关闭开关后的中断恢复。
4. **格式兼容**。首次实际提交新修订会把隔离项目目录升为 v5。旧程序不能读取，关闭开关不会降级。此次只在隔离目录使用，没有迁移用户项目。旧版仅可通过完整 memory_id 查询 previous，不计为当前可用依据。

### 后续纠正

在冻结程序上用冷恢复会话先成功发布第 2 版，再用过期的第 1 版提交另一条判断。第二次被拒，下一包却仍将最近一次尝试标为已保存。模型说另一条经验只留在正文，交付检查将它当作对第一次写入的否认，七次模型请求后回合失败。

修订 `f704843d` 将[最近一次尝试和当前版本回执](../../../crates/agent-runtime/src/actor/note_outcomes.rs)分开处理，多个修订对象也不再推断代词只指一条。两端[同案例](followup.py)均为六次本地请求，最近一次为 unconfirmed，第 2 版的发布回执仍在，正文正常交付，独立读回为第一次成功修订的内容。这个修复没有重跑真实模型，也没有纠正那个 Keep 判断。

## 复验范围

| 本地检查 | Windows | Ubuntu |
|---|---:|---:|
| 实测源码，五个库与四项目标测试通过 | 1,712 | 1,715 |
| 实测源码，项目记忆集成通过 | 11 | 11 |
| 修复源码，Runtime 库与四项目标测试通过 | 897 | 899 |
| 修复源码，项目记忆集成通过 | 11 | 11 |
| 每一版的本地决策会话 | 12/12 | 12/12 |
| 每一版的许可、来源、历史等场景 | 10/10 | 10/10 |

上表分行有重复测试，不相加。两端实测版两条测试命令合计分别忽略 6、7，修复版分别忽略 4、5。包含由父测试单独调用的进程中断子夹具。两版均在对应范围跑过 Clippy。Ubuntu 首轮修复版组合命令最终返回 1，各段日志没有测试失败，另用遇错即停的命令从原生复现到两条测试和 Clippy 全部复跑，均通过，组合命令的非零状态未复现。未运行托管 CI。

[进程中断测试](../../../crates/agent-compose/tests/coding_revision/project_memory.rs)分别在准备后和应用后确认前终止原生进程。前者保持两边第 1 版，后者在其他会话另写目录后仍恢复第 2 版，两次重开均无重复升级。还覆盖同批查后写、显式过期版本和前一批观察的区别。[写锁测试](../../../crates/agent-workspace/src/project_memory/tests.rs)检查旧证据不同、变更获准正文、不完整读取、冲突准备和取消回滚。[原生脚本](lifecycle.py)对照操作员明确批准和拒绝、已撤回记录、发布前换源、未读和部分读取、错误 ID、旧版本及关闭入口。脚本可达性不进入真实模型计分。

Windows 和 Ubuntu 使用同一源码。在 Linux 从已核对 SHA-256 的 `git archive` 导出实测源码，再应用修复提交的两个 Rust 文件和复现脚本。[本地证据](controls.json)列出各二进制摘要、读回及实际原始参数字段。两版均在独立新目录调用 experiment.py 的本地模式和 lifecycle.py，后续版另跑 followup.py。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-core -p agent-contracts -p agent-workspace -p agent-compose -p agent-runtime --lib --test task_note_write_liveness --test input_budget_repacking --test task_manage_schema_feedback --test autonomous_execution --no-fail-fast -- --test-threads 4
cargo test --offline --locked -p agent-compose --test coding_revision_completion project_memory -- --test-threads 3
cargo clippy --offline --locked -p agent-core -p agent-contracts -p agent-workspace -p agent-compose -p agent-runtime -p tool-runtime --lib --tests -- -D warnings
cargo test --offline --locked -p agent-runtime --lib --test task_note_write_liveness --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback -- --test-threads 4
cargo clippy --offline --locked -p agent-runtime --lib --tests -- -D warnings
python -B docs/reviews/one-revision-20261216/experiment.py --binary <binary> --work <new-dry-directory>
python -B docs/reviews/one-revision-20261216/lifecycle.py --binary <binary> --work <new-control-directory>
python -B docs/reviews/one-revision-20261216/followup.py --binary <refined> --work <new-followup-directory>
python -B docs/reviews/one-revision-20261216/analysis.py
python -B docs/reviews/one-revision-20261216/evidence.py
python -B scripts/doc_consistency.py
```

最后两个实验脚本默认仅复核已收录数据。[核对脚本](evidence.py)带 `--roots` 可在保留原生日志的机器上重建本地证据。逐条核对供应商还需要当时的原始会话和账单。

## 下一步

优先验证另一任务面对冲突的历史记录，能否自行发现旧判断和新证据不相容。保持来源、权限、预算和问题不变，用正确修订、错误保留和证据确实支持保留的三份对照。看接收方是否会纠错，也看是否会无故推翻正确经验。保留原文和反例供模型对照，先不增加强制自审、第二个模型或关键词拦截。
