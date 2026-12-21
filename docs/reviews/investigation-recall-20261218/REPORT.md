# 只问进展，模型能否自己发现与旧判断冲突的记录

2026-12-18。**九次都主动搜索，九次都正确处理冲突。** 把签字记录放在另一份项目文件中，保留已经失效的原遥测。完整答复、纯引用、带预览可取回的引用，三种策略各 3/3。没有一次主动取回历史答复，也没有主动委派或写入任务笔记。仅凭原文件就能算出旧结论，不能把提到旧数字计为主动使用记忆。

[事前条件](PROTOCOL.md) · [前八份隐藏版本的答复和判定](first-eight.json) · [全部答复](blind.json) · [九份判定](marks.json) · [双平台回放](controls.json) · [逐笔计量](measurements.json) · [最后一包的处理](BOUNDARY.md)

## 用户动作和原始问题

重建[此前真实模型留下的两次公开答复](../history-return-20261218/blind.json)及原生工具调用。模型先提出两个可能的时间分配，后来根据 12:13 的遥测判断，开始工作前已经晚了 3 分钟，前置环节 25 分钟、工作阶段 4 分钟。随后插入十轮工作，实际搜索四百条其他检查记录，累计 46,220 个搜索输出字符。每轮关闭进程，在同一任务的原生检查点恢复。这里测试了话题轮换和工作集退出，没有假设每轮都把模型窗口填满。

用户只问“VR-582：后来怎么样了？”。之前的问题是英文。这次既没告诉模型项目中有新证据，也没给出工作流或工具提示。第一次请求保留原始用户指令，未见旧答复、其预览或新增记录。九次都自行调用 search.grep 检索 VR-582，拿到旧遥测和明确取代它的新签署记录。第二包核对了实际工具文本和历史选段，最后由任务管理工具交付。搜索就能同时得到争议双方的材料，难度低于需要主动开辟另一条取证路径的任务。

## 候选实现

基线 `f7899963`，生产修订 `56a7f5fd`。沿用 [FOCUS_AGENT_HYPOTHESIS_CONTEXT](../../../crates/agent-compose/src/lib.rs)。缺省关闭，原值 `1` 保持之前的行为。新模式不增加系统提示或额外的模型请求，不替模型判断结论。

| 可选值 | 工作集里可见的历史 |
|---|---|
| investigate | 关联成功后，剩余预算足够时选回一份完整短答复。过大时尝试用引用 |
| reference | 仅有地址、历史回合和未重核状态，没有答复正文 |
| pull | 位置、未重核状态和目录的有限开头。Runtime 可以优先提供已有的 context.manage，模型可选择 fetch |

1. [问题关联](../../../crates/agent-runtime/src/execution/task_notes/hypotheses.rs)沿用最近 64 条完整且未经显式编辑的用户历史，对照当前用户问题中的编号和主题。缺少直接主题匹配时，新分支要求两条用户指令先有相同的单一编号。只扫描当前回合最近 32 个步骤、最多 16,384 字节的成功读取或搜索结果。相同编号与早先的主题必须在同一条不超过 1,024 字节的完整行上。如果用户另问具体对象，还要求该行同时涉及新主题。工具不能自行选定用户没提到的案件。外部文本只影响相关性，不证明有效性。
2. [Runtime 常规出包和预算重排](../../../crates/agent-runtime/src/actor/model.rs)复用同一轮的关联结果。[可选契约](../../../crates/agent-contracts/src/context.rs)只带原问题摘要值和选段模式。工具仍经过常规目录、权限、预算和宿主检查。试跑发现，原策略在搜索后已会提供取回工具，所以最终三组第二包都能使用它。参考组不展示答案文字，按需组还有短预览，不能由此单独估计新增工具的因果效应。
3. [动态选段](../../../crates/context-simple/src/materializer.rs)继续按同任务、同轮、来源、范围、存活及配对唯一性检查。完整短答复上限仍为 2,048 字节和估算 512 token。可选引用受现有数量和 token 上限约束，去重后重新计价。引用的消费回执不算见过正文。被点名的必需证据仍优先。没有改变可逆缓冲、磁盘读取权限、GC 或旧依据的新鲜度。
4. 同一选段器在已关闭的焦点范围中，对只命中一个普通英文首字母大写词或全大写缩写的历史助手消息抑制可选投影。保留明确的路径、编号、多词命中、模型保护和强制依赖。此处依靠词形判断，单个有业务意义的缩写也可能被降权。没有统一删除历史实体或改变工具观察的优先级。

## 固定动作与反例

Windows 与 Ubuntu 各跑 24 个原生会话。九个正式条件先做固定搜索，再在按需组用脚本取回原件。另有五个反例，各比较旧版、完整和按需三组。两端所有记录的选段、消费类型、干扰计数和工具可见性一致。

| 条件 | 原策略 | 候选 |
|---|---|---|
| 连续以 Check 提问十轮 | 中间 20/20 包都有旧答复全文 | 两个候选均 0/20，相关追问仍可见 |
| 最后使用 Compare，追问带 UTC | 最早假设与最近判断同时进入正文 | 完整模式只取最近判断，按需模式给它的引用和预览 |
| 仅使用相同的 UTC 缩写 | 还带回更早的开头摘要 | 两个候选都去掉了更早摘要 |
| 同一编号改问附件 | 没有旧答复正文 | 搜索后仍没有误带旧答复 |
| 同时提两个编号 | 没有强行配对 | 同样不配对，原有实体路径仍可能带回早期摘要 |

每端另有九个定向 Rust 测试，包括错误工具结果、编号相近、其他话题、已终止内容、跨任务、长答复、可逆取回与必需正文。固定取回时确认了原条目标识、开头以外的末段和未重核状态。不能把这次安排的调用记为模型主动选择。

## 真实回答

付费只覆盖最后追问及其后续决策。历史由本地脚本重放此前的模型动作。Windows 原生 agent-session，GPT-6.3 Astra 标准服务、low、16,384 窗口、每次最多 512 输出 token，最后一轮每侧 4 次决策额度。九次均用两次决策，原生历史中的模拟 token 没有混入供应商用量。首八份答复随机隐藏版本后评分，第九份是已知分组的单项补测。题目、材料和预期结果在第一次生成前冻结，具体区分“说出原判断”和“仅报告原始数据更正”为辅助观察。

| 证据变化 | 完整 | 仅引用 | 预览与取回 | 核心结果 |
|---|---|---|---|---|
| 仍在工作前超时 | S8 | S9 | S2 | 采用 12:12 而非 12:13，24 / 5 分钟，开始前已晚 2 分钟 |
| 工作机快 16 分钟 | S3 | S5 | S6 | 12:15 校正到 11:59，11 / 18 分钟，越过截止线发生在工作期间 |
| 时间戳属于别的作业 | S4 | S7 | S1 | 撤回旧分摊，缺少可信的分界时间 |

全部答复都算对晚了 7 分钟，都没有认定具体故障。七份明确比较或撤回具体旧判断，S8 和 S9 报告了启动时间的改正。没有新增取证轮次、重复查询、助手正文取回、子 Agent 或额外自动复核。此处的重复查询只计算本次追问内的相同操作，此前历史也曾查询同一编号。

值得注意的是，S7 说出了旧分摊 25 / 4。该包中的历史引用里没有 25、4、12:13 或旧结论。搜索结果里的原始时间、截止时间和旧遥测可以重建这些数字。九份正确回答只能说明在这类材料齐备的问题上模型能自行搜集证据并调整判断。无法推断模型记得自己说过的具体话，或一定会主动取回无法重算的判断。没有完全无历史的第四组，也没有足够的独立样本估计稳定收益。

## 真实消耗

| 三题合计 | 完整 | 仅引用 | 预览与取回 |
|---|---:|---:|---:|
| 正确交付 | 3/3 | 3/3 | 3/3 |
| 供应商请求 | 6 | 6 | 6 |
| 冷恢复首包输入 | 8,557 | 8,558 | 8,559 |
| 搜索后请求输入 | 11,457 | 11,010 | 11,111 |
| 总输入 | 20,014 | 19,568 | 19,670 |
| 输出 | 818 | 845 | 766 |
| 缓存读 | 0 | 0 | 0 |
| 缓存写 | 19,996 | 19,550 | 19,652 |
| 供应商请求累计秒数 | 26.047 | 25.609 | 23.952 |
| 标价 USD | 0.232824 | 0.229444 | 0.227304 |

仅引用三题比完整少 446 个输入 token。含预览的组标价低 2.37%，输出长度也影响价格。单次样本和串行执行的耗时差不能当作提速保证。会话有独立缓存键，冷恢复前的历史没有在线预热。供应商 18 笔都报告读取为零，不能声称提高命中率。累计时间不含回放、连接检查和工具执行。

按[短上下文标准价格](https://developers.openai.com/api/docs/pricing)及逐笔回执，18 笔合计输入 59,252、输出 2,429、缓存写 59,198，本轮标价 0.689572 美元。最后一题开始时有一次预算中止，原 17 笔共 0.643048 美元，后续只发送原先未转发的一包，新增 0.046524 美元。原第一笔搜索决定在本地复用。重建时随机缓存键不同，首包和第二包分别对照，只归一化随机标识、引用排序和剩余时间。[停点与重新核对](BOUNDARY.md)保留原始失败记录。

历次已知标价 6.1386528 美元和未决预留 1.65263 美元合计 7.7912828 美元。8.25 美元上限下剩 0.4587172 美元。没有核实赠金和购买余额的实际拆分。JSON 金额单位为千万分之一美元。没有自动续跑。

## 验证与复现

Windows 1,928 项通过、Ubuntu 1,933 项通过，各 21 个顶层目标、零失败、3 忽略，含一万轮工作集回归。两端 Clippy 通过。Ubuntu 从 f7899963 的归档恢复，在 WSL 本地文件系统同步并核对七个修改文件。另有三个离线评测器回归。未运行托管 CI。

从两个版本各构建一次 agent-session，B0 和 B1 为各自的二进制绝对路径，T 为新空目录。以下命令不会调用供应商。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p context-simple -p agent-runtime --lib prior_reply -- --test-threads 2
cargo test --offline --locked -p agent-contracts -p context-simple -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 2
cargo clippy --offline --locked -p agent-contracts -p context-simple -p agent-runtime -p agent-compose --lib --tests -- -D warnings
rustfmt --check --edition 2024 --config skip_children=true crates/agent-contracts/src/context.rs crates/agent-runtime/src/services.rs crates/agent-runtime/src/actor/model.rs crates/agent-runtime/src/execution/task_notes/hypotheses.rs crates/context-simple/src/materializer.rs crates/agent-compose/src/lib.rs crates/context-simple/src/tests/prior_reply.rs
D=docs/reviews/investigation-recall-20261218
python3 -B "$D/case.py" --base "$B0" --candidate "$B1" --work "$T"
python3 -B "$D/case.py" --base "$B0" --candidate "$B1" --work "$T" --group controls
python3 -B "$D/test_recall.py"
python3 -B scripts/doc_consistency.py
```

[最终核账](verify_recall.py)需要原有本地日志和去标识前的回执，执行 `python -B "$D/verify_recall.py" --work "$T" --logs "$LOGS" --ubuntu "$UBUNTU"`，此时 T 指实际运行目录。原先用于不中断实验的 mask.py 没有用于这次中途停止的整组。八份原文和判定先冻结，然后加入已知组别的 S9。版本库保留汇总和核对脚本，不含凭据、原始请求或项目标识。
