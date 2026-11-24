# TB204 通用供应商缓存方案与Core/Runtime复查

2026-11-04，本轮交付一套通用缓存方案，修复缓存费用账本在旧checkpoint恢复时回退的问题，并验证现有缓存链路。高命中方案的后续阶段列明接线位置、预算规则和验收条件。本轮供应商调用为0，实际供应商命中提升与费用变化待对照测量。

## 目标与现状

目标是在任务质量、权限、证据完整性和预算约束内，提高供应商上报的token加权缓存命中率，并降低总输入费用及首token延迟。稳定长前缀场景以稳态90%命中率作为待验证目标，动态工作负载按其实际可复用比例评估。该目标属于方案验收指标。

当前代码已有可复用基础。

| 现有能力 | 当前接线与边界 |
| --- | --- |
| 提示布局 | 默认`CurrentStateLast`，`ProtocolBeforeContext`显式启用。后者把完整工具交互放到动态Context和TaskProgress之前 |
| 复用证明 | `ModelInput::into_request`在最终输入上绑定角色、协议对和工具定义，adapter再次检查实际渲染后的合法边界 |
| 通用缓存会话 | Task持有`PromptCacheSession`，保留有界前缀摘要、最多2次bootstrap、费用预留和unknown。当前经济控制支持单一30m写入费率 |
| 供应商适配 | 当前显式适配位于provider-openai，自动缓存端点沿用默认请求形状。兼容协议本身不能证明支持显式缓存参数 |
| 可观测性 | `ModelUsage`已有read/write/miss和TTL桶，`OpenAiCallObserver`可检查最终HTTP形状。后者是逐调用接口，尚需统一接入生产观测 |
| 工具定义 | `RoundSurfacePlan`已有确定性排序。加载集合、验证ID枚举和最后一轮工具收口仍会改变schema |
| 历史窗口 | 常规保留基线为6组完整交互，Runtime可利用额外send headroom保留更多。容量压力下仍会移动窗口并重写前缀 |

代码入口见[请求布局与证明](../../crates/agent-contracts/src/model.rs)、[缓存会话](../../crates/agent-contracts/src/model_cache_session.rs)、[最终渲染适配](../../crates/provider-openai/src/adaptive_cache.rs)、[工具面](../../crates/agent-runtime/src/surface.rs)和[历史容量计算](../../crates/agent-runtime/src/budget.rs)。

## 通用职责划分

```mermaid
flowchart LR
    C[Context选择与版本] --> R[Runtime最终输入与复用边界]
    R --> A[Adapter实际渲染与能力检查]
    A --> P[通用缓存策略与Task费用账本]
    P --> W[Adapter缓存参数映射]
    W --> V[供应商]
    V --> U[已结算用量与调用观测]
    U --> P
    K[Core审批与effect提交] --> R
```

公共层继续使用已有`ProtocolReuseBoundary`、`CachePreparedView`、`PromptCachePolicy`和`PromptCacheSession`。新增能力描述应独立于模型名称，包含自动前缀缓存、显式断点、可用TTL、路由键、工具追加及调用限制能力、opaque状态可复用条件、用量字段覆盖，以及经过确认的计费模型。每个profile绑定配置端点、模型、协议、渲染版本和租户隔离域。

Adapter只把当前端点已确认支持的能力映射到具体参数。公共策略依据有效的最终输入边界、剩余额度和已观察复用率作决定。能力未知时使用端点默认行为并记录未知项。供应商特有的内容块位置、参数名、隐藏渲染及缓存查找规则留在adapter。

Runtime继续持有Task、Turn、Checkpoint和执行调度。Core继续在调用时核验工具面、参数、grant、effect身份和提交条件。前缀命中只影响输入计算复用。

## 高命中请求结构

建议按变化频率分层，沿用原消息角色。

1. 稳定系统规则和渲染版本。
2. 完整的Task创建目的与仍有效的User来源，按既有身份和时间顺序保存。
3. 已结算的完整模型/工具交互段，段内追加且保持call/result配对。
4. 当前选择的证据、恢复正文和需要显式说明的缺失项。
5. 当前Focus、进度、累计预算、动态可用工具状态与本轮新指令。

缓存断点优先选择稳定规则末端、上一轮仍可匹配的已写边界、当前已结算协议段末端。数量、最小长度、TTL和是否需要显式保留旧端点由能力profile约束。字节数用于本地容量和结构诊断，供应商token门槛使用该供应商的可验证计量。

长历史采用容量约束下的分段策略。允许的请求容量内追加完整交互，接近输入/输出预留边界时执行一次有明确版本的新段压缩。压缩产物保留指令来源、必要证据、effect状态和工具配对，以新段作为后续复用基础。实际撤销、更正、资源失效和必需正文缺失立即触发对应状态更新。具体段长度通过任务质量、输入成本和失效频率共同选择。

本轮结构探针通过生产`TurnFrame::checkpoint_tail`和`ModelInput::into_request`生成两种布局，使用相同工具和内容，模拟没有额外send headroom时的6组交互窗口。

| 布局 | 第6轮完整消息公共前缀字节 | 第7轮公共前缀字节 | 第7轮消息总字节 |
| --- | --- | --- | --- |
| CurrentStateLast，Context逐轮变化 | 2430 | 2430 | 25728 |
| ProtocolBeforeContext，相同6组窗口 | 21401 | 2511 | 25728 |

这是本地逻辑消息结构测量，尚未经过供应商tokenizer、隐藏指令和缓存查找。结果表明布局优化需要与历史保留方式配合。探针见[可执行示例](../../crates/agent-runtime/examples/cache_prefix_geometry.rs)及[原始输出](../../experiment-evidence/tb204-generic-cache-design-20261104/prefix-geometry.json)。

## 工具、Context和opaque状态

工具schema采用确定性排序、稳定字段序列化和语义版本。动态验证ID、当前权限状态及可用调用集合应逐步与稳定定义分开，Runtime仍对当轮参数和可调用范围进行强校验。具有工具追加或调用mask能力的adapter可保持稳定定义并投影当轮可调用集合。缺少该能力时发送当轮真实工具面，记录schema变化导致的前缀失效。

Context继续按任务相关性、版本和必要证据选择。对完全相同的选择结果保持确定性序列，对新增资料保留完整来源消息边界。GC、失效与用户撤销会产生新的内容版本或复用段，缓存策略消费这些事实。

当前通用协议证明会在首个opaque response-state载体前收紧稳定边界。这是明确的命中上限来源。后续可由adapter证明特定opaque状态的完整重放、渲染身份和可标记位置，再将其纳入候选前缀。支持条件、取消、过期、跨provider重放和工具调用配对都需要独立回归。

## 供应商能力映射

公开文档于2026-11-04查询，部署profile仍需绑定实际路由和模型。

| 类型 | 公共策略 | 适配要点 |
| --- | --- | --- |
| 自动前缀缓存 | 稳定前缀、完整追加交互、结算用量观测 | DeepSeek公开文档描述自动缓存及hit/miss计量，完整持久化前缀与共同前缀发现都会影响复用 |
| 自动隐式缓存 | 同上，按实际使用协议解析用量 | GLM公开文档描述自动识别与`cached_tokens`，建议足够长的前缀。TTL和显式断点能力由实际端点确认 |
| 显式断点缓存 | 公共策略决定边界及写入经济性 | OpenAI较新模型支持内容块断点及不同TTL。较早模型使用另一套隐式规则。路由键在不同模型上的用途也有差异 |

依据见[DeepSeek缓存文档](https://api-docs.deepseek.com/guides/kv_cache/)、[GLM缓存文档](https://docs.bigmodel.cn/cn/guide/capabilities/cache)和[OpenAI缓存文档](https://developers.openai.com/api/docs/guides/prompt-caching)。

## 成本与观测

每次尝试只结算一次，区分输入总量、已知read、各TTL写入、普通输入和unknown预留。自动缓存profile依据确认的计费模型处理写入成本，缺失字段保持未知。显式写入前使用原任务额度预留最坏费用，收益估计仅决定是否发出缓存建议。

统一比较使用以下指标。

- token加权命中率为有效上报的cached输入总和除以上报输入总和，同时列出用量覆盖率及unknown预留。
- 输入费用按普通输入、cache read和各TTL write的独立价格计算。写入桶只计一次。
- 同时报总输入、输出、首token与完整调用延迟、任务完成质量和错误率。
- 记录第一次前缀变化发生在工具定义、系统规则、User修订、协议窗口、Context还是动态尾部。额外记录profile变化、过期、未知字段与adapter拒绝。

公共写入判据使用预计可复用token、复用概率、读写价差、剩余Task预算和安全余量。TTL选择按预计复用间隔与实际费率，首次请求写入、失败尝试和维护调用均进入总费用。预热是单独记账的可选策略，默认依赖实际业务调用建立缓存。

建议先用固定输入的重放验证字节与角色，再对同一配置进行隔离的A/B或交替对照。基线为当前生产布局，候选依次加入协议前置、分段保留、稳定schema和适配能力。每个阶段测量质量、费用及命中，保留相同输入预算、输出预留与权限。

## Core与Runtime优化判断

| 优先级 | 发现与处理 |
| --- | --- |
| P0，已修复 | 公共Runtime恢复旧checkpoint会把现存Task缓存费用变回0，遗漏该Task的快照也可让费用消失。已复现并修复 |
| P1，缓存结构 | 动态schema和协议窗口移动会使整个后续前缀失效。先统一观测，再实现分段保留和有能力约束的工具定义稳定化 |
| P1，Core/Runtime审计 | 静态检查发现`emit_unknown_model_usage_row`忽略事件写入错误，取消路径随后标记已记账。需要注入journal失败验证，再决定事务化记账与恢复义务的修复范围 |
| P2，Runtime准备成本 | `retained_turn_exchanges`逐候选重建并计量协议消息，长历史下有重复工作。先测准备CPU、分配与取消延迟，再复用不可变分段成本和最终准备结果 |
| P2，Core性能 | 审批/effect/恢复仍由Core持有。可测journal flush和身份查询开销，再优化有版本绑定的只读索引及写入批次 |

本轮Core审查局部覆盖事件提交、generation围栏和恢复校验，未进行全Core性能分析。上述审计和性能候选分别标明静态发现与待测量范围。

## 本轮实际修复与验证

旧checkpoint恢复的新增回归修复前两项均失败，已记缓存费用从200000000归零，省略费用所属Task的快照也被接受。数值单位是配置下的输入费用微单位，测试未产生真实费用。

当前恢复过程保留现存Task共享的缓存会话，合并checkpoint与live账本的保守费用下限及bootstrap计数。迟到结算和丢弃旧请求也受到该下限约束，恢复后暂停可选缓存写入。若快照省略当前仍持有缓存预算历史的Task，Runtime在Core/context变更前明确拒绝。需要支持移除这类Task的恢复时，应先设计可持久对账的归档交接。

本轮还更新一处过期wire测试断言。空Context下仍存在独立的历史Task创建目的User消息，测试现在严格核对其角色、正文和第二个断点，并核对当前输入位于断点之后。

| 定向验证 | Windows | Linux |
| --- | --- | --- |
| 通用cache合同与成本控制 | 25通过 | 25通过 |
| 新增公共Runtime账本恢复 | 2通过 | 2通过 |
| 既有instance恢复 | 15通过 | 15通过 |
| 自治执行 | 40通过 | 40通过 |
| 现有adapter缓存逻辑 | 10通过 | 10通过 |
| Compose→真实HTTP本地fixture | 5通过 | 5通过 |

Windows严格Clippy覆盖contracts、runtime、provider、compose及新增恢复测试。原始失败、测试准备误差、过期断言与最终通过记录分别存档。[命令与证据](../../experiment-evidence/tb204-generic-cache-design-20261104/)

## 后续实施顺序

1. 完成通用能力profile和生产观测接线，复用现有usage与final-wire诊断，覆盖自动和显式缓存模式。
2. 实现有界历史分段和稳定schema投影，验证撤销、GC、参数拒绝、旧checkpoint及完整工具协议。
3. 基于实际观测调整公共成本策略和TTL能力映射，覆盖缺失用量、失败、并发、冷恢复和供应商差异。
4. 用相同任务与配置做独立对照，达到质量与成本验收后再决定默认启用范围。

本轮已完成通用恢复修复、结构探针和方案设计。后续能力profile、分段保留及生产命中诊断尚待实施，实际高命中效果以供应商上报和对照任务结果验收。
