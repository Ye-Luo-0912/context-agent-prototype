# TB157：Focus 重复投影与长程追加、冲突修订验证

本轮已消除当前完整指令在 Focus 中的准确副本，接通对应预算返还和实际分层计量；免费千轮机制测试及两组十阶段真实任务对照均通过。真实已知输入减少 3.56%，无新增 unknown。未发现本轮覆盖情景中的追加来源丢失、冲突重申乱序或例外撤销错误；这不构成任意长程任务质量保证。

## 复现与生产修复

Runtime 的 `runtime_prompt_focus` 将当前完整 User 正文写入 `FocusState.current_query`。原装配器随后既发送 Turn 的 User 消息，又在 System Focus 的 `CURRENT DIRECTIVE` 中重复同一正文；预先选材预算及 `current_focus_tokens` 同样收取了两次正文成本。

以显式中性 Task goal 和空历史 Context 隔离复现：同一条包含尾部约束的 5,316 字节正文在最终请求出现两次。修改生产代码前的同夹具测试预期失败；候选版出现一次，正文仍是完整 User 消息。原始红绿命令、源码阶段清单和夹具保存在 [本轮证据](../../experiment-evidence/tb157-focus-and-revision-reliability-20261024/)。

- [Prompt 装配](../../crates/agent-runtime/src/prompt.rs) 只在非空的完整当前输入与 Focus query 逐字节相等时省去 Focus 中的指令副本。独立查询、前缀相似及空白差异仍保留；Goal、Phase、active entities、TaskAnchor 和 TaskProgress 正常投影。三种布局都保留完整 User 正文。
- 初始 materialize 和最终装箱重算均使用新的 `focus_frame_tokens_with_input`，为 Context 返还准确省下的预留，而非只在最后发出前删正文。[Actor 生产调用方](../../crates/agent-runtime/src/actor/model.rs) 两处均已接线。
- `prompt_layer_costs_from_input` 按最终 Turn 与 Focus 投影计量。原三参数 `focus_frame_tokens` 保留其独立、保守用法，避免让缺少实际 Turn 依据的调用方低估开销。
- 既有 TaskProgress 测试的文本区间提取适配两种合法 Focus 开头；原进度字符上限没有放宽。

本轮没有新增自然语言约束分类器、任务调度者、权限源或 checkpoint 格式。Task/Runtime/Core 的原有权威和原始用户来源保留机制继续适用。原始 Task goal 与当前指令属于不同投影语义；本次省去的是 Focus query 的准确重复。

## 免费长程机制验证

[新增长序列测试](../../crates/agent-runtime/tests/turn/directive_long.rs) 通过真实 SimpleContextEngine 和 Runtime API 执行 1,000 条 continuation 聊天、十次有实际内容的指令输入、两次冷恢复、十次显式 Context GC，并穿插任务切换。两次重建均使用新的 Runtime、Context 和持久 journal/store；这一夹具的用户来源使用有界 inline fallback，原封存输入 artifact 路径由既有 directive 冷恢复回归继续覆盖。

每次模型请求都检查全部 prior 原文、顺序、User 角色及当前完整指令；同 Task 较晚的 retry=4 之后重新提交完整相同的 retry=2 原文，要求最终重申排在冲突修订之后。还检查旁支 Task 的要求没有进入主 Task 的来源。共捕获 1,014 次模拟模型请求；最终保留九条 prior，Context 有 1,989 个外部条目、3 个驻留条目，累计可逆外置 2,022 项，没有存储删除。供应商调用为 0。

这是来源交付和生命周期机制验证：模拟模型不解释自然语言，也不以这 1,014 次模拟请求冒充真实模型长程质量。

| 已执行检查 | 结果 |
| --- | --- |
| Focus 同夹具修前/修后 | 2 份正文的预期红 → 1 份完整 User 正文的绿 |
| Runtime 库 | Windows 662 / Linux 664 通过，各 1 项既有忽略 |
| Windows Actor / Turn | 102 / 184 通过，Turn 1 项既有忽略；包含取消、恢复、来源管理及千轮序列 |
| Linux 定向长序列 | 两项通过：Focus 实际请求、千轮来源/GC/冷恢复 |
| Compose 库与缓存/恢复 | 57 库测试；adaptive 1、routing 3、production sequence 6、恢复 2 通过 |
| Conformance | 35 通过 |
| 本地静态检查 | Runtime/Compose 全目标 Clippy `-D warnings`、Windows 全工作区 all-targets check、fmt、文档检查通过 |

代码审查完整读取修改函数、新增长序列测试及直接装配/计量路径，对大型 Actor、Prompt、TaskProgress、回合测试和缓存集成文件做定向读取与差异检查。没有宣称全仓逐行审计或远端完整 CI。所有命令都有独立 stdout/stderr、退出码和对应源码摘要清单；测试夹具字段/所有权调试失败、首次基线快照构造失败和成功后的正确源锁均保留。

## 有界真实任务对照

沿用原本地中转站 `http://127.0.0.1:8317/v1`，模型 `gpt-6.1-sol`、reasoning `high`、请求档位 `default`，响应报告档位 40 次也均为 `default`。没有 Fast、warmup、裁判反馈注入或人工修候选。

两个新 Task 各执行同一十阶段策略文件任务，每阶段都是新用户输入；之后九阶段均先冷恢复同一 Task。共十八次冷恢复。场景包括文档 schema 升级但保留公共 API、north/south 各自的 canary 例外与单独撤销、全局 retry 2→4→2、locale 改为 zh-CN，以及不应采用的拒绝草稿引文。每阶段仅授权并要求一次 `fs.write` 写派生的 `decision.json`；公共 API、测试和审计文件保持原字节。

每阶段独立校验严格 JSON 类型、全部策略字段、工具调用范围、文件后像、checkpoint、事件排空、Task/Run 身份。裁判期望值没有发给模型，观测结果不影响后续预定提示。原源码与候选均离线构建自精确源快照；没有复用原 TB156 的旧付费 Task 或补跑旧请求。

| 指标 | 修复前 | 候选版 |
| --- | ---: | ---: |
| 文件与身份校验通过阶段 | 10/10 | 10/10 |
| 成功模型响应 / 供应商转发 | 20 / 20 | 20 / 20 |
| 已知输入 token | 99,752 | 96,198 |
| 已知输出 token | 1,560 | 1,578 |
| cached input token | 15,232 | 17,408 |
| 转发请求原始 JSON 字节合计 | 418,303 | 400,509 |
| 当前指令的额外完整副本 | 20 | 0 |
| 当前 Focus 累计估算 token | 4,436 | 260 |
| 所有 prior 原文的逐次准确校验 | 90 | 90 |
| 工具调用 / 未要求的额外调用 | 10 / 0 | 10 / 0 |
| 重试 / 新 unknown | 0 / 0 | 0 / 0 |

所有四十个最终出向正文与持久账本请求 hash 相同；模型、思考档位及服务档位逐次断言。每个候选请求恰好一份当前完整 User 正文，较早的所有来源也都完整且只保留一份原始 User 来源。两组各九次跨进程续接仍保持同一 Task。无关文件全部保留原字节；引用中的 tls=false/audit_log=false/API v9 没有成为实际策略。

本次已知输入下降 **3,554 token（3.56%）**，原始请求字节下降 **4.25%**，模型/工具调用次数相同。Focus 分层计数是本地估算，不与供应商 tokenizer 当作同一量。腾出的 Context 配额可以装入其他证据，其他任务不保证总输入同比下降。cached 多 2,176 是观测事实；小样本、路由和已有服务缓存状态不足以证明这次改动带来的缓存因果或稳定账单收益。

全窗上限 56 转发 / 1M 输入 / 262,144 输出，单请求重试 10、总重试 20；实际 40 转发全部结算，输入 195,950 / 输出 3,138 / cached 32,640，无新增未知预留。账本链完整、admission closed、active=0。旧 TB156 及更早 unknown 和冻结证据不冲销、不重放。见 [冻结计划](../../experiment-evidence/tb157-focus-and-revision-reliability-20261024/paid-live/plan.json)、[独立输入与来源审计](../../experiment-evidence/tb157-focus-and-revision-reliability-20261024/paid-audit.json)、[账本审计](../../experiment-evidence/tb157-focus-and-revision-reliability-20261024/paid-live/ledger-audit.json)。本窗口已结束，无自动付费后继。

## 交付与限制

最终源码 743 文件，相对 742 文件基线：9 个已有文件改变、1 个新增测试、733 个原字节保持。生产修改仅涉及 Prompt、Actor 的预算调用和公共 helper 导出，其余为必要回归。付费候选与最终源码一致：`dfd57c279e4195f59d81e58bf8a43d52d30bd62f0f924be53f59ebf6dfc52a16`。候选 ELF 为 `e5891c5a3bc9c4090ddb9573c6e0117336418e9060438ef057f966ba65f0b737`。

保留机制仍有 32 条 prior / 1 MiB 界限，不会自动判定任意自然语言修订，也不替代 Core 的权限检查。真实模型只测了一个预定的十阶段轨迹，千轮测试主要重复 continuation；没有覆盖任意复杂冲突、未显式撤销的歧义、超过保留容量、供应商切换或大量跨进程 lineage。后续重点应按实际失败扩展长程任务轨迹和来源覆盖验证；当前 Task goal、历史要求内部的语义重复及其他层的重复需要独立判断，不能仅为降输入删去仍有独立作用的内容。
