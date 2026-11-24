# TB152：适配当前 Runtime / Context 的缓存架构

日期：2026-10-23。状态：设计与离线参考算法验证完成；生产接线、默认启用和供应商降费尚未完成。本轮按用户“继续执行，设计一套适配当前仓库的缓存架构”收口，保留 TB151 已修复的长程可靠性边界。

推荐采用 **类型化协议前置、滚动旧断点、稳定边界、最终渲染绑定、经济准入与计量止损**。应用只管理复用建议和有界元数据，KV 仍由供应商管理。Context 按当前任务和投影成本选材，最终装箱、证据完整性、Core 权限和 Runtime 编排继续优先。

本设计细化并修正 [TB151 缓存初步方案](TB151_CACHE_DESIGN_20261023.md) 的两个不足：仅静态末端与最新协议末端两个断点不足以在 explicit-only 模式查找上一轮的协议缓存；近期 opaque carrier 淘汰会改写历史，不能把所有“当前仍存在的协议”都当作稳定追加区。旧报告和冻结证据保持原样。

## 1. 当前实现与问题依据

工作树：`main` / `50bccd2086bb7a6cce6adb7638635bb74440f027`，共享脏树。生产基线 731 文件，清单 SHA-256 `947957ed8e835988a6bb9f0c492a5699dd69a2001b0108362f61fb5cae908ab9`。本轮生产源改动为 0。

| 当前位置 | 已存在的行为 | 对设计的约束 |
|---|---|---|
| `crates/agent-contracts/src/model.rs`：`PromptLayout` / `ModelInput::into_messages` | 枚举/旧反序列化默认 `Legacy`；Runtime 与 Compose 显式默认 `CurrentStateLast`，Context 在协议之前 | 新增 opt-in 布局，不能误称当前默认已是 protocol-first |
| 同文件：`TurnFrame::push_model_response` | 最多六个 live carrier，并受字节限额约束；较老 opaque state 被省略 | 新写入应避开即将改写的部分，不能加大保留量换命中 |
| 同文件：`turn_frame_wire_messages` | checkpoint 计数与回执 note 插在初始 directive 后 | 变化的 note 会使后面的相同历史前缀失效；新布局应把它作为类型化动态观察移动 |
| `crates/agent-runtime/src/budget.rs`：`retained_turn_exchanges` | 六个 exchange 为基础，send-only headroom 可额外保留完整 exchange | 不能假设永远只有六轮，也不能假设长程历史一直追加 |
| `crates/agent-runtime/src/actor/model.rs` | 最终装箱、正文投影、required coverage、ACK 与重装箱后生成请求 | 复用候选必须使用最终实际保留的投影 |
| `crates/agent-contracts/src/model_cache.rs` | 旧单前缀 hint 仅接受 System/User，无 tool call/result | 需要类型化协议边界后继契约；裸索引不能代替证明 |
| `crates/provider-openai/src/lib.rs` | codec、工具 schema、response-state 展开决定实际 wire；添加 marker 时才把 string 包成 block；构建后另加 reasoning/service tier | 统一 block 形状，并在所有影响渲染的设置应用后绑定 |
| `crates/provider-openai/src/prompt_cache.rs` / `diagnostics.rs` | `ProviderDefault` / `ResponsesExplicit` 能力门；aggregate read/write/miss 诊断 | 拆分能力，补 per-TTL 与计量完整性；不从兼容 URL/模型别名推断支持 |

完整读取本轮三个 Python 参考文件和短缓存契约/能力文件；针对上表的大型生产文件读取相关函数、直接调用路径与既有测试位置。这里是定向设计审查，未完整审阅全仓 Rust 源码，未执行本轮 Rust/CI 或真实长程任务。文件哈希核对不等于源码全审。

## 2. 分层与权威

```mermaid
flowchart TD
    A[Runtime 与 Core 的当前任务和执行事实] --> B[Context 选材与既有正文复用]
    B --> C[最终装箱与类型化层边界]
    C --> D[Provider 完整渲染与稳定 block 形状]
    D --> E[纯缓存规划器：旧锚点 / 稳定边界 / 成本门]
    E --> F[校验断点并冻结本逻辑请求的 wire]
    F --> G[既有传输与重试]
    G --> H[已核实计量反馈]
    H --> E
```

三类复用各有职责：

1. **已有正文/证据复用**：沿用 Runtime 的版本、范围、完整性、来源和请求内正文投影，减少实际重复输入。显式工具执行仍受当前 Core 授权和 freshness 规则约束；缓存历史结果不等于再次执行工具。
2. **本地前缀元数据**：保存 hash、合法终点、有效期、布局/profile 身份和少量统计。规划器不持有另一份提示正文，不替代 ContextEngine，不维护第二套 Task/Checkpoint。
3. **远端 KV**：由供应商按真实前缀和能力处理。应用继续发送完整必要输入，不把应用中的内容 hash 当作可以随机访问、拼接或恢复的 KV。

首版不引入语义答案缓存或跨任务响应复用。工具 schema 的确定性渲染可沿用已有路径；只有 CPU profiling 证明有收益后，再考虑按精确 schema/profile digest 做有字节上限的本地渲染 memo。它不是本次供应商降本方案的前置项。

## 3. 输入布局与稳定边界

新增 opt-in `ProtocolBeforeContext`，保留旧默认及反序列化兼容。请求的逻辑顺序：

```text
静态 policy / 当前适用的静态规则
初始用户 directive + 当前实际保留的合法协议历史
动态 checkpoint 观察 + Context / foreground / required misses / 外置引用
当前 catalog / Focus / TaskProgress / 权限和失败反馈
```

工具定义是请求独立字段，由供应商实际渲染决定其前缀影响；工具内容、顺序和 profile 全部参与 seal。动态选材不固定 epoch、不因缓存收益排序、不保留已经失效的能力。外部正文保持原 role 与可信度，不提升为 system。

checkpoint note 应在新布局中保持完整文字、role、回执和作用，仅移动到类型化动态观察层。实现时拆出显式投影接口，禁止通过识别 `checkpoint` / `tool_catalog` 字符串猜层。旧布局仍按原规则渲染。

**稳定边界**是当前最终输入中可供新写入的最大完整前缀：

- 初始 directive 与已稳定的公开历史可以进入；所有已有完整 call/result 组保持原有顺序、ID、参数和正文。
- 新写入优先停在最早的、已知会被有界 opaque 保留策略改写的 carrier 之前。无法证明稳定时缩短，不删除或改写当前仍必需的 carrier。
- 近期 carrier 超限、turn tail 滑动、checkpoint、正文投影/schema/profile 更新和冷恢复都是合法失效原因。选择器依据最终 prefix seal 自然丢弃不匹配锚点。
- 完整工具组末端、合法的内容 block 才可承载断点；不能在并行 tool call/result 组中间切开，不能越界移动到动态 Context。
- 若 tail 每轮滑动，能够复用的可能只有静态部分。继续按任务和输入预算压缩；不延迟 GC，不扩窗口，不填充文本满足缓存门槛。

内容守恒检查须比较角色、正文、schema、call/result、opaque state、checkpoint 事实与来源完整性；仅允许已声明层重排。顺序变化仍可能影响模型行为，内容守恒本身不证明质量等价。

## 4. 滚动锚点算法

显式模式每次请求最多选择三类终点，重合则合并：

| 锚点 | 作用 | 限制 |
|---|---|---|
| B0：适用的静态末端 | 协议前缀失效时的短回退 | 达到真实 token 门槛且值得读取/写入 |
| Bprev：当前仍匹配的最长旧终点 | 让当前 explicit-only 请求找到此前写过的较长前缀 | 必须再次标记，seal/期限/组边界仍有效 |
| Bnew：稳定边界内值得扩展的新终点 | 保存新追加的稳定部分 | 通过经济准入、单请求及任务写入上限 |

Bprev 是关键。假设上轮写到第 8 个 item，本轮长到第 10 个：只标记 2 与 10 时，即使前 8 个相同，explicit-only 查找也未必能找到旧的第 8 个终点。应标记 `2, 8, 10`，下一轮按实际匹配关系滚动。不能把 Bprev 称为“只读标记”：任何显式标记在未命中时都可能产生写入费用。

参考规划器每个活动 task/lane 仅保留最多 8 个不含正文的候选锚点、两组各 32 个结构存活样本、8 个成本记录和 64 个近期逻辑请求 ID。过期、不匹配的先淘汰；剩余按有界新近顺序保留。它避免保存完整历史请求做 LCS，也不建立复杂全局 LFU。首版规划一次扫描当前渲染输入计算递增 SHA-256，时间 O(当前输入字节)，持久元数据 O(1)。参考脚本为离线诊断保留所有 item 的临时 digest；生产实现可以只保留候选终点及已知旧终点的临时摘要。

生产缓存控制器随现有 Task/Runtime 生命周期回收；provider 共享实例不得出现无界 Task→缓存状态表。冷恢复清空推测的 residency/存活样本，但恢复任务级写入上限消耗和已暂停标记；这是附属成本记录，不是任务真相或 KV 恢复凭据，不能因重启重置付费额度。

## 5. 三层绑定与冻结请求

**公共逻辑证明**绑定最终消息、完整组终点、布局/投影版本和最终 tools。旧 `PromptReuseBoundary` 保持兼容，后继契约由 contracts 集中收口，不能让公开裸 `cache_breakpoints` 绕过新模式校验。

**供应商渲染 seal**绑定 endpoint/account isolation、model/protocol、codec/renderer 版本、真实 tools/strict/schema 与相关 settings，包括 reasoning、verbosity、output format、context management；service tier 也保守纳入 profile 身份。所有这些字段应用完以后才规划、校验和冻结 advice。相同文字但不同 role、工具或设置不能复用同一证明。

对已确认支持文本 block 的显式 profile，统一把可支持的文本 message/output 规范成稳定 block 形状，再移动 marker。当前“仅加 marker 时 string→block”的形状变化不能成为跨轮 seal 的伪失效原因。assistant/opaque/多模态形状不随意重写；生产有专门语义与端点验收。缓存中性摘要仅排除由适配器生成、具有正式语义的 marker 元数据，不递归删除用户 JSON 中同名字段，不用字符串清理正文。

**实际 wire SHA**则覆盖最终完整请求字节，包括 markers、TTL、options 和所有非前缀字段；用于诊断、exact-body accounting 和重试一致性。它与缓存中性 seal 用途不同。

建议在 `ModelTransport` 增加默认 no-op 的可选纯准备能力，具体类型名由实现切片收口：最终公共请求进入适配器准备步骤，得到完整的临时渲染结果、候选映射及 sealed advice，再沿既有 complete/stream 路径发送。默认实现、mock 和替代 provider 不必实现新缓存能力。准备步骤无网络、无工具执行、不取得 Context 存储访问权。RuntimeActor 仍是唯一调度者，适配器只执行请求投影和传输。

把 advice 固定在**逻辑模型请求**上，置于传输重试循环之外。重试复用相同 wire 和标记；同一逻辑完成不能重复训练。取消/异常依既有 operation generation、usage 和恢复围栏处理，不把“取消请求”视为费用或清理完成。参考实现只演示冻结 advice/完成去重接口，未运行真实传输重试。

无效 advice 只丢弃优化元数据，保留合法业务请求。在确认 explicit-only 的 profile 上用零断点形状停止读写；未知/旧 provider 保持现有行为。真实权限、内容或输入预算失败仍按原规则拒绝，不能用缓存降级绕过。

## 6. 经济准入与失效止损

先独立确认能力，再讨论收益。profile 至少区分 routing key、implicit/explicit、零断点语义、合法 block、最小 token 数、最大断点数、TTL、read/write/per-TTL 计量与价格身份。规则和价目须注明核验时间；不能因本地 relay 名称为 OpenAI-compatible 或模型叫 `gpt-6.1-sol` 就启用。

依据本轮核验的 [OpenAI 官方 Prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching)，当前该类模型 exact rendered prefix 才可复用，explicit-only 查找当前存在的显式边界，每请求最多四次写入；零断点 explicit 模式不读写缓存。文档情景为 30m 写价 1.25×、12h 写价 2.5×、Sol 读价 0.05×普通输入。写价是总倍率，不是额外叠加。这些不是本地中转站的能力或账单证明。

首版只做确认支持的短 TTL。定义普通输入单价为 1，写入倍率 w，读取倍率 r；新稳定区增量为 Δ。结构在下一次需要输入时仍存活的估计下界为 q，供应商可读取的估计下界为 h。仅当以下单步条件成立时写入增长部分：

`q × h × (1 − r) > (w − 1) + margin`

Δ 乘在两边抵消，但实际准入仍受 Δ 的写入上限约束。参考配置 margin=0.10；q 从最多 32 个历史相邻请求的前缀匹配结果取 Wilson lower（z=1.645）。这只是保守启发式：长任务样本相关、分布会变化，不能称为统计保证。h 必须由确认 profile/真实读写反馈提供，不能把本地结构匹配率当远端 hit rate。参考回放的 h=1 是明示的理想情景假设。

没有历史时，可在**原本就要发的最多两个主模型请求**上使用有额度的 bootstrap，不产生预热请求。已知终态、一次性维护 lane、即将 reset 或无复用增长时，不购买新增长写入。默认不按“任务看起来很长”开启 12h：其额外成本至少需要多次有效读取才能回收；混合 TTL 另立切片。

对已有锚点，当前读取本身的期望门为 `h × (w − r) > w − 1`。即使不允许新增长，仍可在该条件成立时保留有用的旧终点；不把它误当免费只读。

反馈控制器有三道边界：

1. 单请求最坏写入单位/金额上限与任务累计额外写价额度。按最远已发断点估算全未命中写入，而不是仅 Bnew−Bprev；可用额度不足则去掉可选标记，继续原任务。现有 token/输出/重试预算仍全量计算。
2. 连续三次**已确认写入且没有读取**，或完整的 8 次计量窗口实际加权输入超过其无缓存等价成本的 102%，暂停该任务后续可选显式缓存。该阈值是可配置起点，不是全局最优声明。暂停后不自动发探针，不改变业务请求数量。
3. 已带写入标记但计量缺失、不一致、profile 不可比时，也暂停；不把 unknown 记成零费用，不提升新锚点为“已确认 offered”。未知/冲突账目保留原始数据与最坏预留，后续成功不能退款之前 unknown。

参考算法执行第 2、3 项与单请求单位上限；任务累计货币额度、durable 成本记录和 per-TTL 生产账本属于后续接线验收。跨任务默认隔离；共享静态前缀可由供应商自然复用，但应用不为提高命中主动放宽账户/工作区/租户边界。

成本账本应保留互斥且守恒的 `ordinary/read/write_30m/write_12h`，只有供应商明确语义后才要求 `input = sum(buckets)`。cache miss 不是额外收费桶。混合 TTL 要按重叠区的真实最长寿命计价，不能重复累加整前缀；仅 aggregate write 时只能在确认价目范围内给区间。缺少写量/价格时报告 unknown，不输出假精确金额。

## 7. 离线验证与结果

可执行实现：[reference_planner.py](../../experiment-evidence/tb152-cache-architecture-20261023/reference_planner.py)、[回放程序](../../experiment-evidence/tb152-cache-architecture-20261023/replay_architecture.py)、[29 项回归](../../experiment-evidence/tb152-cache-architecture-20261023/test_reference_planner.py)。没有被 Rust 生产路径导入，也没有网络调用。

回放读取 TB150 封存的 34 个真实旧请求，逐一核对 ledger 中的 request SHA，并复核所读原件 SHA。旧 reported input=379,992、output=3,497、cached=6,912；不是本轮的调用或收费。利用该固定 fixture 的已知 prompt/catalog 边界做离线重排，验证内容/role/schema/protocol 守恒；这个 fixture 分类器不得移入生产。

**以下全部是情景模拟的加权输入工作量，无缓存=100。单位为规范化 payload 字节，不是 provider tokens 或金额。** 所有对照策略均使用相同稳定 block 形状；最小值 4096 字节单位、h=1、r=0.05、w=1.25、TTL=1800 秒均为明确假设，不是 tokenizer/relay 校准。没有证明本地代理实际的 KV 命中、账单或延迟改善。

| 输入序列 | 只标最新末端 | 滚动旧终点 | 加稳定边界 | 推荐 adaptive：再加准入/反馈 |
|---|---:|---:|---:|---:|
| TB150 修复臂旧请求，合计 16 个 | 99.37 | 36.55 | 36.55 | 36.55 |
| 合成 80 步持续追加 | 115.58 | 9.51 | 9.51 | 9.51 |
| 合成 80 步滑动窗口 | 83.63 | 80.69 | 80.69 | 67.32 |
| 合成 80 步六 carrier 淘汰 | 116.37 | 115.63 | 23.03 | 23.03 |
| 合成 80 步工具/profile 变化 | 124.56 | 124.56 | 124.56 | 100.06 |
| 合成 80 步每次远端驱逐 | 124.56 | 124.56 | 124.56 | 100.09 |
| 合成 80 步每次过期 | 124.56 | 124.56 | 124.56 | 100.09 |

上表四列全部使用拟议协议前置布局，分别隔离算法环节。旧布局/最新末端策略在相同规范化 TB150 修复臂情景中为 84.81；因此单独改为协议前置并写到最新末端反而为 99.37，不能把重排本身当收益证明。adaptive 在持续失效情景仍有有限 bootstrap/写入损失，未声称绝不增加成本。

完整结果：[replay-results.json](../../experiment-evidence/tb152-cache-architecture-20261023/replay-results.json)；精简统计：[replay-summary.json](../../experiment-evidence/tb152-cache-architecture-20261023/replay-summary.json)。同样的算法比较覆盖全部 34 个旧请求；表中仅提取修复臂以减少重复。

已执行命令：

```text
python -B -m unittest discover -s experiment-evidence/tb152-cache-architecture-20261023 -p test_reference_planner.py -v
wsl -d Ubuntu --cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype python3 -B -m unittest discover -s experiment-evidence/tb152-cache-architecture-20261023 -p test_reference_planner.py -v
python -B experiment-evidence/tb152-cache-architecture-20261023/replay_architecture.py
python -B scripts/doc_consistency.py
```

Windows、WSL/Linux 最终各 29/29；日志为 `planner-tests-verified-windows.log` / `planner-tests-verified-linux.log`。覆盖旧边界查找、能力/role/schema/任务隔离、过期、组完整性、未知与错误计量、失效止损、元数据有界、bootstrap 限额、opaque 稳定边界与 marker 形状守恒。此前 18/21/25/26 项阶段日志保留，最终结果以 29 项为准。文档与最终 SHA 检查记录在本轮证据目录中。

## 8. 生产落地顺序与验收门

| 切片 | 改动位置与接线 | 必须通过的验收 |
|---|---|---|
| A：最终投影契约与 opt-in 布局 | `agent-contracts` typed layers/完整协议边界；`agent-runtime::prompt` 与最终 pack；checkpoint 动态观察 | 旧布局字节/serde 兼容；新布局内容/角色/组守恒；同预算 required coverage/ACK；用户追加约束仍有效 |
| B：最终渲染 seal 与稳定形状 | `provider-openai` renderer/codec/settings 完成后准备；独立能力 profile；默认 no-op 的 transport 扩展 | 工具/role/profile 改变失效；opaque 展开、空消息与多工具映射；未知端点无新字段；无效 hint 可安全丢弃 |
| C：滚动规划与经济控制 | 有界 task/lane 元数据、稳定边界、写入上限/暂停状态；既有 Runtime 生命周期接线 | 80+ 步含 Context/schema/文件变更/opaque/GC/恢复的混合序列；不扩大历史或预算；同请求重试 wire 相同；取消/unknown 不退款 |
| D：计量与真实对照 | `WireResponseObservation`、provider usage 解析、既有 ledger/diagnostics | per-TTL 守恒或明确 unknown；冻结规则及价格；分开记录任务验收、总输入/输出、重复调用、缓存读写和费用 |

先完成 A/B 的内容与 wire 保护，再让 C 在 opt-in profile 生效；C 的写入准入依赖 D 中的可比计量，因此只报告 token read 的端点不能声称已启用完整成本控制。通过免费质量门后，沿用用户已有选择，以本地中转站 `gpt-6.1-sol` / `high` 做有界新任务对照；不借本轮离线设计启动新付费调用。

真实对照应同时报告相同内容布局下的缓存策略差异与布局变化的质量影响，避免把选材/输出不同混作 KV 因果。使用隔离的新身份、交替次序和固定准入预算；没有 cache 禁用对照能力时写明限制。读取费用、写入费用、普通输入、输出、重试/unknown 和业务结果分别核对。历史 TB150/TB151 原件不重跑、不修改。

首轮验收目标是任务质量不退化、必要上下文不缺失、缓存建议失效时仍可正常执行，以及已确认服务上的净输入成本下降。绝对命中率最大化不是约束目标：动态证据及时更新、长程任务完成和总成本更重要。长程约束保留、Dynamic 维护预算和真正 IO 公平性仍是 TB151 标明的独立后续项，本缓存设计没有把它们宣称为已解决。

## 9. 本轮交付状态

- 完成：仓库适配设计、参考规划器、双平台 29 项验证、34 旧请求只读回放、六类 80 步反例，以及文档/证据封存。
- 未完成：生产新布局/新缓存规划器、默认启用、端点支持验证、真实长任务质量与供应商账单降费。
- 生产 731 源文件、旧冻结证据、已有 unknown 与权威边界保持；无供应商推理调用、无提交或 tag。设计完成不替代功能完成。
