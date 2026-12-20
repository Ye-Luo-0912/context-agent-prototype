# 在长任务里同时保留几个可能的解释

2026-12-18。P1 第一版已接入，默认关闭。**在同一检查点场景下，点名追问旧判断时，两端从只显示一条假设，变为保留两种解释、时间依据和失败查询的重新检查条件。** 真实模型有三个已交付样本，三个答案都通过。仅支持原判断一题两组都运行完毕。没有足够证据宣称普遍提质、降本或提高自主委派率。

[预先约定](PROTOCOL.md) · [隐藏组别的原始答复](blind.json) · [评分](marks.json) · [实际动作与费用](live.json) · [本地行为与反例](local.json)

## 先看真实模型的判断

Windows 原生 agent-session 使用 GPT-6.3 Astra、标准服务、low、16,384 配置窗口、最多三次决策。历史由本地脚本经原生工具建立，真实模型从关闭进程并恢复原任务后的追问开始。首包没有新时间线、交接时间或解题步骤。接口允许模型自行搜索、重看记录或要求独立复核。每组独立项目、会话、缓存键。答案由同一审查者隐藏组别后按预定规则评定。评分包含时间归属、是否证实具体原因，以及缺少什么信息。

| 场景 | 原版 | 候选 |
|---|---|---|
| DL-482 支持原判断 | B4 通过 | B1 通过 |
| DL-637 反证 | B2 首次调用已结算，第二包未转发，未评分 | B3 通过 |
| DL-915 无法判定 | 未启动真实调用 | 未启动真实调用 |

- DL-482 两组都算出到达至交接 36 分钟、交接至送达 6 分钟，合计 42 分钟。保留装货处为调查重点，也都指出无法仅据耗时证明排队导致延误，缺少正常时长和故障时间。
- DL-637 候选模型自行查找 trace 下的记录，发现 47 分钟中交接前只有 4 分钟、之后有 43 分钟。否定原先的主要耗时判断，并指出交接不代表车辆立即出发，不能断言车辆故障。建议核对承运方出发与事件日志。
- DL-915 只完成离线机制验证。起止记录相差 38 分钟，扫描时间不可读。父模型收到不可用的原文及检查范围，不代表真实模型已经学会保持不确定。
- 三个已交付样本均自行查到了区分性的记录，也都调用过 task.notes list。没有一次主动调用独立复核。没有测试模型能否在前一回合自发创建完整历史，也没有把已提交答复当成持久任务关闭。

## 费用和可归因性

| 真实请求段 | 请求 | 输入 | 缓存读 | 默认写入 | 输出 | 标价 USD |
|---|---:|---:|---:|---:|---:|---:|
| DL-482 原版 | 3 | 25,872 | 0 | 25,863 | 501 | 0.278742 |
| DL-482 候选 | 3 | 12,695 | 0 | 12,686 | 435 | 0.144332 |
| DL-637 候选 | 2 | 9,141 | 0 | 9,135 | 259 | 0.101758 |
| DL-637 原版未完成 | 1 | 3,655 | 0 | 3,652 | 84 | 0.039904 |
| 合计 | 9 | 51,363 | 0 | 51,336 | 1,279 | 0.564736 |

唯一完整的一对中，候选输入少 50.93%，标价低 48.22%。两组都用三次模型请求。原版先读三份旧文件，后来又搜索。候选组第一次使用的正则包含不支持的否定前瞻，随后自主修正，未重复读取三份原件。不能把这组差异归因于缓存或确定的压缩收益。部分样本不加入配对均值。

[固定动作回放](fixed_actions.py)在两端分别把两种真实工具序列交叉运行于开关两侧，保留了正则失败。重复取证的序列令两份无关长日志在后两个包中重新出现，选中工作上下文为 12,930 字符。走另一条路径时该部分为 126 字符。相同动作下，开关自身使笔记块从 408 增至 1,354 字节，每次序列化的 input 数据增加 1,042 字节。因此少重读和输入差异在这个例子中同现，尚未证明开关决定模型的工具选择。

[计量器](measure_hypotheses.py)核对此前账页以及 9 个已知请求的原生输入、输出、缓存读与供应商响应。单位为千万分之一美元。按[官方标准价格](https://developers.openai.com/api/docs/pricing)计算，历史已知费用和所有预留 4.9647784 美元，本次 0.564736 美元，合计占用 5.5295144 美元。剩余 0.4704856 美元。DL-637 原版第二个请求需要保守预留 0.5060800 美元，发送前就被本地限制拦截。原生客户端看到代理失败，没有新的上游请求或未知用量。没有退款或重发，也没有使用其他付费渠道。标价与实际赠金扣除分开，未独立核验组织账单。保留未完成会话的原始输入和停点，不把它当成质量失败或零消耗的完整任务。

原始回执文件 SHA-256 为 `5cabf252eb536202f62f51ab4fc37d66615eeff631d8454a3f6f6034750a429b`。拦截前本地原生请求 q1.json 的文件 SHA-256 为 `d7a765274c302e1fd36fb7a12152f4f2029ea6dcc5f0957f135164cbb923cdd3`。后者没有供应商请求 ID。若将来补测，必须区分首次调用与恢复后的新请求，原会话的临时缓存键未持久化，不能保证连续命中。

## 生产实现

提交 `93f30e3eef97e3f8c4cf829803525b413f7826d2`。在 operator settings 的 environment 中设置 `FOCUS_AGENT_HYPOTHESIS_CONTEXT=1` 开启。未新增必填字段、系统指令、额外模型调用或独立任务状态。

1. [当前问题的关联](../../../crates/agent-runtime/src/execution/task_notes/hypotheses.rs)只使用同一任务公开的 task.notes 记录。优先用单一完整事件编号，或从点名的一条记录获取唯一编号。没有编号时，要求当前问题和多个假设共享足够的主题词，中文等文字使用相邻字对。编号冲突、不同任务、混合问题只有局部共同词、只有一个假设时均退出关联。没有把相似文字判为支持或反驳。
2. 需要两个不同的假设记录。已从假设修订为发现的记录，仍可通过有界历史识别。显示当前版本，保留可供按 ID 和版本查回的旧假设版本号。旧版本不会作为另一条活跃假设。任务笔记原有的来源绑定、失败观察、修订号和检查点限制不变。不收集模型的私有思考。
3. [核查来源](../../../crates/agent-runtime/src/actor/revalidation.rs)和[选择已有笔记](../../../crates/agent-runtime/src/prompt.rs)共用当次关联。每个决策重新计算，跳过检查点序列化，更新笔记立即失效。先保留明确点名项及相关变更，余下位置尽可能保留另一种解释、一条失败和一条发现。只在原有四条和 4,096 字节内选择。保留来源、适用范围和假设条件。过长的整条可能被预算裁掉，完整内容仍可按 ID 查询。
4. 仅最终实际进入请求的相关记录标记为匹配，沿用[答复核验](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)。匹配不授予文件读取或当前正文覆盖。关联其他来源可能使交付受到额外核验约束。没有清除旧来源的未决问题。

## 双平台验证

- Windows 1,045 通过，3 忽略。Ubuntu 1,048 通过，3 忽略。各 19 个顶层 Cargo 测试目标，无失败，已包含 4 个关联单测。两端 Clippy、触及源码格式和文档检查均通过。未运行新托管 CI。
- 每端六个冷恢复会话预演、十三个边界场景、四套固定操作回放、两项历史修订和二十四项已有独立复核回归。二次重启能看到另一条解释及已改为 finding 的第 2 版，原假设只保留第 1 版历史指针。跨编号不引入无关记录。交接记录变更、原缺失文件出现、交付前改源均阻止使用旧依据，重新取得当前原件后可答复。
- 三种情形均经原生独立复核路径。第一次子模型请求只含起止记录。子模型从候选中选择交接材料，再次检查时才获得扫描正文。父请求分别出现带文件版本的交接原文和未核实范围。伪造引文不能变成反证，复核时改源的报告被撤下。独立复核的选择和结论由本地脚本驱动，验证的是隔离、实际调度和回传，不计作主动委派或真实质量提升。
- Ubuntu 使用 c386c8a7 的 git archive 基线，归档 SHA-256 为 `da85f5cb86106cd29e5c620e6a99ac71803e1ec3b024dbeab5b778f4ae426deb`。逐项比对生产源码。最初的预演给第二次启动随机分配了不同的本地端点，触发预算身份保护。后续预演和正式组在同一会话中保留同一环回端点。

两端另各跑 [16 个既有视角控制](compatibility.py)，启用新开关后，与上轮的换题、混合问题、跨段冲突、全文重开、拒绝失效答复等观测逐项相同。以下从仓库根目录执行，B 为当前平台 agent-session 绝对路径，T 为临时父目录，各子目录应未使用。均为离线命令。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime --lib hypothesis_context -- --test-threads 2
cargo test --offline --locked -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 2
cargo clippy --offline --locked -p agent-runtime -p agent-compose --lib --tests -- -D warnings
rustfmt --check --edition 2024 --config skip_children=true crates/agent-compose/src/lib.rs crates/agent-compose/src/operator_settings.rs crates/agent-runtime/src/services.rs crates/agent-runtime/src/execution/task_notes.rs crates/agent-runtime/src/execution/task_notes/hypotheses.rs crates/agent-runtime/src/actor/revalidation.rs crates/agent-runtime/src/prompt.rs
D=docs/reviews/hypothesis-context-20261218
python3 -B "$D/alternatives.py" --binary "$B" --work "$T/panel1"
python3 -B "$D/alternatives.py" --binary "$B" --work "$T/controls1" --controls
python3 -B "$D/audit_hypotheses.py" --root "$T" --mode local
python3 -B "$D/fixed_actions.py" --binary "$B" --work "$T/fixed"
python3 -B "$D/compatibility.py" --binary "$B" --work "$T/boundary"
python3 -B scripts/task_note_history_native.py --binary "$B" --work "$T/history"
python3 -B scripts/independent_explore_native.py --binary "$B" --work "$T/review"
python3 -B scripts/doc_consistency.py
```

[离线核验](audit_hypotheses.py)的 real 模式只读取原始会话与回执。未提交原始密钥、账户标识、完整请求或工作区。
