# TB147 Context 投影成本选材与有界验证

日期：2026-10-23。用户要求继续优化 Context 按投影后的成本选材，允许复用完整测试使用的本地中转站付费验证，并明确选择“先做有界真实任务对照”。**生产优化和免费验收完成；付费对照只运行了旧版首臂，因传输/未知用量围栏终止，尚无修复版真实质量或费用结论。**

开工 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，804 项既有共享状态保留。TB146 基线 721 源、774 封存文件核验；Context 子任务先改了已选 materializer，初次 guard 拒绝后从 TB146 封存副本按 SHA 提取本轮 before，没有回退工作树。最终 723 源中，5 个已有文件改变、2 个新回归文件，716 个旧源字节保持。没有暂存、提交、release/tag。

## 生产行为

原先完整编辑回执在最终 Prompt 已能精确缩成正文引用，Context 却按保留原文的长度选材，导致实际上装得下的其他观察被预算排除。

[`agent-contracts/src/context.rs`](../../crates/agent-contracts/src/context.rs) 的 `ContextHints` 现在携带请求内 `receipt_projection_costs`。每行绑定精确工具来源、原文字节数、SHA、原价及投影价，不传正文或替换文本，也不表示曝光、授权、PASS 或任务完成。Serde 缺省兼容旧数据，wire 上限 64 行，进程内超额整组退回原价；数字、来源、长度、摘要不符也保守失效。重复有效估价取较大值。

投影价为既有文本启发式加 64 token framing 预留，仅在仍小于原价时使用。这是选材估算，不是 provider tokenizer、完整 wire 上界或账单。最终真实请求仍由 Runtime 独立核算和拒绝越界输入。

[`agent-runtime/src/prompt.rs`](../../crates/agent-runtime/src/prompt.rs) 的价格生成复用既有 `complete_receipt_projections`：只有受信任完整原生回执在实际保留协议或实际恢复行中有匹配正文，才生成优惠。[`actor/model.rs`](../../crates/agent-runtime/src/actor/model.rs) 的初始、缩尾重新 materialize 两个入口均按本次 keep 与实际恢复重新生成。无 hint 的下一查询立即回原价；不会把上次命中变为永久缓存或跳过显式读取。

[`context-simple/src/materializer.rs`](../../crates/context-simple/src/materializer.rs) 在普通候选、Continuation、Pinned/PromptRequired overlay 共用同一计价函数。仅完整 ToolObservation 可享精确优惠；Error、Note、clipping/inexact marker、来源/内容不符或附加 artifact 后不能精确匹配时保留原价。原始 Context 正文和存储不改写。Required 预览、eviction、去重和合计使用同一 selection 价格，foreground 继续按实际正文预留。

Runtime 同类最终裁剪候选也采用选材价格，删除 selected 前捕获对应费用，避免从投影价总额中扣掉原文价。原有 required/optional 和 partition 优先级保持。替换 ContextEngine 可忽略 hint；其 `selection.approx_tokens` 是启发式账目，不能代替最终请求证明。RuntimeActor、Core、未知 effect、OperatorClosureOnly 及 Context 生命周期权威没有变化。

## 免费证据

公共 Engine/Assembler 回归确认：3500 字节合成完整回执收费 **883 → 83**；预算 983 时，原被排除的 406 token 独立观察已入选；两项对所有消息的实际文本边际估算为 560，最终完整正文仍一份，原始 Context 内容保持。无 hint、变字、错误来源、Error 与已裁剪内容均回原价。

真实 Actor 回归使用 Builtin `edit.patch`、Core durable commit、委派 SimpleContextEngine 的记录 wrapper，证明下一轮查询真实生成并消费价格 hint。实际原生快照有既有 1200 字符界限，Actor fixture 因此使用 850 字节；3500 字节仅用于公共合成契约回归，不能说生产会对所有这种大编辑回执发布完整正文。

在新目录运行 5 个 fresh Native Task、50 个本地合成请求，供应商 0。1400 字符初版触发既有 partial 快照，未当作合格机制证明；1000 字符的 160/240/300 收据压力用于免费校准。最终固定相同 9 次工具动作、10 次合成请求，两版各 4 次 complete + observed 编辑提交、文件字节一致，checkpoint SHA 通过，没有假持久完成：

| 最终请求指标 | TB146 基线 | 修复版 |
| --- | ---: | ---: |
| Context 选中项 | 8 | 9 |
| 四个编辑回执估价合计 | 1319 | 620 |
| 独立目录观察 | 未选入 | 选入，估价 3950 |
| 最终 Context 估价 | 1596 | 4847 |
| 完整请求 JSON 字节 | 46445 | 63146 |

这里证明预算能保留更多证据，**没有证明总输入下降**。Context 之外也可能已有目录信息，不能只凭新增条目声称找回了模型唯一可用的信息。固定动作的合成模型没有验证真实模型调用选择、业务质量或费用。

## 免费定向检查

| 检查 | Windows | Linux |
| --- | --- | --- |
| Contracts lib + 相关集成 | 236 + 9 通过 | 相同 |
| SimpleContext lib | 484 通过 | 相同 |
| Runtime lib | 644 通过、1 既有 ignored | 646 通过、1 既有 ignored |
| Runtime 相关集成 | 26 通过 | 相同 |
| Context wire lib | 10 通过 | 相同 |
| Context service full_contract | 2 通过，18 未执行 | 相同 |
| Conformance | 8 通过 | 相同 |
| 三包全目标 Clippy，`-D warnings` | 通过 | 未执行 |

选定格式、文档与差异检查见最终审计，不是全工作区 CI。Linux 使用固定 Debian builder `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`、`--network none`、Cargo `--offline --locked`。每项前后核 723 源；产物和验收对同一源码冻结。

精确旧版 CLI 从 TB146 的 721 源提取，ELF SHA `58645f203a2e3cc438dc4006b16f985330ee0e3ba7106a2dc8bb2e961691ea2e`；修复 ELF SHA `94b6007ce3c8c5eccc9d84a28dcfb0433dccb8b789a13b1e2b66883b697bbd4a`，723 源清单 SHA `fdcd5a738db4f2b31b7959aa2e485641165812b6567c276134d12791d5416373`。

校正日志保留：Context 测试曾误读 inspect summary；真实 Actor 初版因过大快照和 captured facts 通道前提失败，改正仅测试夹具；一次格式化遇到 Windows 编译映射文件锁，待释放后重做；Context process suite 最初误指定 adapter 的禁用 autotest 目标，随后改为真实 service 所属包，只续跑未通过/未执行项。最后接纳结果在 `accepted-checks.json`，初始失败没有冒充生产失败或抹去。

## 已授权付费窗口及实际终态

原 loopback 中转站 `http://127.0.0.1:8317/v1`，模型 `gpt-6-luna`，Responses/max/requested priority；沿原匿名 loopback relay，不新建 key。Windows/WSL `/models` 都确认目标可用；前后 3 个 gateway 文件 SHA 保持，但这不证明长请求流已恢复。

最终 v2 identity `tb147-context-projection-cost-live-pairs-v2-20261023`；plan SHA `9c6be33f8a573cebb9d02943338c3e63df1dc0176fd69f4e91f76eb57636862c`。预声明四臂 baseline-a / fixed-a / fixed-b / baseline-b，按 seed 配对初始字节、提示和权限，逐项校验后冻结。每臂 12 decisions/900 秒，合计 56 attempts、输入准入 1000000、输出 262144；全局重试 2、单请求 1、连续 unknown 2，进程授权 0。准入保留额是宿主估计，不是发票 token 上限。

v1 仅为未执行准备，增加严格 Task/Run 身份和缺失字段判定后保留原件并标记不执行；只有 v2 被启动。Frozen helper 检查 TaskId 已观察且稳定、Task/Run 跨臂唯一，普通 final 不能当完成。实际仅首臂启动：

| 事实 | baseline-a 实际结果 |
| --- | --- |
| TaskId | `8942e8c8-facb-4b4e-9c1d-695224c6e1d3` |
| RunId | `b8edbfcd-8ce9-45bd-adbf-3ab84337d7ff` |
| 业务产物 | 四份配置精确字节、300 收据保持、result.json 内容/类型、工具范围独立 oracle 全通过 |
| 决策/工具 | 8 次模型决策、10 次工具、4 次读取、4 个完整编辑、工具失败 0、精确额外重复 0 |
| Native | exit 1，stop=provider_transport；业务 oracle 通过不能替代此事实 |
| 持久 Task | awaiting_operator_review，task_completed=false；checkpoint checksum 和 event drain 通过 |
| Gateway | 9 attempts＝8 个逻辑请求 + 1 次 relay 重试 |
| 已报告用量 | 7 次：input 79460、output 1790；cached input 报告和 0，未报告次数 0 |
| 未知用量 | 2 次，保留 input 157514 / output 49152，不归零、不当实际用量 |

第 8 笔 HTTP200 后出现 SSE error，`request_timeout / server_error / stream_incomplete`，无完整响应/usage；第 9 笔同 body SHA 重试得到 HTTP500 `internal_server_error`，usage 仍未知。达到单请求重试界限后，本地 relay 以 `retry_request_limit` 阻断，Native 收尾失败。没有据此认定供应商额度耗尽或底层网络原因。

Frozen 控制器按既有失败规则停止并关闭 relay；9 准入/9 finished/20 条 ledger SHA 链闭合，active calls=0。后三臂没有 launch/events/native-exit。**没有修复版付费请求、没有付费前后比较、没有四臂质量结论，也没有费用改善证据。** 没有重放首臂、清空未知预留、放宽重试或自动创建新付费窗口。

## 审计与剩余范围

独立审核复算源、封存、plan/controller/binary、初始配对字节、免费动作与请求、账本链、同 body 重试、关闭状态及已结束业务产物。证据：[prepaid-integrity.json](../../experiment-evidence/tb147-context-projection-cost-20261023/independent-review/prepaid-integrity.json)、[terminal-review.json](../../experiment-evidence/tb147-context-projection-cost-20261023/independent-review/terminal-review.json)、[付费实际审计](../../experiment-evidence/tb147-context-projection-cost-20261023/live-pair-v2/live-comparison.json)。Controller 参考价估算不能当作账户真实费用或网关内部尝试。

最终工作树、源码、旧 TB144/TB145/TB146 及新证据完整性见 [本轮目录](../../experiment-evidence/tb147-context-projection-cost-20261023) 的 `FINAL_REPAIR_AUDIT.json` 和 `FINAL_SEAL.json`。后续真实质量/费用仍待一个另行授权、可完成的窗口；Windows tree helper 根因、供应商条件 schema 接收及混合长序列保持独立范围。本轮生产代码已完成选定优化，付费验证的未完成状态保留。
