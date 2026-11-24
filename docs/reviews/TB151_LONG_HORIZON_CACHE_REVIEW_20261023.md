# TB151 长程任务可靠性审查与缓存方案

2026-10-23。本轮围绕长程执行、必要证据的准确性、重复工作和 KV/prompt cache 审查，完成五处已复现修复，并给出可逐片验收的缓存重构设计。**新的缓存布局尚未实现或默认启用；本轮供应商推理调用为 0。** 真实缓存数据来自只读复核封存 TB150，不能当成 TB151 新缓存实验。

共享工作树为 `main` / `50bccd2086bb7a6cce6adb7638635bb74440f027`。最终 731 个源/配置文件：6 个已有修改、2 个新增、723 个开工源保持原字节；旧未提交工作与所有历史证据保留，未暂存或提交。源清单 SHA：`947957ed8e835988a6bb9f0c492a5699dd69a2001b0108362f61fb5cae908ab9`。

## 已确认、已修复的阻碍

| 问题 | 修复前证据 | 修复与实际边界 |
|---|---|---|
| 目录快照消耗文件复验配额，旧文件可长期等待 | 真实 builtin 文件读取+8目录列举，受控 Unknown footprint 后，4轮都尝试同8目录，32次不适用的文件哈希，旧文件从未复验 | 同一类型化资格判断供候选与 Actor 入口使用，目录不进入文件 oracle；同探针为1次文件哈希后3轮0次。20文件+8目录按 `[8,8,4,0]` 恢复，目录仍 pending，不伪造 Fresh。 |
| required 路径/实体及 foreground 冷扫描不前进 | 预算1、2 pending卡片时，6轮始终扫描非匹配前缀；exact-ID立刻能取到目标。4,353卡片、默认4096项/2秒预算时3轮仍未到尾部 | 最多8条按任务和规范化查询绑定的私有游标，指向精确 id/hash，按预算循环推进，暂时失败/取消不阻塞后继页。每次预览独立保留 unread；成功restore清游标，不持久化新的任务权威。默认夹具第2轮取到尾部，不保证任意磁盘/规模均两轮。 |
| 摘要来源被截断却不披露 | 5,029字符来源只提供2,000字符给压缩器，尾部约束未进入输入，生成卡却没有partial说明 | 输入和卡片都声明只读前缀，仍服从原2000字符上限。DerivedFrom保留，原始来源完整可fetch；不是修复已删除数据。 |
| 只读取旧卡片前缀却退役整张卡 | 合法恢复的4500字符episode卡只读前缀后仍可标Superseded | 部分来源仅建立provenance，不能替换未完整包含的旧卡；完整2000字符来源的成功摘要控制仍可替换。普通新摘要输出上限512，超长旧卡为合法恢复/替代引擎边界。 |
| 压缩失败/空文本的fallback也可退役旧卡 | 硬错误夹具在成功摘要控制之后红失败；fallback输出上限512可能丢旧卡尾部 | 私有调用返回“成功非空摘要”事实，替换需同时满足完整来源与成功摘要。错误、空白、携带usage的空摘要错误或不可用fallback均保留旧卡；已知usage、unknown和重试仍按原账本记录。 |

这五项对应三类问题：复验调度、冷读取活性、摘要覆盖与退化诚实性。Core 的权限/effect/提交/恢复权威、RuntimeActor 唯一编排者、ContextEngine 可替换接口均未改变。目录不确定性、UnreadColdPage、partial来源和失败压缩不会被缓存命中或 summary 文本掩盖。

完整机制、精确红绿日志及读取范围见 [Runtime审查](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/long-horizon-audit/review.md)、[Context审查](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/context-audit/audit.md)、[独立最终交叉复核](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/long-horizon-audit/cross-review-context.md)。Runtime红控为1过/2失败，新公共回归4/4；Context新冷页8项及distill新5项在完整库验收中再次运行，筛选重复执行不累计为新增覆盖。

## 最终执行验证

| 检查 | Windows | Linux |
|---|---|---|
| Context完整lib | 516通过 | 516通过 |
| Runtime完整lib | 657通过、1既有忽略 | 659通过、1既有忽略 |
| 9个Runtime集成targets | 31通过 | 31通过 |
| resource_revalidation liveness过滤 | 3通过、7过滤 | 3通过、7过滤 |
| context-contextcore lib | 10通过 | 10通过 |
| context-service service/full_contract过滤 | 2通过、18过滤 | 2通过、18过滤 |
| conformance builtin/dependency_boundaries | 5+3通过 | 5+3通过 |
| Contracts/Context/Runtime all-target Clippy -D warnings | 通过 | 本轮未执行 |
| agent-tui Native构建 | 本轮未执行 | 通过 |

最终Context完整lib包含既有10k-user-turn有界性用例；它不等于真实模型执行10k自主决策的业务验证。liveness覆盖取消/状态/显式继续、5秒deadline与panic保持不确定。命令、退出码、日志SHA、源码逐阶段前后校验见 [validation-summary.json](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/validation-summary.json)。Linux通过固定离线Docker构建；最终ELF SHA：`f1d3995297fc86011490512a3e0e8b24ba6762ef2b580da42218f927b926ec63`。

8个选定文件格式检查、所选源差异检查通过。provider源码/公共缓存契约未改，既有provider缓存过滤在Windows17/17通过（184过滤，含本地HTTP mock，非供应商）；Contracts独立测试未在本轮重跑。以上不是全工作区CI或真实长任务质量保证。

保留的初始失败包括：私有Runtime测试的必填字段构造错误、并行spill导致的夹具目录顺序假设、交错查询移除旧游标locator后的过严一步成功断言。纠正fixture后再验证，未通过忽略真正失败或放宽未知/完整性条件消除红例。

## 当前结构怎样影响缓存

当前已有 CurrentStateLast、EvidenceSplit、SHA绑定前缀、B0/B1、分域稳定routing key、明确能力配置和维护explicit-only零断点。它们是旧实现，不能计作本轮新缓存功能。

对TB150全部34份真实HTTP正文逐份核SHA后，发现：reported input379,992、cached input6,912，比例1.819%；同任务30次followup均报告cached=0。30/30相邻请求的首次完整输入对象差异在协议前面的 `input[2].content`；30/30保留protocol均严格追加，34份tools数组一致。实际请求均未发送cache key/options/breakpoint扩展。这说明布局和能力配置有明确优化空间，尚不能证明未命中的唯一原因。

重排相同对象、保留所有字节的离线结构测量中，TB150修复两臂canonical JSON公共前缀均值约3,841→26,287字节。旧版Context字符串本身常在尾部追加，其原公共前缀约18,076字节，不能把“仅两条完整消息相同”说成所有token前缀都只剩这部分。JSON前缀既不是供应端token前缀，也不是已命中或已降费证据；本轮没有发送重排后的请求。[逐请求缓存审查](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/cache-audit/review.md)、[结构数据](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/cache-audit/wire-prefix-audit.json)。

KV由供应端管理，复用要求整个已渲染前缀匹配，包括tools与相关设置。官方机制还区分读、写及TTL费用，因此只优化命中百分比不足以判断成本。[OpenAI官方Prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching)。本地站是否完整保留这些字段、底层缓存/路由和真实收费均需独立验证，不能由模型别名或HTTP接受推断。

## 可实施的缓存方案与顺序

完整设计见 [TB151缓存设计](TB151_CACHE_DESIGN_20261023.md)。方案是分层控制必要输入的前缀复用，而非冻结Context或缓存工具授权：

```mermaid
flowchart LR
    A[稳定规则 / 当前真实工具面] --> B[可追加的保留历史协议]
    B --> C[本轮 Context / foreground / misses / refs]
    C --> D[最新任务 / 进度 / 能力状态]
```

1. 先做类型化、显式opt-in的protocol-first布局，保持消息角色/内容/协议内部顺序、工具对、required覆盖与ACK；最新状态仍在尾部。现有默认暂不改变，新布局不是本轮已部署功能。
2. 最终pack之后统一生成并校验多边界，绑定实际消息、tools与profile，适配真实wire展开；无效索引或已丢正文不能产生额外写入。压缩、GC、文件变化、恢复和六个opaque carrier边界均允许正常重置epoch，不为缓存保留陈旧数据。
3. 按端点拆开routing、explicit断点、零写、TTL与计量能力；未知不自动启用，不自动预热、不填充无用文本、不延长无效epoch。一次性维护继续零写策略。
4. 贯通普通输入、cache read、aggregate及per-TTL write、维护调用和未知用量。只在确认桶包含关系与价目后计算成本上下界；cache miss不是write，unknown预留不退款。cache key与命中不成为PASS或执行授权。
5. 先通过长混合序列的取消/恢复、能力撤销、版本变化、冷读取、partial摘要及原始指令/验收oracle，再在确认端点能力后执行隔离交替缓存实验。当前本地站的explicit支持和实际收费仍未知，因此本轮没有新付费缓存试验，也没有稳定缓存降费结论。

## 尚需独立收敛的长程设计项

- **追加要求的长期保留**：现有完整TaskDirective只保留最近一次，较早普通UserMessage可按年龄退出。应设计有明确修改/替代语义的原始指令历史和可检索约束投影，避免把所有用户文本无界pin住；这是静态设计风险，尚非本轮已复现Native业务失败。
- **维护预算贯通**：Dynamic工厂的调用数/token/backoff目前未完整逐次执行，不能把“有预算配置”当成已控制压缩成本。需要沿既有Runtime operation lane落实预算与usage，而非额外调度器。
- **admit/derive额度**：默认每用户turn各8次，长单提示自主任务可能耗尽；它是现有有界策略，不能未经任务语义设计直接每模型轮重置。fetch和transient foreground仍可用。
- **真实文件IO失败公平性**：本轮修复目录类型错误；真正文件oracle持续失败时仍可能独占8项优先额度，需要独立复现、优先级和backoff策略。
- **长期业务质量**：本轮免费证明对应阻碍被修复，未证明所有长程LLM任务成功。后续任务需跨协议checkpoint、冷恢复、外部文件变化和多次操作者约束，独立验证最终产物与effect次数。

## 覆盖与证据边界

缓存审查完整读取34份wire/usage与30对相邻请求；完整读取改动相关的复验/冷扫描/摘要函数及直接调用、回归。各子报告明确其完整函数/文件与局部检索范围；没有声称全仓安全审计。五个已复现问题、上述静态设计项、已执行免费检查、待实现缓存架构和未来付费实验分别陈述。

TB147/TB148/TB149/TB150共13,005份旧封存逐文件长度/SHA保持，历史4个unknown及输入256,933/输出98,304预留不变。[历史封存核验](../../experiment-evidence/tb151-long-horizon-cache-review-20261023/historical-seals-verified.json)。本轮无供应商推理、候选手工修补、发布或自动付费后继。
