# TB156：追加要求保留、回执投影与稳定缓存边界

本轮完成普通聊天追加要求的任务级保留、显式管理、完整目录回执的无损投影，以及与这两项兼容的缓存边界修复。共享工作树保留；未暂存、提交或创建 tag。付费前后两个新 Task 均通过业务校验，但存在两笔 unknown，不能据已知输入下降宣称总费用下降。

## 故障与实现

原实现只可靠保存当前完整指令。早先追加要求依赖 Context 选材、压缩和回收；新的“继续”可以替换当前指令，而较早要求不再进入模型输入。将 Context 设为不返回历史后，同一个行为夹具在 TB155 原生产源码上丢失“Do not modify the existing test files.”；候选版在四次普通输入和冷恢复之后仍提供两个原始要求。原红结果及夹具保存在 [证据目录](../../experiment-evidence/tb156-user-requirements-projection-20261024/)。

1. **任务拥有原始用户来源。** [TaskDirectiveHistory](../../crates/agent-runtime/src/directive_history.rs) 复用已有 TaskDirective、封存输入 artifact 和 inline fallback，绑定 Task、input ID、UserSteering、Applied、字节数、摘要及预览。RuntimeActor 在原 ingest/maintain 操作槽中解析历史，成功后原子安装 current/history；取消或失败保留原来源。Checkpoint 和恢复继承 artifact run 的路径均已接线。
2. **普通聊天优先，显式管理可用。** RuntimeHandle 提供 `user_directions`、`replace_user_directions`、`forget_user_directions`；TUI 提供 `/requirements`、`/requirements replace <text>`、`/requirements forget <input-id>`。替换/撤销要求 idle、active Task、当前 directive revision 和 Core 审批。只可按准确 ID 撤销 prior；当前来源须显式替换。操作推进原 revision、清理旧完成修复依据，不创建第二套任务或授权权威。
3. **保留正文以 User 消息进入稳定前缀。** 每条 prior 是独立消息，追加来源保留已有消息边界；不把这些历史原文塞进 System Focus。ContextHints 只传覆盖元数据，SimpleContext 跳过已完整覆盖的同 Task 可选 UserMessage 副本，保留 pinned、prompt-required 和其他 Task 的既有规则。成本计入固定层及最终请求预算。
4. **完整 `fs.list` 用无损字典式表达。** [投影器](../../crates/agent-contracts/src/model_listing_projection.rs) 提取行公共前后缀，保留全部 middle 和重复次数。仅接受原生 producer opt-in、可信只读事实、无 artifact、完整成功清单、匹配资源版本及原始正文 SHA；16–2,000 行、1 KiB–256 KiB，且节省至少 256 字节和 32 估算 token 才采用。Unicode、重叠前后缀、相同行重数都有回归。部分、失败、裁剪、未知或版本不符的回执保留原文。
5. **同请求共享准确见证。** TurnFrame 从首次呈现就选择同一无损格式，后续消费不改写旧前缀。Context 只在本次真正保留了唯一原文/无损见证时发送准确引用，区分 `same_exact_receipt_in_this_request` 与 `same_lossless_receipt_in_this_request`；选材仍按投影后的成本。存储正文不变，不产生 FileBodyWindow、freshness 或授权。
6. **固定显式缓存基础断点。** 新历史来源最初导致 B0 从系统策略末尾移到新增 User 来源末尾，真实 compose 捕获测试复现了回归。[最终修复](../../crates/agent-contracts/src/model.rs) 将静态 fallback 固定在前导 System 消息末尾；新增 User 来源由扩展 evidence/protocol proof 覆盖，滚动规划器可继续复用它们。旧固定 B1 索引测试改为绑定实际完整 evidence 消息，并保留全前缀、工具 schema、正文完整性和费用结算断言。

跨进程 Context query 用 Box 传递，以避免新增元数据放大整条服务枚举；序列化 JSON 形状未改变。详细使用方法见 [Configuration](../CONFIGURATION.md)。

## 有界与权限边界

- 当前来源加最多 32 条 prior，总计最多 1 MiB；单条仍为 256 KiB。达到上限明确拒绝，要求显式替换或撤销，绝不静默淘汰。保留容量不保证能放入任意模型窗口；最终输入预算照常生效。
- 相同正文按完整摘要和长度去重，保留最新重申的位置。只有完整预览与摘要一致的短 continuation（如 `continue`、`继续执行`）不进入 prior。普通补充、例外和反向修订全部保留，按顺序供模型解释。
- 这是原文保留，不是自然语言授权分类器或自动硬约束执行器。Core 继续决定工具权限、effect 和提交；模型不可调用这些管理入口。普通 final 仍不等于持久 Task 完成。
- legacy checkpoint 缺失历史时明确显示 incomplete；不会补造未知要求，也不会把撤销已知来源说成撤销全部未知历史。
- 历史工作集退出和来源 artifact 删除是不同操作。显式管理只改变当前适用来源；旧历史证据仍保留。

## 验证范围与结果

完整读取了三个新实现模块及直接修改的投影/管理路径；对大型 RuntimeActor、TaskManager、Prompt、checkpoint、TUI、RPC 和相关测试文件做定向读取与差异审查。这不是全仓逐行审计，也不等于远端全量 CI。

| 检查 | 已执行结果与阶段 |
| --- | --- |
| 原源码同夹具红复现 | 较早要求缺失，预期失败；冻结生产源码加同一行为 fixture |
| Contracts | Windows/Linux 分阶段各 254 通过；最终缓存修复后 Windows 254 通过 |
| Context | Windows/Linux 各 526 通过，包含一万轮和本轮覆盖选材回归 |
| Runtime 库 | Windows 661 / Linux 663 通过，各 1 项既有忽略 |
| Runtime 集成 | Windows Turn 182 通过 / 1 忽略；Linux Actor 102、Instance 31、Turn 182 通过 / Turn 1 忽略 |
| 原生管理与 TUI | Windows 126 通过；普通保留、批准/拒绝、stale revision、错误 Task、当前来源拒删、缺失 artifact、冷恢复、取消、容量和一千次 continuation 均有回归 |
| Provider / Tool / Compose 库 | Provider 分阶段 Linux 211、最终 Windows 212；Tool-runtime Linux 380 / 1 忽略；Compose 57 通过 |
| 缓存生产捕获 | adaptive 1、routing 3、cache walk 5 / 5 忽略、production sequence 6、恢复 2 通过；最后的基础断点修复有原失败和修后通过证据 |
| Conformance / Context RPC | Linux 命令内 77 项通过，含内置契约、依赖方向、wire、服务读窗口和恢复协议 |
| 静态检查 | 分阶段受影响包全目标 Clippy；付费后的五包 Clippy `-D warnings` 通过；最终 Windows 全工作区 all-targets check、fmt 和文档检查见命令记录 |

每条 Cargo 命令在证据目录有 `*-command.json`、源码摘要清单及原始 stdout/stderr。初期缺字段、测试夹具重复打开工作区锁、基础断点移动，以及 B1 固定槽位断言失败均保留；没有用后一次通过覆盖原始失败。行为判断以最终相应回归为准。

## 有界真实任务对照

沿用原本地中转 `http://127.0.0.1:8317/v1`，`gpt-6.1-sol`、`high`、`service_tier=default`；逐次出向 HTTP 正文已断言配置。两个新 Task、同一 seed，每 Task 先接收追加要求并确认，再冷恢复执行目录计数和四文件精确修改。两组使用 `current_state_last` / `provider_default`、同样 workspace、工具权限和预算，维护摘要额度为 0。全窗上限 56 转发 / 1M 输入 / 262,144 输出，单请求重试 10 / 总重试 20；无 warmup、人工修候选或实时反馈。

| 指标 | 修复前 | 候选版 |
| --- | ---: | ---: |
| 独立业务校验 | 通过 | 通过 |
| 冷恢复后同 Task / 约束遵守 | 通过 | 通过 |
| 已知成功模型响应 | 9 | 6 |
| 供应商转发（含重试） | 9 | 8 |
| 已知输入 token | 62,578 | 33,125 |
| 已知输出 token | 883 | 893 |
| cached input token | 0 | 2,176 |
| unknown 请求 | 0 | 2 |
| unknown 输入 / 输出预留 | 0 / 0 | 31,469 / 49,152 |
| 工具调用 / 精确重复调用 | 10 / 0 | 10 / 0 |
| 同版本同范围额外读取 | 0 | 0 |
| 跨 Context/协议完整回执重复字节 | 158 | 158 |

实际目录回执每次由 **6,319 → 1,596 字节（-74.74%）**，四个候选请求中的压缩回执逐字节还原到原生输出和 revision 摘要。11 个 Context 回执引用（前 7 / 后 4）均核对唯一见证。候选业务阶段每个请求恰好保留一份原先要求，角色为 User。独立校验包括正确计数、每次 edit.patch 仅一个配置路径、保留所有无关字节、收据不变、无 process 工具及结果结构准确。

已知输入下降 47.07%，但 **33,125 + 31,469 = 64,594** 的已知输入加保守 unknown 预留高于对照已知输入；实际 unknown 消耗未返回，不能判总输入或账单下降。两组决策组织不同，单 seed 也不足以归因全部差异。cached 2,176 全部出现在候选首段的重试成功请求；真实业务阶段两组 cached 都为 0，不能据此声称本轮架构带来了供应商缓存收益。

正常相邻业务请求的相同前导消息字节由 2,194 增至 2,831，这只说明请求前缀更稳定。两组工具重复本来均为 0；没有把 0→0 描述为重复执行率改善。首段当前指令在 User 与原有 Focus/System 映射中均出现，属于现有当前状态投影；本轮保证的是新增 prior 原文保留路径使用 User，并未据此宣称所有当前指令重复已经消除。

全窗 17 次转发、2 次有界恢复重试、15 次已知结算；已知输入 95,703 / 输出 1,776。持久账本链完整，closed、active=0；两笔 unknown 全额保留。见 [冻结计划](../../experiment-evidence/tb156-user-requirements-projection-20261024/paid-live/plan.json)、[独立输入审计](../../experiment-evidence/tb156-user-requirements-projection-20261024/paid-audit.json)、[账本审计](../../experiment-evidence/tb156-user-requirements-projection-20261024/paid-live/ledger-audit.json)。本窗已终止，没有自动付费后继。

## 源码阶段及后续限制

原基线 739 文件；最终 742 文件，35 个已有文件改变、3 个新增、704 个原字节保持。付费候选源清单为 `35f4eb277698b191ae5aeb6de13d93bede03d2e283ae5e7a1162ce2c35881df0`，ELF 为 `6a2ee41b4d1321c22c429b8e72e3a36960a51c079d99d06d33997f27cf8abcec`。

付费后另改 5 文件：一个生产文件修复显式缓存 B0，另外四个仅为测试夹具/回归。Provider 字节级回归证明这项 B0 修正对本窗使用的 `provider_default` 出向正文无影响；未声称最终显式缓存模式已获真实供应商验收，也未为此自动新开付费窗。付费源、最终源和原始二进制均分别保留。

优先后续：在更多真实长程、多个输入和冲突修订情景中验证质量；将当前 Focus 的指令重复单独收敛；扩展历史回执投影时继续保持版本/范围/失败事实；确认供应商稳定命中及完整计费事实后再调整缓存经济策略。当前保留算法有明确容量，未实现无限历史、自动语义撤销或跨 provider KV 迁移。
