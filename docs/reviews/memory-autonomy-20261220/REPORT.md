# 长期记忆自主维护候选

## 产品判断

长期记忆的核心不是把聊天记录无限堆进数据库，而是让模型能够提出一条可复用经验，同时让环境保留它的来源、适用条件、反例、版本和撤回链。

当前产品的持久层仍然是项目范围内的有界目录。项目记忆使用受约束的 catalog 和关联证据文件，记录项目身份、任务身份、note revision、来源路径、证据回执和 source freshness。这个形态已经支持分页、冷恢复、来源变化、前代保留和撤回。它具备数据库式记忆层需要的关键语义，底层以后可以替换成 SQLite 或嵌入式 KV，暂时没有必要为了形式先换存储。

模型可以影响记忆的候选状态，最终持久化仍由 Runtime 和 Core 控制。

- `task.notes` 保存任务内的候选判断或失败经验。
- `project.memory` 只接受带精确 revision 和项目授权的发布、修订或撤回。
- source-bound 记录在来源变化、丢失或证据损坏后会降级，搜索结果不会继续伪装成当前有效经验。
- 旧版本和前代记录保留独立关系，模型不能通过普通文本生成调用伪造发布回执。

## 本阶段实现

新增默认关闭的 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 实验开关。

在当前回合已经出现验证结果，并且任务具有检查过的来源或先前写入事实时，Runtime 可以为模型提供一次有界的长期记忆机会。该机会包含一个低权重的 source-linked `memory_opportunity` 状态卡，带有验证调用、当前来源路径和 revision、任务笔记证据提示，但不提供模型结论。Runtime 同时为 `capability.manage`、`task.notes` 和 `project.memory` 预留一次工具选择机会。它不会自动创建笔记，也不会自动发布项目经验。

当开关关闭时，默认组合和历史请求体保持不变。开启时同时打开项目记忆发现和交付回执观察，使模型可以自行决定是否保留经验。项目发布、修订和撤回依旧需要 Core 授权、准确 revision、证据来源和提交回执。

## 失效第一页的续接补强

WorkBuddy 试跑暴露了一个长任务边界。模型已经查询过项目记忆，但第一页的记录全部因为来源变化失效，同时结果仍有下一页。原来的模型输入没有把这个导航事实再次带回首包，模型可能把第一页误当成搜索终点。

Runtime 现在只在以下事实同时成立时追加一个有界的 `project_memory_continuation` 用户状态卡。结果必须来自成功的 `project.memory` 搜索，页面必须是 advisory、已截断、可用记录为零，并且存在宿主生成的下一次调用参数。卡片只包含当前页没有可用匹配、失效数量、匹配数量、下一次调用参数和每页都要重新检查来源状态。它没有记忆正文，也没有要求模型必须翻页。模型仍然决定是否继续查询，下一页仍由项目记忆工具重复来源新鲜度和适用性检查。

这项补强接在 Runtime 的最终模型输入组装路径中，未改变关闭记忆自主维护时的默认请求体。新增单元测试覆盖有界卡片和有可用命中时不追加卡片的控制路径。

## 已执行核验

- `agent-runtime` revalidation 定向测试 25/25 通过。
- 现有项目记忆和跨会话回归 11 通过，2 个既有 crash child 测试保持 ignored。
- checkpoint 崩溃窗口 `crash_resume` 5/5 通过。
- Windows workspace clippy 通过。
- Ubuntu workspace clippy 通过。
- Windows 与 Ubuntu formatter 通过。
- `python -B scripts/doc_consistency.py` 通过。
- `agent-runtime` 全量回归在本次补强后为 917 通过、0 失败、2 ignored，项目记忆续接单元测试为 3 通过。
- Ubuntu `agent-runtime` 全量回归为 919 通过、0 失败、2 ignored。
- Ubuntu live harness 的离线 fixture 预检真实执行 1 个 `project_memory_live::bounded_live_project_memory_arm`，结果通过并写出目标记忆和四条失效记录。

这些新增核验都是本地或 fixture 证据，没有产生新的供应商请求，也不能替代真实模型的经验采用率对照。

## 仍未证明的部分

这一阶段已完成第一组真实 DeepSeek 1214 autonomy/off 对照，但尚未证明真实模型会主动保存经验、复用经验或在反例出现时主动撤回经验。第一组只覆盖自由调查，质量两边都通过，候选 arm 没有实际查询或发布记忆，关闭 arm 有 3 行 usage 细节不完整，因此还没有完整的长期质量或成本结论。

下一组评测应保持同一模型、同一决策预算和同一开放任务，至少包含三种情况。详细的来源、回执、缓存和消耗口径见 [PROTOCOL.md](PROTOCOL.md)。

1. 模型自由调查并自行决定是否留下带来源的经验。
2. 改写用户问题，在调查中途提供能触发复用的线索，观察模型是否找到并使用旧经验。
3. 反转原经验的关键条件，观察模型是否主动降级或撤回，而旧条件仍成立时是否坚持原经验。

评测要分别记录最终交付质量、经验实际写入或撤回、重复取证、上下文输入、缓存读取、请求数和供应商实际用量。工具入口出现不能算作模型采用，发布回执存在也不能替代下一任务中的正确复用。

## 真实第一轮结果

已完成一组真实 DeepSeek 1214 autonomy arm 和一组关闭 arm。两组使用同一任务 fixture、同一隐藏裁判、同一决策上限 20 和同一 Magpie loopback 路由。候选 arm 的记忆入口出现在 8 个实际模型回合中，模型没有查询 `project.memory`，没有留下 project publication，也没有在最终答复中声明采用记忆。两组隐藏裁判都通过。

完整的脱敏汇总保存在 [ACTUAL_RESULTS.json](ACTUAL_RESULTS.json)。关键结果如下。

| 指标 | autonomy | off |
|---|---:|---:|
| 隐藏裁判 | pass | pass |
| 模型决策 | 8 | 12 |
| 输入 tokens | 83,886 | 85,914 |
| 缓存读取 | 35,072 | 44,288 |
| 输出 tokens | 5,019 | 2,840 |
| 已知 usage 行 | 8 | 9 |
| 未完整 usage 行 | 0 | 3 |
| 已知估价 | $0.010438716 | $0.008080764 |
| project.memory 查询 | 0 | 0 |
| project memory 写入 | 0 | 0 |

这个样本证明了两个事实。Runtime 可以在真实请求中提供记忆相关入口，模型仍然可能完全不使用它。候选 arm 的决策轮数更少，但已知估价更高，关闭 arm 还有 3 行 usage 细节不完整，因此不能把这组结果解释成降本或质量提升。下一轮要把“模型为什么没有保存”作为行为结果记录下来，并增加真正跨回合的复用和反转题。

## OpenCode Go 与 WorkBuddy 路由试跑

在相同的三回合 autonomy 任务上又试了两个 Magpie 路由。脱敏汇总见 [ROUTE_RESULTS.json](ROUTE_RESULTS.json)。

这两个路由试跑使用了 source-linked 记忆卡版本的当前 binary，因此它们也是该候选卡的第一轮真实观测。

| 路由 | 请求 | input | cached | output | usage | memory search | hidden judge | 已知估价 |
|---|---:|---:|---:|---:|---:|---:|---|---:|
| PinAI 1214 | 19 | 175,027 | 81,792 | 4,981 | 15/17 | 0 | pass | $0.017219226 |
| OpenCode Go | 14 | 116,048 | 51,200 | 3,280 | 14/14 | 0 | pass | $0.0118488 |
| WorkBuddy | 14 | 157,263 | 64,512 | 12,096 | 14/14 | 1 | pass | $0.021363786 |

WorkBuddy 实际查询过一次项目记忆，但得到的页面全部是 `source_changed` 的旧记录，没有继续翻页找到当前有效经验，最终也没有采用记忆。OpenCode Go 没有查询项目记忆。三条路由的 Magpie 展示名都是 V4.1 Flash，只有 PinAI 路由名明确带 `1214`，所以 OpenCode Go 和 WorkBuddy 不能仅凭展示名认定是 1214。

OpenCode Go 的 provider billing source 明确为 `go`。WorkBuddy 没有返回可归因的 provider billing source，当前费用只保留本地 usage 估价。以上三路由都通过同一个隐藏裁判，不能把单次路由差异解释成质量或成本优势。

另外尝试了 `pinai/gpt-6.3-astra`。PinAI 的模型列表明确列出 GPT-6.3 Astra，Magpie 为它提供 chat、responses 和 anthropic 三种 API。最小 Responses 探针已返回 HTTP 200，完整 Runtime 请求仍在模型输出前收到 HTTP 404，usage 为 unknown，未产生模型决策，也没有重发。这个结果把协议选择和完整 gateway 映射分开了，不能把 404 归因于模型质量。

## 连续三回合结果

脱敏汇总见 [SEQUENCE_RESULTS.json](SEQUENCE_RESULTS.json)。

随后又完成了 autonomy arm 的连续三回合序列，顺序是自由调查、中途线索和条件反转。三回合全部 settled，隐藏裁判通过。19 个模型决策都带有记忆 schema，实际查询、发布、修订、撤回和最终采用仍然为零。完整 usage 行 15，另有 2 行不完整，已知估价 0.017219226 美元。

关闭 arm 的同序列遇到供应商 429。第一次关闭序列执行到第三回合前后，13 行 usage 完整、1 行 unknown，隐藏裁判仍通过。第二次独立重跑在首个模型请求前被 429 拒绝，未发生可归因的模型调用。两次未知请求都保留，Runtime 没有自动重放。

这组结果不能给出 autonomy 与 off 的三回合质量或费用因果比较。它能确认 autonomy arm 的连续任务行为和入口曝光已经真实发生，也能确认模型在三回合内没有主动维护项目记忆。关闭组的供应商速率限制成为当前阻塞，后续需要新的服务窗口后再补完整对照。

需要注意，真实三回合请求发生在 source-linked 记忆卡接入之前，实际验证的是上一版通用 memory opportunity。当前候选卡已经通过编译、clippy 和 Runtime 全量回归，尚未获得新的真实模型采用率数据。

## OpenAI GPT-6.3 Astra Responses 配对

在完成直连模型白名单补充后，又用 OpenAI 直连的 `gpt-6.3-astra` 做了一组新的 autonomy/off 配对。两臂使用同一个 fixture、同一个隐藏裁判、同一个 Responses 协议和同一个请求上限。完整脱敏结果见 [OPENAI_GPT63_RESULTS.json](OPENAI_GPT63_RESULTS.json)。

| 指标 | autonomy | off |
|---|---:|---:|
| 隐藏裁判 | pass | pass |
| 模型决策 | 8 | 10 |
| 完整 usage 行 | 6/7 | 9/10 |
| 已知输入 tokens | 34,594 | 54,608 |
| 已知缓存读取 | 9,742 | 16,368 |
| 已知输出 tokens | 1,283 | 1,515 |
| project.memory 查询 | 0 | 0 |
| project memory 写入 | 0 | 0 |

两臂的最后一个尝试都收到了 HTTP 200 后缺少完整 usage，因而各自保留一行 `budget_unknown`。Runtime 和 relay 都没有自动重发。质量可以确认两边都通过隐藏裁判，成本和缓存的因果比较暂缓。更重要的行为结果是，模型看到了 autonomy arm 的 8 个记忆 schema 回合，但仍然没有查询、写入或采用项目记忆。这个样本证明了 Responses 直连路径可运行，也说明当前记忆入口仍不足以让模型自然维护经验。

## Magpie GPT-6.3 Astra Responses 配对

在用户修正代理后，Magpie 当前可用路由确定为 `pinaic/gpt-6.3-astra`。之前的 `pinai` 路由名已被 gateway 明确拒绝，改用 `pinaic` 后最小探针和完整 Runtime 都通过。完整脱敏结果见 [MAGPIE_GPT63_RESULTS.json](MAGPIE_GPT63_RESULTS.json)。

| 指标 | autonomy | off |
|---|---:|---:|
| 隐藏裁判 | pass | pass |
| 模型决策 | 11 | 11 |
| 完整 usage 行 | 11/11 | 11/11 |
| 输入 tokens | 71,279 | 63,898 |
| 缓存读取 | 16,640 | 13,312 |
| 输出 tokens | 2,059 | 1,780 |
| `project.memory` 查询 | 1 | 0 |
| 发现的状态 | `source_changed` | 无 |
| 记忆写入 | 0 | 0 |

这组结果首次证明了模型在 Magpie GPT-6.3 Astra 路由上会主动发现项目记忆入口。autonomy arm 自己搜索了一次，并识别出旧记录的来源已经变化。当前页面没有下一游标，所以没有触发续接卡。模型最终没有把经验写入任务笔记或项目记忆，说明发现能力已经出现，经验保存和复用仍需要下一步的低频候选设计。两臂 usage 都完整，缓存和 token 结果可以直接比较。供应商费用继续按 Magpie 的 route 账目单独记录，不从 token 估算替代实际账单。

## 低频记忆候选

根据这组结果，Runtime 的长期记忆机会已经收紧为有复用价值的边界。只有以下信号至少出现一个时，模型才会收到 `memory_opportunity` 状态卡。

- 同一验证配方在本回合重复出现
- 验证身份发生变化，说明旧验证不能直接复用
- 两个或更多已核验来源共同支持当前判断

卡片会携带压缩后的 `reuse_signal`，只保留触发原因、核验来源数和验证次数。来源变化和重复验证由触发原因表达。卡片仍然不生成经验文本，也不代替模型选择 `task.notes` 或 `project.memory`。没有这些信号时，Runtime 不额外消耗一段记忆提示上下文。

本地回归新增 5 个信号单元测试。Windows Runtime 全量回归为 918 通过、2 ignored，Ubuntu 为 920 通过、2 ignored，Windows 和 Ubuntu clippy 均通过，Ubuntu live fixture 1/1 通过。这个修订尚未做新的付费模型复测，下一次 Magpie 配对应重点观察模型是否会在 `reuse_signal` 出现后留下任务笔记，并在来源变化时主动放弃旧经验。

## 低频候选的第一次真实复跑

脱敏结果见 [MAGPIE_GPT63_REUSE_SIGNAL_RESULTS.json](MAGPIE_GPT63_REUSE_SIGNAL_RESULTS.json)。同一 Magpie 路由、同一 fixture、同一隐藏裁判和同一决策上限下，新的 autonomy/off 配对都通过隐藏裁判，usage 也全部完整。

| 指标 | autonomy | off |
|---|---:|---:|
| 模型决策 | 12 | 10 |
| 输入 tokens | 78,875 | 55,383 |
| 缓存读取 | 10,880 | 11,648 |
| 输出 tokens | 2,056 | 1,663 |
| `project.memory` 查询 | 1 | 0 |
| 记忆写入 | 0 | 0 |
| 完整 usage 行 | 12/12 | 10/10 |

模型仍然能自主发现一条 `source_changed` 记录，但没有留下任务笔记或发布项目经验。这个样本里 autonomy 输入高于 off，缓存读取略低，质量保持相同。它证明低频候选已经接线，却没有证明它提高了交付质量或降低了实际消耗。因此该候选继续保持实验开关，本次先压缩 `reuse_signal` 的 wire 形状，再进行下一次配对。

## 项目记忆 schema 延迟加载的负结果

随后尝试把 `project.memory` 从 autonomy 机会的 MustSurface 列表中移除，只保留 `capability.manage` 和 `task.notes`。两臂隐藏裁判仍通过，但 autonomy 输入升到 86,383 tokens，决策增加到 13 次，模型重复验证后仍未保存经验。完整脱敏结果见 [MAGPIE_GPT63_SCHEMA_LAZY_NEGATIVE.json](MAGPIE_GPT63_SCHEMA_LAZY_NEGATIVE.json)。这个方向已经撤回，项目记忆 schema 继续在有效记忆机会出现时直接可用。下一步保留低频信号，优先压缩状态卡文本本身。

## 压缩状态卡的复跑

随后把 `reuse_signal` 压缩成触发原因、来源数量和验证次数三个字段。完整结果见 [MAGPIE_GPT63_COMPACT_SIGNAL_RESULTS.json](MAGPIE_GPT63_COMPACT_SIGNAL_RESULTS.json)。两臂都通过隐藏裁判，autonomy 输入从上一轮的 78,875 降到 76,310，缓存读取从 10,880 升到 19,072。这个样本里模型没有再主动查询项目记忆，也没有写入经验。结果说明压缩确实减少了输入，但可能降低了模型对记忆入口的注意。候选继续保持实验状态，暂不默认启用。
