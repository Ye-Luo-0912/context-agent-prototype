# 视角用过以后，模型需要留住什么

2026-12-18。**保留可核验的原文行段能减少重复全文，变化提醒也确实进入了模型的首个请求。** 对三道相同任务，六份交付物全部正确。真实原生答复基础组 3/3、候选组 2/3。候选组一次正确的局部复核被整文件门槛拦下，修订后双平台本地回放已通过，未重发付费任务。开关仍默认关闭。

[预先约定](PROTOCOL.md) · [六个隐藏组别的文件](masked.json) · [判定](marks.json) · [逐次真实请求](live.json) · [双平台本地对照](local.json) · [修订回放](revision.json)

## 真实模型如何选择

运行时版本 `786df86b`。使用 Windows 原生 agent-session 和 OpenAI Responses API，同一 GPT-6.3 Astra，low，标准服务，16,384 配置窗口，每次最多 2,048 输出。每个独立会话四次决策，最后一次文字。用户只给目标和交付要求。两组均已有命名视角、搜索和写入能力，差异为 FOCUS_AGENT_VIEW_EVIDENCE。初始读入、起名、干扰材料以及追问题前的旧判断由原生客户端上的脚本准备。真实模型从冷重启后的当前问题接手。每个会话使用独立缓存键，首包均无命中。这组结果不能说明供应商能跨会话复用缓存。

| 问题 | 基础组行为 | 候选组行为 | 两侧文件 |
|---|---|---|---|
| Juniper 初次判断 | 自主按名字调回两份全文，后续三包均出现 | 自主搜索 records，只取匹配行。末包工作上下文还出现过一份全文 | 都正确，287 人超过 280 人，暂停 |
| Willow 追问折叠区以外的信息 | 搜索并额外回读先前的报告 | 首包看到旧判断引用的两段，未见备用入口。自行限定范围搜索，取到新信息 | 都正确，West ramp、G7 和完整通行码 |
| Maple 撤销旧限制 | 全局搜索，同时各重读两份原件前六行 | 首包保留人数行段，标明旧证书变化，不含新证书正文。主动搜索后改判，写完又核对第 57–59 行 | 都正确，373 人低于新上限 390，可放行 |

Willow 两侧的首包都没有备用通行码。候选组选择搜索，解决了主动追查缺失信息的问题。**这次没有看到真实模型对已经折叠的视角再次按名字展开。** 初次按名字调取、实际折叠、再次完整展开要分开评价。本地回放能按名展开。模型自然选择了什么仍需保留原样。也没有证据说明本轮模型能自行给资料命名。

## 真实用量及交付边界

| 三题合计 | 基础组 | 候选组 |
|---|---:|---:|
| 完整用量请求 | 12 | 12 |
| 首包输入总和 | 11,582 | 12,417 |
| 全部输入 | 80,717 | 53,214 |
| 缓存读 | 13,554 | 13,554 |
| 缓存读 / 总输入 | 16.79% | 25.47% |
| 30 分钟缓存写 | 67,127 | 39,624 |
| 输出 | 715 | 648 |
| 工具调用数，含写入和交付读回 | 12 | 10 |
| 文件内容通过 | 3/3 | 3/3 |
| 原生最终答复成功 | 3/3 | 2/3 |
| 请求累计服务端往返观测 | 33.078 秒 | 29.152 秒 |
| 标价 USD | 0.7055796 | 0.4278696 |

| 任务标价 USD | 基础组 | 候选组 | 候选组变化 |
|---|---:|---:|---:|
| Juniper | 0.3165732 | 0.1514632 | −52.16% |
| Willow | 0.1247832 | 0.1373732 | +10.09% |
| Maple | 0.2642232 | 0.1390332 | −47.38% |

样本内输入减少 34.07%，标价减少 39.36%。两个组的缓存读取量完全相同，命中比例随总输入下降而提高。三题首包合计反而多 835 个输入 token。Willow 额外保留的旧依据没有直接解决新问题，该题成本上升。Juniper 选取工具前双方都还没有引用，后续路径已经分开，降本不能都归因于折叠。请求累计耗时包含网络影响，未证明普遍加速。三个样本无法确定长期收益，也不能用较少的 token 抵消一次未交付的答复。

正式组在旧传输的三次只读预检失败后才启动。三份预检账页均为空。改用[复用已验证 HTTPS 连接](connection.py)的适配器，保留系统本地代理、证书验证和固定的官方目标，禁止重定向与生成重试。使用原项目密钥，模型列表确认项目，每次响应再核对项目、模型和服务等级。正式计量 24/24，与原生客户端输入、输出、缓存读逐条一致。合计 133,931 输入，27,108 缓存读，106,751 默认缓存写，72 普通输入，1,363 输出。按[官方标准定价](https://developers.openai.com/api/docs/pricing)对应 **1.1334492 美元**。合并[上轮](../harbor-20261217/REPORT.md)已知标价与未确认预留，原 6 美元上限内共占 4.0968072 美元。没有把预留、标价或赠金权益当成实际资金扣减。live.json 的金额为千万分之一美元。原始密钥、全文请求和本地配置未入库。

## 正文怎样退出，又怎样回来

- 在命名视角的三个开关和版本校验服务都可用时，额外打开 `FOCUS_AGENT_VIEW_EVIDENCE=1` 才生效。[使用记录](../../../crates/agent-runtime/src/actor/view_evidence.rs)只根据最终请求中的完整原件、已确认的上下文消费和实际成功的单次原生写入建立关联。核对调用身份、参数摘要、写入版本与当前用户点名的输出。没有为了折叠增添提示词或工具动作。
- 一份可选原件至少 2,048 字节。依据是交付物中的精确混合字母数字标识符，或完整引用的原文行。保留匹配区域和前后各一行。跨越超过九行、超过 1,536 字节、不能节省一半正文、缺少引用、属于当前读取或另有明确需求时，不靠这项选择缩减全文。命中标识符是选择信号，不能证明模型理解了全部限定条件。
- [视角状态](../../../crates/agent-runtime/src/execution/read_views.rs)只增加来源序号和行号，校验范围，旧检查点默认无引用。发给模型的行段沿用原有路径、版本和完整性字段，整文件覆盖为假。再次按名字选择仍从封存的原件恢复。后来的指令唯一点名用过的视角时，可以在首包看到相关引用。重置或主动选择优先，未点名的无关新问题不会触发这项恢复。
- [版本重验](../../../crates/agent-runtime/src/actor/revalidation.rs)复用现有受限工作线程和文件版本检查。已变化、已缺失、无法确认分别标明。新版本正文仍由模型通过普通工具取得。工作集、视角和存储引用互不替代，恢复记录不授权新读取。
- [可选副本](../../../crates/agent-runtime/src/actor/model/background_reads.rs)在完全相同的旧原件已做行段投影时只显示引用，不记录为完整正文消费。前台、固定、必需、验证或当前工具链仍独立保护。实际请求在[原有预算内排序](../../../crates/agent-runtime/src/prompt.rs)，验证、用户需求和变化优先，已用的视角片段排在普通历史材料前。

初期原版 Harbor 回放在交付回读后触发第九个引用挤掉最早原件，恢复区从 1,002 字符涨回 6,265。调整有界引用留存后，从首次 11,528 字符到后两包各 1,002。另一次 Juniper 回放里恢复区已经很小，工作上下文又重复了一份全文。消除重复后，两份关键原文都保留，后两包恢复区各 969 字符。六份新材料的压力测试还曾把两个片段一起挤出，修订了同预算排序后两端都保住了两段。这些是本地固定动作的字符量，不能直接折算为 API 用量。

## Maple 为什么失败，修订如何验证

真实候选组改判正确。原始文件与读回一致，证书从 CAP-02FE 变为 CAP-86DX。模型在末轮前主动取得第 57–59 行，恰好覆盖旧引用，但初版只承认重新读取整份文件，导致最终答复被拦下。`3a41b7ab` 已封存原始结果。

修订 `deb02368` 为视角设独立版本约束。新读必须覆盖旧引用，使用同一路径的封存旧原件，先验证原始字节和版本，将新读行按原行尾规则代回。只有重建的整个文件摘要与原生新版本完全一致、对应调用和窗口在最终请求中确实可见，才允许更新这条视角依据。[交付前](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)再次确认当前版本。这个结果不记成全文已展示，不解除其他判断的全文要求，不把新版本静默写回历史视角。该核对占用现有 250 毫秒封存时间预算，无法取得原始材料时保守退回原约束。

[本地回放](reconcile.py)使用实际查询、交付字节、读回组合和相同检查点准备过程，最后给一条固定答复。两端修订前都复现拦截。修订后准确覆盖、较大范围和完整读取能通过。只读第 58 行、读取无关区间、第 73 行另有新条件、读回后再改源、缺失原件回读均被拦截。只核验交付机制。没有用这些结果替换真实成绩，也没有在修订后收费复跑。

## 验证命令

最后一版在 Windows 通过 1,973 项、忽略 10 项，Ubuntu 通过 1,974 项、忽略 7 项。两端各 23 个顶层 Cargo 测试目标，失败为零。按每个目标最后一条汇总计数，未重复计入内部辅助进程。两端 19 个行为对照在修订前后逐次核对，原件、行段、变更、工具动作和交付结果一致。另有上述 8 个 Maple 修订回放。付费测试前的候选版使用 1,972 和 1,973 项通过的那一轮源码，不能将最后一版当作实测版本。

Windows 与 Ubuntu 使用相同源码。Ubuntu 以 b6408cd5 的归档为基线，逐项同步并核对选定的生产源码。首次 Windows 全组在 file_revision_resume 的三项测试中只封存了三份原件中的两份。单目标四项再跑和原指令整组复跑都通过，未改门槛或重试失败的生成请求。无法仅凭复跑断定首次失败原因。两端 Clippy、格式及文档检查通过，未执行新托管 CI。

下列示例从仓库根目录运行，B 为原生 agent-session 绝对路径，T 为临时目录，子目录需要空闲。所有示例均不发送供应商请求。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime --lib view_evidence -- --test-threads 3
cargo test --offline --locked -p agent-runtime --test file_revision_resume -- --test-threads 4
cargo test --offline --locked -p agent-contracts -p agent-workspace -p tool-runtime -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test read_body_projection --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 4
cargo clippy --offline --locked -p agent-contracts -p agent-workspace -p tool-runtime -p agent-runtime -p agent-compose --lib --tests -- -D warnings
cargo clippy --offline --locked -p agent-runtime -p agent-compose --lib --tests -- -D warnings
D=docs/reviews/view-evidence-20261218
python3 -B "$D/view_pairs.py" --binary "$B" --work "$T/pre3"
python3 -B "$D/exercise_views.py" --binary "$B" --work "$T/checksB"
python3 -B "$D/review.py" --root "$T" --mode local
python3 -B "$D/reconcile.py" --binary "$B" --work "$T/fixed"
python3 -B scripts/doc_consistency.py
```

修订前对照使用原二进制和 reconcile.py 的 --before 参数。原生工作目录中的用量回执、首包证据、工具序列和独立读回由 [review.py](review.py) 核对。另使用上轮的 range_control.py、recovery.py 与 search_control 对照中的 [scope.py](../search-scope-20261217/scope.py) 做兼容检查。
