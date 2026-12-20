# 模型上次是怎么判断的，十轮工作后还能接得上吗

2026-12-18。**当前答案两组都对。区别是候选能把今天的结论与上一次说过的具体判断联系起来。** 这次只在同一任务里验证，三组都是同一事件的变体。尚无跨领域稳定性或普遍降本结论。

[预先固定的题目与判据](PROTOCOL.md) · [原反转题中断](BOUNDARY.md) · [实际三对范围](PAIR_SCOPE.md) · [版本隐藏后的答卷](blind.json) · [逐份判定](marks.json) · [计量](measurements.json) · [双平台回放](controls.json)

## 已经失去什么信息

从[上轮公开答复 A1](../history-return-20261218/blind.json)出发。第一轮模型根据已有记录自行提出 11:50、12:12 两种可能的开始时刻。第二轮它找到 12:13 的记录，认为开始前已晚 3 分钟，渲染阶段 4 分钟。原生工具名、参数和两份交付文本均与上轮的记录核对。回放只使用公开输出。

本轮重新生成独立任务和检查点，本地重放相同的两轮原生动作。此后十轮工作各有四十条不同的检查记录，共 20 个中间模型请求和 46,220 个搜索结果字符，每轮重启进程。正式三对的中间请求里两份旧答复及其开头均已消失。原始用户指令仍在。再次追问，基线既没有旧答复摘要，也没有两个时间假设或旧的 12:13 记录。确认依据包括原生出包、任务身份、恢复标记、工具结果与消费回执。这里触发的是话题轮换和工作集退出，未宣称连续模型调用耗尽了上下文窗口。

## 实现

候选生产提交 `293cab3d`，原版 `4db9767f`。沿用 `FOCUS_AGENT_HYPOTHESIS_CONTEXT=1`，默认关闭。没有新增模型指令、笔记、存储或调度器。

- [Runtime 对照历史问题](../../../crates/agent-runtime/src/execution/task_notes/hypotheses.rs)在完整且没有被显式编辑的用户历史中取最近至多 64 条，每个问题至多 4,096 字节。精确业务编号还需共享主题词，混合编号放弃。无编号时要求至少三个共用词且只有一个合适的历史问题。数字加小写英文修饰语可能表示时长，避免把 22-minute 当成第二个案件。此规则有启发性，依然可能误配或漏配。
- [常规请求和预算重排](../../../crates/agent-runtime/src/actor/model.rs)均通过[可选提示字段](../../../crates/agent-contracts/src/context.rs)传递原问题摘要值。旧序列化数据缺少字段时默认为空。原始历史内容没有通过提示字段再复制一遍。
- [动态引擎](../../../crates/context-simple/src/engine.rs)在必需项和前台材料分配完毕后[选择单份历史答复](../../../crates/context-simple/src/materializer.rs)。限定同一活跃任务、同一轮、相同作用域、原生对话来源、时间顺序和有效状态。发现重复或不能确定配对则跳过。只有仍在 Warm 可逆缓冲中、未被截断且最多 2,048 字节和 512 估算 token 的公开答复能加入。预算不足则不加。相同条目的外部引用去重。
- 答复保持 AssistantMessage 身份，出现在用户层的工作上下文。最终请求确实携带正文时，消费回执记录该条目。没有提升为系统指令，没有写成事实或验证记录，没有令旧依据自动有效，也没有把条目重新放回常驻工作集。引擎不会为这项选择读取更冷的存储。关键词、对话内容被编辑、超长答复、跨任务及存储删除都有限制。

## 不计费的反例与边界

Windows 与 WSL Ubuntu 各运行 24 个原生会话，每侧 12 个条件。两端选段、干扰计数和复核结果一致。下列数字是答复在工作上下文中的可见情况。

| 条件 | 原版 | 候选 |
|---|---|---|
| 仅有第一轮的两种解释，十轮后追问 | 只有开头，两种时间假设消失 | 两种时间假设和取证条件都可见 |
| 先有两种解释，后有具体结论，三道正式题 | 两份都消失 | 仅最近判断，含分摊和保留意见 |
| 同一编号改问附件，或者混合两个编号，或者关掉选项 | 无完整旧答复 | 无完整旧答复 |
| 英文时长用连字符连接 | 无完整旧答复 | 最近判断 |
| 新记录仍带 UTC | 可看到旧摘要 | 最近判断及较早的摘要 |
| 干扰最后一轮使用 Compare，追问包含 UTC | 第一份完整答复和第二份摘要 | 两份完整答复 |
| 连续用 Check 提问 | 20 个中间请求里判断都还在 | 相同 |

试跑中重复的普通词、时区缩写会影响原有实体匹配和热度。首次时钟题的两个句子用 That 连接时，两组还带有第一份摘要，正式对照使用合成一句的等义记录，满足先前规定的退出条件。排除这些情况是为测量确实缺失旧答复的情形，未声称自然任务总会丢失该信息。尤其在 Compare 条件下，候选把两份答复都带了回来，可能增加干扰。

## 三个实际追问

首两轮与干扰均为本地回放。只有最终追问由真实 GPT-6.3 Astra 在 Windows 处理，三对分别使用独立会话，标准服务、low、16,384 窗口、最多 3 次决策、单次输出最多 512 token。用户提供取代先前遥测的签字记录，未指示如何比较旧结论，工作区同一路径同步更新。六个可用工具和当前证据相同。比较的重点是解释如何更新，模型无需找文件就可以独立计算答案。

| 追问 | 原版 | 候选 |
|---|---|---|
| 仍在渲染开始前超时 | R5 正确计算 23 / 6 分钟，说明开始时已超时 | R2 明确把之前的 3 分钟改为 1 分钟，保持阶段判断 |
| 工作机时钟快 20 分钟 | R6 把 12:14 校正到 11:54，得到 6 / 23 分钟 | R1 同样算对，并明确推翻“开始前已超时”的判断 |
| 开始时间无法读出 | R4 保留迟到 7 分钟，笼统撤回旧归因 | R3 明确撤回“渲染开始时迟 3 分钟、渲染用了 4 分钟” |

六份答复都没有仅靠时间分摊认定具体技术故障。主判定允许用明确的起止时刻与区间表示总计，其中 R1、R2、R5 没有另写总数 29，R5 的 1 分钟差值由两个相邻时刻给出。按核心交付两侧均 3/3。具体对照原判断候选 3/3、原版 0/3，后者 R4 有一般性撤回。这一细分用来解释行为，不能替代主判定。先随机隐藏版本和用量，再阅读答卷，保存判定后连接用量。一个审查者，内容本身可能暗示分组。

全部六份答复都只调用 task.manage。没有新增取证、主动任务笔记、子 Agent 委派或按需展开。自主性体现在如何处理旧判断。使用哪一份历史是环境做的选择。本轮没有证明模型会自行找回记忆、跨任务复用或在缺失新材料时主动寻找反证。

## 消耗

| 正式三对合计 | 原版 | 候选 |
|---|---:|---:|
| 供应商请求 / 其中自动复核 | 4 / 1 | 3 / 0 |
| 三个冷恢复首包输入 | 8,883 | 9,483 |
| 只计首包标价 USD | 0.113972 | 0.117172 |
| 全部输入 / 输出 | 12,668 / 812 | 9,483 / 559 |
| 缓存读取 / 写入 | 0 / 12,656 | 0 / 9,474 |
| 标价 USD | 0.159136 | 0.117172 |
| 每笔供应商请求时长合计，不含本地重建和连接检查 | 30.625 秒 | 15.859 秒 |

候选的冷恢复首包平均多 200 个输入 token。全部价格低 26.37%，由原版第一题额外一次自动复核主导。逐题标价为保留判断 0.084148 → 0.038604，撤回判断 0.036544 → 0.038424，校正时钟 0.038444 → 0.040144。后两题均略贵。各会话使用独立缓存键，历史由本地回放构造，恢复前没有用同一键给供应商预热。命中为零，无法推断连续在线运行时缓存是否变好。

[费用复核](audit_rotation.py)把实际请求、输入输出、缓存读写、原生计量和唯一回执对应，金额整数单位为千万分之一美元。三对有 7 笔完整回执，按[标准标价](https://developers.openai.com/api/docs/pricing)共 0.276308 美元。原反转候选另有一笔完整回执 0.040054 美元，本轮已知新增标价共 0.316362 美元。原反转基线用量未知，保留 0.24054 美元。历次已知标价 5.4490808 美元，未决预留 1.65263 美元，累计占用 7.1017108 美元，8 美元上限下剩余 0.8982892 美元。未核实账户中实际赠金和购买余额的扣减。

原题没有重发。后续在另一组真实自动复核包上复现了旧观察器试图把列表当成字符串拼接的 TypeError。新版仅对用户层文本计算历史可见性，完整请求仍原样发送。缺失的那份原始复核包未落盘，无法追溯证明它一定是同样的异常。两个停点都没有取得最终交付，不进入三对分母。

## 工程验证与复现

Windows 1,925 通过，Ubuntu 1,930 通过，均为 21 个顶层目标、零失败、3 忽略。包括一万轮工作集回归和 6 个定向用例。两端 Clippy 通过。Ubuntu 从 4db9767f 的 git archive 解压，覆盖本次变更并逐个比对源码。Windows 另有 3 个离线评测保护测试。未运行托管 CI。验证覆盖本切片与调用链。

从各自版本构建 agent-session。以下命令从仓库根目录运行，B0 和 B1 是基线和候选可执行文件绝对路径，T 是新的空目录。仅离线验证，历史付费尝试保持冻结。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p context-simple -p agent-runtime --lib prior_reply -- --test-threads 2
cargo test --offline --locked -p agent-contracts -p context-simple -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 2
cargo clippy --offline --locked -p agent-contracts -p context-simple -p agent-runtime -p agent-compose --lib --tests -- -D warnings
rustfmt --check --edition 2024 --config skip_children=true crates/agent-contracts/src/context.rs crates/agent-runtime/src/actor/model.rs crates/agent-runtime/src/execution/task_notes/hypotheses.rs crates/context-simple/src/engine.rs crates/context-simple/src/materializer.rs crates/context-simple/src/tests/mod.rs crates/context-simple/src/tests/prior_reply.rs
D=docs/reviews/hypothesis-rotation-20261218
python3 -B "$D/rotation.py" --base "$B0" --candidate "$B1" --work "$T"
python3 -B "$D/remaining.py" --base "$B0" --candidate "$B1" --work "$T"
python3 -B "$D/test_rotation.py"
python3 -B scripts/doc_consistency.py
```

复核实际计量另需原始本地目录。执行 `python -B "$D/audit_rotation.py" --work "$T" --logs "$LOGS" --ubuntu "$UBUNTU"`，其中 T 此时取实际计量目录。仓库内只保留核验脚本、答复、判定及去标识结果。
