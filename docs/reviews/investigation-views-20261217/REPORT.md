# 模型会主动找回已退出窗口的原件吗

2026-12-17。**两道滚窗题里，基础组和可选组都选择一次搜索取回两条原文，再写文件、读回文件。四份文件都正确，没有一次自发切换视角。** 三个得到末轮模型输出的回合都因工作区根目录的搜索依据无法确认而未交付答复。另一个回合末轮网络中断。按相同的前三次请求比较，可选组缓存命中从 11.07% 到 15.07%，输入增加 7.64%，标价增加 2.77%。这些样本不支持默认开启。

[实现版本](../../../crates/agent-runtime/src/actor/read_view.rs)对应 `9c0bdfd515d807c1cee7e322414a6559b5a8dc12`。正式生成按 [Responses 版协议](PROTOCOL.md) `543415b6` 执行。[检查器](finish_pairs.py) `5bc1d182` 在第一个已结算回合因决策预算停止后核对其四笔用量，只执行此前未触及的会话。没有重做第一题，也没有修改题目、原件或答复。Windows 用真实 OpenAI API，Ubuntu 和 Windows 都完成原生客户端本地回放。真实冷恢复组尚未启动。

## 机制与边界

在 CONTEXT_BLOCKS 和 READ_VIEW 已启用时，设置 `FOCUS_AGENT_INVESTIGATION_VIEWS=1` 才能使用任务内命名视角，默认关闭。[工具入口](../../../crates/agent-runtime/src/actor/model.rs)只在有合法历史读取或已保存名字时提供操作。可选问题与来源可见情况作为用户层数据进入预算。没有向用户问题或系统政策加入“应当调用”的要求。

```json
{"op":"view","name":"costs","focus":["archive/log-0.txt"],"question":"Which items changed cost?"}
```

```json
{"op":"view","name":"costs"}
```

- [视角记录](../../../crates/agent-runtime/src/execution/read_views.rs)最多四组，每组关注和后台路径合计至多八条，按任务、输入身份、路径、版本和行段绑定。问题可省略，最多 160 字符。保存同名项会替换它。空的匿名 focus 能清空当前选择，保留名字。没有新增正文、授权、长期租约或跨任务记忆。
- 当前回合先暂存，[持久提交后才发布](../../../crates/agent-runtime/src/actor/turn.rs)。[检查点验证](../../../crates/agent-runtime/src/checkpoint.rs)核对任务和输入的归属，撤回旧输入时解除引用。重开时只能使用仍然保留的精确窗口，原件变化、范围不符或缺失时不能用旧版本代替。
- [恢复路径](../../../crates/agent-runtime/src/actor/revalidation.rs)用原有版本检查和预算。切换时只收起上一视角独自调入的可选正文。正在使用的读取和另有要求的证据仍可留在窗口中。激活状态、版本核验和最终是否装入原文分开报告。[交付前](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)仍核验相关来源。
- 早期本地样本曾在切回 costs 后仍显示 returns 的独占正文。修订后，两平台重启第一包只显示名字，切换后依次只出现第 3、0 号日志，未知名字没有改变选中项。改动第 0 号后，重新选择被拒绝，第 3 号仍可调出。另一任务不能使用旧名。
- 同一文件分别保存第 4–7 行和第 68–71 行。初始两段都还在普通上下文时不能从出现正文归因于视角。加入六份压力文件后，冷恢复首包不含这两段。切换后按次序只出现前段、后段、前段，清空后都不在。第五个名字和未知名字均被拒绝，全程没有新的原生 fs.read。这不排除内部的版本检查 I/O。

## 真实模型做了什么

两个滚窗任务各有一个基础组和一个可选组。每个会话本地先读两份目标，再读六份干扰材料。两份全文进入过 Runtime 请求。模型只从编号和原文都已退出、路径仍在的时点接手，不能据此声称模型亲自读完过第一批原文。每次恢复都由真实模型自由选择。相同 GPT-6.3 Astra、标准服务、low、窗口 16,384、每次输出上限 2,048，三次可操作请求加一次文字请求。每对原件散列相同，各会话单独缓存键。

| 题目 | 组别 | 搜索 / 重读原件 / 视角 | 文件读回 | 原生答复 | 有计量的请求 | 对应标价 USD |
|---|---|---|---|---|---|---:|
| Cedar | 基础 | 1 / 0 / 0 | 正确 | 搜索依据待确认 | 4/4 | 0.2984088 |
| Cedar | 可选 | 1 / 0 / 0 | 正确 | 搜索依据待确认 | 4/4 | 0.3054832 |
| Orchid | 可选 | 1 / 0 / 0 | 正确 | 搜索依据待确认 | 4/4 | 0.3056832 |
| Orchid | 基础 | 1 / 0 / 0 | 正确 | 最后请求网络中断 | 3/4 | 0.2551548，余一笔未知 |

可选组共六次在可操作请求里看到 view，使用零次。两个首包各增加 718 输入 token。四个会话都通过搜索在写入决定前拿到两条真实原文，均没有调取原件全文，均额外读回一次交付物。Cedar 可用 581，缺 12，不发货。Orchid 恰好达到含等号的 855 门槛，应返利。文件均符合题意。四个会话均未向用户成功交付最终答复，不能用文件通过数替代端到端成功数。

[单独进程从磁盘读回并打乱的文件](masked.json)与[隐藏组别时的逐项判定](marks.json)随后关联[原生动作、写前依据及用量](live.json)。评分由同一审查者按预定规则执行，未引入额外模型评审。工具服务记录与可见输入分开检查。两个任务都可用一次正则搜索定位，模型无需读完整个文件。十六进制干扰行容易与目标文本区分，不能据此推断长文推理或自然命名能力。

## 相同请求段的成本

预定全程对照在 Orchid 缺一笔用量。下表为事后另算的两题相同前三次请求，覆盖搜索、写入、读回三个决策。末次原生答复、已知费用和缺失仍在上表。不能将缺口补为零或把下表当成完整任务成本。

| 两题合计 | 输入 | 缓存读 | 命中比例 | 默认时长缓存写 | 输出 | 标价 USD |
|---|---:|---:|---:|---:|---:|---:|
| 基础，6 次 | 55,706 | 6,164 | 11.07% | 49,524 | 300 | 0.5098496 |
| 可选，6 次 | 59,964 | 9,036 | 15.07% | 50,910 | 278 | 0.5239784 |

唯一完整配对 Cedar 的可选组标价也高 2.37%。四个真实首包均无缓存读。15 份完整回执中输入最大 10,319，未超 14,336 的配置输入额度。命中数来自供应商，不能据单个样本判定缓存差异的原因。两组耗时受网络波动影响，未形成可重复的速度结论。

## 核账与中断

[逐批记录](accounting.json)和 [逐请求数据](live.json)里的金额整数以 0.0000001 美元为一单位。依据 [OpenAI 官方价格](https://developers.openai.com/api/docs/pricing)，输入中普通、缓存读、30 分钟缓存写的互斥部分分别按每百万 8、0.40、10 美元计，输出每百万 40 美元。正式 Responses 计量与原生客户端的输入、输出、命中逐条相符。

- 两次 Chat 参数校验返回 HTTP 400，无生成或用量回执，按预留 0.399780 和 0.398940 美元完整占用额度。它们没有进入评分。正式 Responses 适配只对已知 capability_manage 条件做字段说明转换。原生工具许可与验证不变。尚未证明未经适配的直连路径兼容。
- 15 次已知用量合计 127,754 输入，其中 15,200 缓存读、112,509 默认缓存写、45 普通输入，830 输出，合计标价 **1.1647300 美元**。没有把预算、标价或赠金权益写成账单扣款。
- 第 16 次在 Orchid 基础组末轮遇到 URLError。客户端看到本地适配器返回的失败，原生计量的 fully_reported 为零，未知输入、输出和缓存均保留为空。该笔预留 0.293540 美元。只查询选定项目和相应时段的[官方用量接口](https://developers.openai.com/api/reference/resources/admin/subresources/organization/subresources/usage/methods/completions/)返回 403。停止转发，未重发。三笔无回执都计入预留后占用 2.256990 美元，低于 6 美元总限额。此数不能解释为真实消费。
- Harbor 真实模型冷恢复对照仍缺两侧结果，没有真实冷恢复命中率。两端本地预演均能在相同剩余决策数下重读两份原件，或按预制名字一次取回两份全文。没有把脚本动作归给模型。

## 为什么文件正确却没有收到答复

[本地重放](search_control.py)按各会话实际工具参数和交付物字节复现，最后固定为同一句简单答复。没有转发请求或修改原会话。原始搜索包含工作区根目录的成员快照，新建 handoff.md 会改变这个快照。回读新文件只证明新文件的内容。[现有检查](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)还要核对搜索过的目录成员。两端结果一致。

| 每个平台，四套动作 | 交付答复 | 每次搜索数 | 模型决策数，含两次准备 |
|---|---:|---:|---:|
| 原参数 | 0/4 | 1 | 6 |
| 搜索目录限定为 records | 4/4 | 1 | 6 |
| 同批读回文件并重查原查询 | 4/4 | 2 | 6 |

缩小搜索范围后，再在末次请求中改变原件，仍会拒绝发布。单开现有 REPLY_SEARCH_REFRESH 在新增根目录文件时未补查，叠加 HANDOFF_RESERVE 则在第三次决策前改变工具可用性，原动作已不可用。两者都不能直接替代本题的自然调查。Orchid 基础组的原样脚本失败只作机制反例，原生真实末轮仍按网络中断记录。

下一步优先让模型在选择搜索时看清材料目录和交付位置的关系，评估是否能自主避免不必要的根目录依赖。保留全局查漏和写后新增反例，不能事后擅自缩小搜索范围、忽略目录变化或用自动重搜掩盖重复成本。暂不扩大工具说明，也不改变默认设置。

## 本地核验与复现

[双平台共同观察与二进制散列](local.json)包含原生冷恢复、范围、三对预演、15 个搜索回放以及逐一点名八份全文的复测。Windows 定向测试 1,028 通过、3 忽略，项目记忆 11 通过、2 忽略。Ubuntu 1,031 通过、3 忽略，项目记忆 11 通过、3 忽略。两端 Clippy 通过。两端 5 个离线计量测试通过。另跑上一组 12 个控制及写入、失效反例。逐一点名八份原件在 16,384 窗口下仍为 8 次初读、3 次调整，原路径需 14 次读取。窗口为 65,536 时均只需 8 次读取。未执行新一轮托管 CI。

Ubuntu 源文件取自生产提交的 git archive，tar 的 SHA-256 为 `c10960d4f2e88ae9b38b7bddd429250bca6e1fc69f2b7f0314b96b36a3693349`。验证脚本及本地回放用到的脱敏结果随后单独拷入。Windows 使用同一工作树构建。以下从仓库根目录执行，每次指定全新本地目录。示例中的 B 为本地构建的 agent-session 绝对路径，T 为已存在的临时父目录。只做离线回放。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback -- --test-threads 4
cargo test --offline --locked -p agent-compose --test coding_revision_completion project_memory -- --test-threads 3
cargo clippy --offline --locked -p agent-runtime -p agent-compose --lib --tests -- -D warnings
D=docs/reviews/investigation-views-20261217
Y=docs/reviews/context-after-read-20261216
python3 -B "$D/check_meter.py"
python3 -B "$D/recovery.py" --binary "$B" --work "$T/views1"
python3 -B "$D/range_control.py" --binary "$B" --work "$T/ranges3"
python3 -B "$D/window_pairs.py" --binary "$B" --work "$T/dry4"
python3 -B "$D/search_control.py" --binary "$B" --work "$T/causal2"
python3 -B "$Y/full_control.py" --binary "$B" --work "$T/all"
python3 -B "$Y/extra_controls.py" --binary "$B" --work "$T/extra"
python3 -B "$Y/controls.py" --binary "$B" --work "$T/base"
python3 -B scripts/doc_consistency.py
```

[脱敏与核对](audit.py)读取隔离目录中的原生日志和计量回执。原始请求、密钥、本地项目配置与临时状态未纳入版本库。
