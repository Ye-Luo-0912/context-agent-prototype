# TB151 长程任务的缓存与输入布局设计

日期：2026-10-23。状态：**审查与待实施设计**。本文没有新增生产缓存模式、变更默认布局、开启本地中转站显式缓存或执行付费缓存实验。生产修复及其验收由 TB151 主报告单列。

目标顺序是：任务准确性与继续执行可靠性 → 消除无用输入与重复工作 → 在仍然必要的输入上复用供应商前缀计算。任何缓存收益都不能换取陈旧正文、丢失用户指令、延后压缩、锁死工具能力或重放不确定副作用。

## 1. 当前已实现与实际证据

现有基础已经包括：

- Runtime 的默认 `CurrentStateLast`；动态 catalog、attention/currency 与 Focus/TaskProgress 位于尾部。
- 类型化 `EvidenceSplit`、最终消息与 tools 摘要绑定的 `PromptReuseBoundary`、B0/B1 断点和稳定的 isolation/workspace/endpoint/task/lane 路由 key。
- 可显式配置的 `ResponsesExplicit`，供应商未知时保持原 payload；有能力的维护调用使用 explicit-only、零断点以避免一次性写缓存。
- 请求内精确正文 witness、同版正文引用、成功工具回执精确引用；`ModelUsage` 及观察器区分 aggregate read/write/miss，缺失计量保持 `None`。

这些机制已存在；本文不会将它们计作新实现。当前布局为：

`static policy → selected Context + volatile Context → retained turn protocol → current state`

对封存 TB150 的全部 34 份真实 wire 及 30 对同任务相邻请求的只读复核见 [cache-audit/review.md](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/cache-audit/review.md) 和 [wire-prefix-audit.json](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/cache-audit/wire-prefix-audit.json)。每份 wire 的原始 SHA 均与准入账本绑定：

| 指标 | 观测 |
|---|---:|
| reported input / cached input | 379,992 / 6,912 tokens，1.819% |
| 同任务后续请求报告缓存读取 | 0/30 |
| 首次 wire 输入差异 | 30/30 在 `input[2].content` |
| retained protocol 严格追加 | 30/30 |
| 全部请求不同 tool 数组 | 1 种 |
| wire 包含 cache key/options/breakpoints 扩展 | 0/34 |

非零读取只出现在新 arm 的第一请求，三次各 2,304 tokens。该观察不证明低命中的唯一原因是布局；本地中转的转发、路由、隐藏渲染与自动缓存语义仍未知。

将相同对象只作离线重排的反事实中，修复两臂 canonical input JSON 最长共同前缀均值从 3,841 字节增至约 26,287 字节。完整对象前缀均值从 2,197 增至 25,147.8 字节。旧版 Context 也存在字符串内部尾部追加，其原 JSON 前缀均值约 18,076 字节；所以“仅两个完整 system 消息相同”不能冒充所有可复用 token 前缀都只有这些内容。**JSON/字节前缀不是供应商 token 前缀，重排未被发送，也未验证准确性或降费。**

## 2. KV 缓存与应用复用的边界

本文的 KV/prompt cache 是供应商对相同已渲染输入前缀的计算复用。应用仍发送完整、自足、当前有效的请求；命中或未命中均不改变可用证据和任务授权。供应商驻留、淘汰和实际结算由供应商控制，应用恢复记录不能宣称 KV 仍然存在。

请求内工具回执/正文引用是另外一层：减少同一请求重复携带的文本，且保留精确身份、版本、范围、完整性和当前请求内原文 witness。它不等于供应商 KV 命中。语义答案缓存、工具结果长期缓存、server-side conversation ID 也是独立产品能力；本设计不新增它们。

工具执行仍由 Core 每次检查当前权限/effect 身份；RuntimeActor 仍是唯一编排者。不缓存“允许执行”、审批、任务完成、验证 PASS、恢复成功或 effect 结果。即使输入里的历史 tool call 被缓存，实际派发也只能由本轮新模型输出与现有 Runtime/Core 流程决定，不能重放历史副作用。

## 3. 新模式：类型化、可选的 protocol-first

新增一个显式 opt-in 布局，名称待集成人收口，例如 `ProtocolBeforeContext`，保持旧反序列化与现有默认行为。结构为：

```mermaid
flowchart LR
    A[静态 policy / runtime facts] --> B[当前有效的 retained protocol]
    B --> C[动态 Context / foreground / misses / refs]
    C --> D[当前 catalog / progress / focus]
    E[当前真实 tool schemas] --> F[最终打包与断点绑定]
    A --> F
    B --> F
    C --> F
    D --> F
    F --> G[端点能力适配 / 完整请求]
```

- **静态区域**：站立 policy 和当前 runtime facts，内容或能力变化时正常失效。system prompt 中不加入回合 UUID、计数和时间戳。Schemas 保持现有确定性编码，但依旧随真实能力加载、撤销和预算决定变化。
- **追加协议区域**：当前 turn directive、现有 checkpoint note，以及合法 retained assistant/tool call/result 序列。保留角色、正文、call ID、参数、顺序及当前有效的 provider response-state。仅在前一最终投影确实为后一投影前缀时认定追加。
- **动态 Context 区域**：本轮检索选材、foreground、required misses、外置引用、restored bodies/read feedback。当前 selected block 每轮重算，并不视为跨轮固定 epoch。按现有低权限 user 角色呈现；不能升为 system 或改写成指令。
- **当前状态区域**：最新 catalog、真实可用工具、TaskAnchor/TaskProgress/Focus、权限/恢复/失败反馈继续最后呈现；不可为了前缀稳定保留过时状态。

布局只改变类型化层的相对位置，禁止扫描字符串头部猜层。缓存模式不参与 Context 选材排名，不制造第二份 task/epoch 调度真相。初期不添加应用级“每轮缓存快照”正文副本；只保留有界的前缀摘要、边界索引、布局版本和计量元数据。

**内容守恒验收**：在相同预打包状态、预算和工具面下，旧/新布局的消息对象集合、每个对象的角色/正文/身份/opaque state 相同，只有允许的层重排不同；协议内部序列完全相同，tool call/result 成对且不可拆散。若预算引起投影差异，应按真实最终请求重新验证 required coverage、引用 witness 和 ACK，不能以旧模式的检查结果替代。

## 4. 长程压缩与 epoch

“追加”不是无限保留历史。继续沿用既有 retained-turn 预算、完整 exchange 压缩、Context 生命周期、正文外置及 GC。缓存 epoch 只是**最终输入投影的复用范围**，不是新的持久执行状态：

1. 当前投影严格追加时，可延长候选协议边界。
2. checkpoint/tail repack、用户新指令、版本失效、正文/receipt 投影变化、能力变化、冷恢复或 opaque continuation 有界淘汰时，重新计算边界；前缀可以缩短，命中可以归零。
3. `TurnFrame::push_model_response` 已按六个 carrier/字节上限省略较旧 response-state，因而即使尚未 tail drop，长序列旧 wire 项也可能合法改变。不得为缓存绕过此限制。
4. 冷恢复保留 Task/Checkpoint 的现有事实，不持久化供应商 opaque state 为恢复凭据，不声称恢复了供应商 KV。完整原文/必要证据与不确定 effect 的原有恢复边界继续生效。
5. required miss、partial distill、扫描未完成与当前版本冲突必须及时可见；缓存失败不是这些状态的替代解释。

允许每次最终装配重新计算有界摘要；不为避免摘要计算保存全部历史请求。可以记录 body-free 的 `prefix_reset_reason`（checkpoint、schema_change、profile_change、projection_change、cold_restore），仅用于解释测量，不影响执行权威。

## 5. 最终请求绑定与多断点

当前 legacy hint 的摘要约束 System/User 前缀，而公开 `cache_breakpoints` 可独立命名其它消息。新模式需要由公共 contracts 统一定义最终多边界，而不是仅把裸索引向供应商透传：

- Final pack 完成所有删减、正文引用、tail repack 和 schema omission 后才生成边界。
- 边界携带编码版本、布局/投影标识、消息终点及该前缀与**最终 tools** 的摘要；受影响的 provider 还绑定 profile/协议/模型与实际渲染设置身份。索引有界、升序、去重，无整数溢出，且不能越过声明的静态/协议区域。
- 供应商适配器在最终 wire 转换后再次验证，使用真实 name codec、strict/schema 形状、response-state 展开和空消息过滤后的对应关系。不能把 common message index 当作 wire item index。
- 断点只能放在供应商正式支持的内容 block 上；一个 assistant 展开为 reasoning/message/function_call 多项时不得任意移位。无合法承载 block 时丢弃该断点并记录原因，不能悄悄扩大到 volatile Context 或使用未支持的 sibling 字段。
- 初期仅 B0（静态末端）与 B1（当前合法协议末端），最多两个。官方当前允许每请求最多四次写入，但不是必须用满。无效、过期或不可承载的提示不能触发新的隐式写入；完整消息仍按原内容发送。
- 对确认 explicit-only 的端点，零有效边界使用 explicit mode/零断点的无写形状；未知端点维持 provider default，不新增扩展。

当 actual rendered prefix 或 settings 改变时摘要正常变化；路由 key 不按每轮内容生成。路由 key 仍由 composition root 绑定 endpoint/workspace/isolation/task/lane，不能由模型输入或 Context 内容决定。

## 6. 独立端点能力与写策略

当前 `ResponsesExplicit` 是一个配置门，连带控制 routing key 与 explicit writes。应扩展为由可信 composition/profile 配置的独立能力：

| 能力 | 未确认时 | 确认后的用途 |
|---|---|---|
| 稳定 routing key | 不发送该字段 | 改善相同任务/隔离域路由稳定性；不作为命中事实 |
| 自动前缀读取语义 | 不推断 | 按端点真实能力测量，不人为模拟 KV |
| 显式内容 block 断点 | 不发送扩展 | 仅映射最终有效 B0/B1 |
| explicit/零断点无写 | 保持旧 payload | 维护一次性调用及无可写前缀时禁止写入 |
| TTL 及最大写入数 | 不推断支持 | 仅发送 profile 已验证的 TTL/上限 |
| read/aggregate write/per-TTL counters | 缺失为 unknown | 诊断、结算与经济评估 |

能力按 endpoint + model + protocol + serving profile 绑定，不能只认 OpenAI-compatible URL 或模型别名。一次 HTTP 接受只能证明形状接受；不证明请求未被中转删字段、背后模型/计费 profile、KV 命中或成本下降。精确字段拒绝可生成类型化诊断并保持任务错误边界，不盲目重试未知用量。

写入策略分为 `provider default`、`explicit no-write`、`explicit bounded-prefix short-TTL`；实际命名和兼容方式由后续公共接口切片决定。初期只在已确认端点显式启用短 TTL，不默认开启 12h，不建立自动付费预热/续跑任务。

优先缓存确实仍要发送的静态/追加前缀；不填充无用文本满足最小长度，不 pin 无关 Context，不因为已写入而推迟必要删减。min-visible-token 门槛需要供应商 token/可信 tokenizer 语义；字节数和 `approx_tokens` 只能用于保守估计，不能声称已满足官方门槛。

## 7. 官方语义与成本模型

依据 root 于 2026-10-23 核验的 [OpenAI prompt-caching 官方文档](https://developers.openai.com/api/docs/guides/prompt-caching)：当前指南要求完整已渲染前缀精确匹配（包含工具及相关设置）、至少 1,024 visible tokens；每请求最多四次写入；explicit mode 无断点不写缓存。其列明的 30m/12h 写价倍率分别是 1.25×/2.5×，Sol cache-read 倍率是 0.05×。**这些是文档中的该类模型/服务语义，不证明本地中转站按此收费。** 价格和能力应随 profile 固定并注明核验日期；未验证中转账单时只给情景成本与上界。

对某个已验证计量包含关系与价目表的 profile，定义总输入 `T`，缓存读取 `R`，写入 `W30`、`W12`，普通输入 `U`；仅在供应商确认这些互斥桶的情况下满足：

`T = U + R + W30 + W12`

若普通输入单价为 `p`/M tokens，输出单价为 `q`/M，输出为 `O`，则估算：

`C = p × (U + r×R + w30×W30 + w12×W12) / 1,000,000 + q×O / 1,000,000`

这里 `r/w30/w12` 来自确认 profile；OpenAI Sol 文档情景为 `0.05/1.25/2.5`。`cache_miss` 是读侧观察，可能含普通输入与写入，不能再次加到公式。也不能把 `T` 与所有 cache 桶直接相加；原始计量保持不变，派生的 `U` 只在明确包含关系后计算。负数、冲突、超范围计量标记无效/unknown，不能静默截断修正。

若 aggregate write `W` 已知但 TTL 归属未知，且已确认允许的写价范围为 `[w_min,w_max]`，可对未知写入部分分别用上下限计算成本区间。若只知 `T/R`，而 `W` 未报告，最保守情景为：

`p × ((T-R)×min(1,w_min) + r×R) / M ≤ C_input ≤ p × ((T-R)×max(1,w_max) + r×R) / M`

该式要求价目范围与计量包含关系都已确认；否则只能报告 tokens 和未知价格。准入预算使用已配置最大写价与保守 token ceiling，不以预期命中释放预算。失败请求缺少 usage 时仍按原账本保留完整 unknown reservation，不通过后续缓存命中、哈希相同或估算成本予以退款。

写入是否值得，按相同 prefix 的预计后续有效读取量决定。以 `P` 个仍然必要 tokens、写一次、后续 `n` 次完整读取为简化情景：

`相比全部普通输入的节省 = p × P × ((n+1) - w - n×r) / M`

所以仅在 `n×(1-r) > w-1` 时有正理论收益。代入上述文档情景，30m 一次后续完整读取、12h 两次后续完整读取才跨过该简化门槛；这不含过期/驱逐/路由失败、部分命中、其它写入、延迟与任务行为变化，不能当作实际保证。初期策略无需预测精确任务长度：先用只写稳定必要前缀、短 TTL、明确最大写成本和无预热约束，实测后再决定是否加入预测。

## 8. 计量贯通

后续实现应贯通以下可选原始事实，而不是只在报表算一个命中率：

- 请求：布局版本、profile/capability digest、lane、最终 prefix/message/tools 摘要、有效断点和写策略/TTL、token 保守上限。
- 响应：reported model/tier、普通 input/output、reported cache read、aggregate write、各 TTL write、供应商 miss，以及未报告/无效字段。
- 重试：每次 attempt 的已知量各结算一次，保留未知预留，不把成功 attempt 的命中摊回此前失败。
- 路径：main 与 maintenance 各自累计，包含 compaction/distill 成本；不同 profile 和价格日期不能直接汇成同一美元数字。
- 诊断：前缀是否稳定、合法 reset 原因、首次 wire 差异/工具面变化、质量 oracle、总输入、latency/TTFT、unknown。body-free 默认日志；原文 wire 仍走明确 opt-in 的证据通道，禁止打印凭据。

当前 `ModelUsage`/observer/重试及 compaction propagation 仅保留 aggregate write；新增 per-TTL 必须兼容旧 serialized records，并同步事件、公共协议/客户端、状态汇总与相关 conformance。未报告字段继续 `None`，不可把 missing 当 0 或将 aggregate 重复加入 per-TTL。

## 9. 生产集成点与切片验收

| 切片 | 主要当前入口 | 必须通过的验收 |
|---|---|---|
| A：本次已完成的只读证据 | `cache-audit/audit_wire_prefix.py`；原 TB150 wire/ledger | 34 SHA 绑定、30 对分析、原件不变；结构与供应商因果明确分开 |
| B：提案中的 opt-in 布局 | `agent-contracts/src/model.rs` 的 `PromptLayout/ModelInput/into_messages`；`agent-runtime/src/prompt.rs` 的 assembler；`services.rs`；`agent-compose/src/lib.rs` 的 `compose_with_prompt_layout` | 旧默认/旧序列化不变；内容/角色/协议守恒；最终预算、required/body coverage、ACK 同一请求 |
| C：提案中的最终多边界 | `agent-contracts/src/model_cache.rs`；`ModelRequest`；`agent-runtime/src/actor/model.rs` 最终 pack/into_request；`provider-openai/src/lib.rs` wire builder | hostile/stale/overflow/duplicate/out-of-range 与 changed tools/opaque expansion 不产生额外写；supported block placement；完整正文照常发送 |
| D：提案中的能力/计量 | `provider-openai/src/prompt_cache.rs`、`responses.rs`、`sse.rs`、`diagnostics.rs`、`retry.rs`；contracts `ModelUsage`；compose profile/env；compactor | 默认未知端点 payload 不变；显式能力单独验证；TTL/aggregate/per-TTL/缺失冲突与重试精确贯通；维护零断点仍生效 |
| E：未来受控真实实验 | 既有 `agent-compose/tests/kv_cache_walk`、cache wire/routing tests；新冻结 controller | 先完成免费 gates，再按另行明确范围执行；本次未运行新的付费实验 |

接口变更由集成人统一收口，不让各 adapter、ContextEngine 或客户端独立制造状态或默认开关。某一切片通过只能证明对应事实，不能等同默认启用、真实质量通过或账单降费。

## 10. 免费长序列质量门与未来真实验证

免费 gate 至少包含一个超过现有六个 opaque carrier/retained-tail 边界的混合序列，并在必要时通过低预算确定性触发 repack；不要只测静态 Context + 两次进度变化：

- 多文件 read/list/edit、精确当前正文引用、partial/错误观察、同版本同范围、不同范围、版本切换、外部修改和目录成员变化。
- 检索、foreground、required miss、外置/回取、GC、冷扫描/恢复未完成、partial distill 与后续正确补全；不将未完成看作空/完整。
- 多次指令/约束加入、长程 checkpoint 后继续、精确保留必要指令；完成判断仍由既有 OperatorClosureOnly/Core 事实决定。
- 工具 load/withdraw、明确拒绝后独立允许工作、审批/unknown effect，不从缓存恢复权限或自动重放。
- 请求准备、ingest/maintenance、provider wait 各取消边界及 checkpoint rollback/join；取消后恢复不丢 directive、不伪造 cleanup 完成。
- 主/维护输入预算、最终 body witness/ACK、合法工具对、opaque state 淘汰、cache miss/字段拒绝/unknown usage，均保持任务可诊断终态。

验收使用独立字节/版本/范围/业务 oracle 与原有行为测试；布局实验不能手工修候选、注入实时反馈或悄悄增加允许工具/预算。非 cache gates 必须先通过，缓存统计不能掩盖任务失败。

未来真实缓存实验采用隔离的交替 ABBA，而不是连续跑 A 再 B 的共享 warm pool。两臂相同任务、模型/high、权限、预算、token ceiling、输出 oracle 和 wire/settings；每臂隔离的 early static namespace 防止串池，所有隔离差异先做结构 gate。分别记录自然 cold/warm 请求与所产生的写成本，禁止额外不计价预热；每个 arm 新 Task 与封闭账本，unknown 单列，保存原始源/wire/profile 绑定。

先验证本地站确实接受并保留所需字段，再讨论缓存收益。成功标准为：独立质量/边界不退化、所有账本闭合、总 input 与 known/unknown usage 均透明、确认价目下总成本区间具有可比较性；不以单次 hit、稳定 JSON hash 或某个 cache-read 百分比替代。仍不支持 per-TTL 或底层账单核验时，报告有限的 token/结构/延迟结果，保留经济结论未知。

维护 quota、追加指令在极长压缩后的保留等可以作为下一轮假设核查，但本设计没有据此新增“已证实缺陷”或要求现在扩大实现范围。

