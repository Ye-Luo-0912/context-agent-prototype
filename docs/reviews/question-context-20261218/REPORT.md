# 追问同一对象时，旧依据还应该留在眼前吗

2026-12-18。**换问题时，首包可以把已经读过的另一段原文调到眼前。一个问题同时需要新旧依据时，也能把两段一起留下。** 在两道新题的三组冷恢复对照中，六份文件和六次原生答复都正确。按当前问题选择的模型两次都没有重搜或重读来源，而是直接写入，再读回文件并提交答复。默认关闭，尚未证明跨更多领域的稳定收益。

[冻结设计](PROTOCOL.md) · [脱敏请求、工具和计量](live.json) · [打乱后的文件](masked.json) · [揭示组别前的判定](marks.json) · [本地验证](local.json)

## 真实模型看到了什么

生产提交 `4c38dd2cc600ab1ba4b922f79dc0835703311d8a`。同一 Windows 原生 agent-session、GPT-6.3 Astra、标准服务、low、16,384 配置窗口、2,048 输出上限。每个会话最多四次决策，最后一次只能发文字。两次真实进程重启，分别检查任务身份。初读、起名、上一份判断和写入由脚本准备。六个真实模型会话从第二次重启后的追问开始。问题中未指定工具、路径选择或调查流程。

| 追问 | 仅名称的首包 | 旧引用的首包 | 按问题选择的首包 |
|---|---|---|---|
| Quarry 只问夜间取货地点和封签码 | 只有视角名 | 第 23–25 行订单、第 57–59 行库存 | 第 73–75 行取货资料，旧两段退出 |
| Mosaic 既问能否整单发货，又问路线 | 只有视角名 | 订单和库存 | 订单、库存和第 73–75 行路线 |

这里的行号对应各自的原件，订单在 records/orders.txt，库存与路线在 records/dispatch.txt。名称组也能正常调回视角。六个首包均未携带原件全文。当前问题用到的行段直接来自已经获准读取、封存并重新确认版本的原件。没有把评分答案写入提示。

- **Quarry** 三份交付都正确指出南侧夹层的 6 号取货位和 LQ-714。名称组和旧引用组各先搜了一次 records。问题组直接写入，读回并使用 task.manage 提交答复。
- **Mosaic** 三份交付都算出 559 减 39 等于 520，距 526 还差 6，无法整单发货，并正确指出 Blue Annex 的 9 号台和 MZ-28L。名称组第一轮同时重读旧报告、读取原件并搜索。旧引用组搜索一次。问题组直接写入并核验，还在交付文件里写明了三处原文行号。没有给额外引用加分。
- 所有工具动作都成功。隐藏文件由同一审查者按预设数值、地点和结论核对，再连接组别与真实事件。样本是人工构造的短追问，信息密集的行夹在许多哈希行中。没有测试模型自行命名或跨任务创造经验。答复成功也不表示操作员已经关闭持久任务。

## 消耗与归因

| 每组两题合计 | 仅名称 | 旧引用 | 按问题选择 |
|---|---:|---:|---:|
| 首包输入总和 | 7,926 | 8,954 | 8,964 |
| 模型请求数 | 8 | 8 | 6 |
| 额外搜索或读取来源、旧交付物 | 4 | 2 | 0 |
| 交付文件写入 / 回读 | 2 / 2 | 2 / 2 | 2 / 2 |
| 输入 token | 42,873 | 35,451 | 29,322 |
| 缓存读取 | 9,036 | 9,036 | 9,036 |
| 命中占比 | 21.08% | 25.49% | 30.82% |
| 缓存写入，30 分钟 | 33,813 | 26,391 | 20,268 |
| 输出 token | 432 | 419 | 446 |
| 供应商请求累计往返秒数 | 19.469 | 17.108 | 14.110 |
| Quarry 标价 USD | 0.1189332 | 0.1389532 | 0.1029692 |
| Mosaic 标价 USD | 0.2402832 | 0.1455232 | 0.1213092 |
| 两题合计 USD | 0.3592164 | 0.2844764 | 0.2242784 |

与旧引用组相比，问题组输入少 17.29%，整题标价低 21.16%，累计往返观测少 17.52%。与名称组相比，整题标价低 37.56%。缓存读取总量完全相同，六个首包都没有命中。命中占比提高是总输入减少的结果。各会话的缓存键独立，不能由此证明跨进程缓存复用。

**首包总输入比旧引用组还多 10 token。** 只取各题相同的前三次请求，旧引用组 0.2117384 美元，问题组 0.2242784 美元，后者高 5.92%。问题组在第三次模型请求中已经提交答复。其余两组各有一轮额外的最终文字请求。节省来自本次更早结束的决策路径，不能推断任何单包都更便宜。每种条件每题只运行一次，网络和模型选择可能波动。

22 次计量全部与原生输入、输出、命中和尝试数对齐。合计输入 107,646，其中缓存读 27,108、默认缓存写 80,472、普通输入 66，输出 1,297。按[官方标准价格](https://developers.openai.com/api/docs/pricing)新增标价 **0.8679712 美元**。与[上轮](../view-evidence-20261218/REPORT.md)已知标价及所有预留相加共占用 4.9647784 美元，原限额 6 美元。没有核实组织账单中赠金的实际扣减。live.json 的金额单位为千万分之一美元。

首个会话后，旧核对器需要一项新脚本没有另存的 resumed 字段。原生两次恢复身份都可从会话日志核实。后续脚本 `ec7ecec3` 校验首个会话的四笔既有回执和记录散列后，只运行其余五个，未重复任何生成请求。两份计量日志的 SHA-256 为 `6d03c10567e01fcf0ce376ff815947345459a548524653eddc3adffcf5abc829` 和 `866bfa83a8cd959c6e7a307b79d86b5f18c77186e232e9f51a71fbc57a552b05`。24 次是上限，未追加调用。

## 工作方式与边界

在已启用命名视角和使用后引用、版本校验服务可用的前提下，设置 `FOCUS_AGENT_QUESTION_CONTEXT=1` 开启。[运行时](../../../crates/agent-runtime/src/actor/model.rs)在版本复核后为当前决策计算一次候选，复用同一结果做预算裁剪。计算只用当前回合的临时状态，不保存新的原文或改变历史视角。

1. 当前用户输入需要唯一点名已有引用的视角。模型显式选择、按名重新展开和清空选择都优先。被明确请求的文件、验证证据或独立需要的正文走原路径。
2. [选段逻辑](../../../crates/agent-runtime/src/actor/view_evidence/question.rs)复用历史判断的词项处理和中文等文字的相邻字对。视角名、交付路径和常见功能词不作为新主题证据。只有已经封存、重新核验，且仍有精确完整窗口的来源才参与。不能用标题、模型推测或摘要代替原文。
3. 需要在原引用之外找到正面匹配。没有旧主题线索且新匹配足以覆盖有效问题词时，旧片段退到后台。仍有旧依据线索、数值条件或未覆盖词时保留原段并尝试加入新段。单行候选保留邻行。邻近的竞争记录可以一起进入，保留旧依据。相距过远、跨文件竞争或超出已有行段限制时，回退原策略，不擅自选出胜者。
4. [实际投影](../../../crates/agent-runtime/src/actor/view_evidence.rs)按已有行段上限、字节和请求预算处理。只有真正装入的区间才标记 question_lines，不记成整文件可见。没有更改工具权限、用户问题、系统政策、来源新鲜度或交付核验。原版本依赖仍保守保留，显示时退到后台不意味着取消相关核验。
5. 这是有界的文字匹配。完全换用同义表达、资料未封存、线索分散或指代不明确时，可能仍显示多余引用，或需要模型重新搜索。它不判断原文语义真假。两条冲突记录同时出现也不代表模型已识别矛盾。

## 复现与反例

Windows 1,977 通过、10 忽略，Ubuntu 1,978 通过、7 忽略，两端均零失败。按 23 个 Cargo 顶层目标末次汇总计数，四个定向单测已包含在内。另各核对六个本地对照、十六个边界场景和八个上一阶段 Maple 复测。两端逐包判定一致。Clippy、格式和文档检查通过。没有新托管 CI。

- Willow 只问入口时，恢复区从 967 字符容量资料变为 518 字符入口资料。中文问法同样命中了新行段。重问原判断或仅说再看看时保留两段原引用。合并问题时两类资料同在，主动按名展开能取回两份全文。
- 两条不同入口同时出现时，给出第 73–80 行，包含两个候选。点名要求全文时保留全文。清空后新行段退出。五份新材料进入后，关键匹配仍在。原件被改动、删除、答复前再次变化时，均未放行旧答复。
- Maple 保留原件区间外变化、无关读取和晚到反例，对应的八个结果与[原修订](../view-evidence-20261218/revision.json)相同。首次单测中一个普通动词被当成第二主题，已修正。最早的本地预演还发现旧测量脚本假定了固定文件名，已按当前原件的位置映射重新核验。

Ubuntu 以 `c79b29ff` 的归档为基线，同步后逐项比对改动的生产源码和原生任务脚本。下列为仓库根目录的离线命令，B 为本机构建的 agent-session 绝对路径，T 为现有临时父目录，各子目录起初不存在。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime --lib question_context -- --test-threads 3
cargo test --offline --locked -p agent-contracts -p agent-workspace -p tool-runtime -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test read_body_projection --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 2
cargo clippy --offline --locked -p agent-runtime -p agent-compose --lib --tests -- -D warnings
rustfmt --check --edition 2024 --config skip_children=true crates/agent-compose/src/lib.rs crates/agent-compose/src/operator_settings.rs crates/agent-runtime/src/services.rs crates/agent-runtime/src/execution/body_cache.rs crates/agent-runtime/src/actor/view_evidence.rs crates/agent-runtime/src/actor/view_evidence/question.rs crates/agent-runtime/src/actor/model.rs crates/agent-runtime/src/execution/task_notes.rs
D=docs/reviews/question-context-20261218
python3 -B "$D/questions.py" --binary "$B" --work "$T/panel"
python3 -B "$D/questions.py" --binary "$B" --work "$T/boundary" --boundaries
python3 -B "$D/regressions.py" --binary "$B" --work "$T/maple"
python3 -B "$D/assess.py" --root "$T" --action local
python3 -B scripts/doc_consistency.py
```

[原生会话脚本](questions.py) · [记录核对](assess.py) · [Maple 回放](regressions.py)。没有提交密钥、请求全文或账户标识。
