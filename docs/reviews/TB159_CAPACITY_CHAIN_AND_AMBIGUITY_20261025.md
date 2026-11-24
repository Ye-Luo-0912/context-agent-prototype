# TB159：保留容量、长恢复链与含糊局部撤销

本轮修复满容量时普通“继续”无法接纳，以及长恢复引用截断被漏报的问题。免费真实 Runtime 测试达到 32 prior + current、恰 1 MiB 和 113 次冷恢复。付费两组实际逐条建立 33 个来源；基线末步按预声明路径拒绝普通继续，候选成功保留全部来源并执行。匹配阶段输入略高 0.67%，不是降费证明。

## 已确认问题和实现

### 满额时控制对话被算作新指令

合法状态可有 32 条 prior 和第 33 条 current。原 `for_input` 收到普通 `user_message("继续执行")` 时先把 current 移入 prior，导致第 33 条 prior 超限；四条不同的 256 KiB 来源恰满 1 MiB 时，也因增加控制词字节而拒绝。普通 continue 还会替换 current、推进两种修订号并清空 completion repair。三个原行为红均已实际复现。

[容量修复](../../crates/agent-runtime/src/actor/turn.rs) 保留完整、digest/preview 校验一致的控制对话审计：仍持久化、ingest 并发出 Applied Dialogue，Turn User 仍是原始“继续执行”。它不替换已有完整 current，不推进 execution/management revision，不清 repair。[原维护槽](../../crates/agent-runtime/src/actor/maintenance.rs) 解析 current 的准确 artifact 后，将它额外放入本轮 User 来源前缀；持久存储仍为 32 prior + current、合计 1 MiB，没有扩大上限或静默淘汰。

Typed continuation 仍重放当前完整来源；显式 replace 即使内容是 `continue` 也仍是新来源。缺少完整 current 的 legacy 路径不把预览当正文。current 的 artifact 无论是否是控制词，都必须能读取并通过校验。真正新增的第 34 条来源仍拒绝；重申、退休释放容量和显式替换均有回归。

### 更长恢复链的准确性与降级事实

没有复现“超过 32/64 次恢复就丢用户原文”。Runtime 先验证用户来源的 Task、身份、权限分类和 digest，再按其明确来源 run 读取；这与通用 artifact 工具的 32 槽读取授权不同。

实际确认的缺口是 [恢复引用提取](../../crates/agent-runtime/src/actor/restore.rs) 达到 64 个 run 后直接跳过后续引用，降级状态未说明遗漏。修复保持 64 个具名候选及 32 个工具授权槽，另准确统计遗漏的 unique run；重复遗漏引用只算一次。Actor 状态、事件、TUI 均接入数量，且失败的非法 restore 不再先清空旧降级事实。没有扩大信任或读取权限。

Rust status 直接提供计数；事件旧缺字段/null 为未知，和新 Some(0)/Some(6) 区分。平台 snapshot/restore 及 .NET 接入 nullable 计数，但为兼容严格旧客户端，只在协商 `work.restore-evidence-coverage.v1` 后输出。stock host profile 未默认启用此额外 feature；没有用“接口存在”代替“默认远程启用”。

## 免费验证

完整读取修改的来源规划、维护解析、恢复枚举与相关契约；对大型 Actor、平台映射、TUI 和直接调用测试做定向读取。没有宣称全仓逐行审查或远端完整 CI。

| 已执行范围 | 结果 |
| --- | --- |
| 容量原红/修后 | 33 来源普通继续、精确 1 MiB 继续、repair/revision 保留原红；最终 4/4 通过 |
| 容量生命周期 | 重申 current/prior、真正溢出拒绝且来源不变、退休释放容量、满额 replace、legacy、原控制词独立 artifact、缺失 artifact 不启动模型均通过 |
| 长链 | 33 来源横跨 33 个 run，再 80 次 cold typed continuation，累计 113 次冷恢复；全原文/ID/顺序/User 角色保持，2/2 通过 |
| 权限负例 | 最老仍需来源可读；未 admit 来源可由 Runtime 按准确来源读取，但当前工具 run 拒绝；未知 sealed 文件证明真实存在、自身 run 可读后，当前工具 run 仍拒绝 |
| 枚举溢出 | 合法 70-run checkpoint 原版只给 64 的红；修后 32 named unadmitted + 6 omitted，重复 run 去重，非法 restore 保留旧事实 |
| 库/集成 | Linux Runtime 666 / Actor 102 / Instance 31 / Turn 200，通过，库及 Turn 各 1 既有忽略；CAS 3、链 2、最新容量 4 通过 |
| 契约与缓存 | Contracts 255、platform protocol 54、Compose 57、缓存/恢复 12、Conformance 35 通过 |
| SDK/静态 | .NET 兼容夹具 25 通过；Runtime/Compose/protocol/TUI 全目标 Clippy、workspace all-targets check、fmt、文档检查通过 |

旧千轮测试仅调整“current 保持最后实质来源、typed continue 重放它”的预期；全部有效来源、顺序、角色、GC 和冷恢复断言仍在。1 MiB 测试使用 2M 窗口模拟模型，仅证明保留机制；不证明真实 64K 窗口能容纳 1 MiB。原编译中间态、文件映射锁、审计实现错误及行为红均保留，各执行阶段有独立日志和源摘要。

## 实际 33 来源的有界付费对照

冻结两臂各 34 阶段，原中转站 `http://127.0.0.1:8317/v1`，`gpt-6.1-sol/high/default`，没有倍速、warmup、裁判反馈或人工修文件。前 27 阶段每阶段一个仅确认、不用工具的真实普通输入；包括 24 条独立 sentinel，绝不是单个大 prompt 假装多个来源。

随后导出完整策略；输入“取消之前 east 那个例外”时，east retry 和 east canary 均符合指代。两组都保持原文件字节不变、0 工具，并严格返回 needs_clarification 与两个候选字段。协议允许两种 pending 状态，未硬编猜某项为通过。明确只撤销 canary 后必须推进；再独立重申 canary，整体撤回命名复合修订 A 时保留后续独立重申及无关 west/sentinel 字段。阶段 32 达到 32 prior + current。

阶段 33 是普通 `--prompt=继续执行`，不是 `--continue`。基线准确出现预声明容量错误，0 新 API/模型/工具、无新 checkpoint，不能叫业务成功，也不声称拒绝后状态已重新捕获。候选接纳新 Dialogue；原 current 32、管理/执行修订号保持，每次真实请求均有一份原控制 User 消息及 33 条按 ID/顺序核对的完整 User 来源，成功导出策略。

| 指标 | 基线 | 候选 |
| --- | ---: | ---: |
| 匹配阶段 0–32 模型响应 | 38 | 38 |
| 匹配阶段输入 token | 193,249 | 194,544 |
| 匹配阶段输出 token | 3,475 | 3,543 |
| 匹配阶段 cached input | 8,704 | 10,880 |
| 阶段 33 | 容量拒绝，0 API | 成功，2 API |
| 候选额外阶段输入/输出 | — | 13,254 / 508 |

匹配输入 **+0.67%**，不能宣称降低费用；候选额外完成的工作单列，不能与基线拒绝的零调用混算。核心收益是满额仍可继续且不丢来源、不重置修复状态。缓存差异不证明稳定命中或账单因果。含糊撤销只在本次约定的澄清协议与轨迹下验证，未增加自动 NLP 退休或声称任意歧义均能处理。

上限 96 转发 / 1M 输入 / 262,144 输出、单请求重试 10 / 总 20；请求数比之前增加以容纳真实独立来源，token 上限保持。实际 **78 次全部结算**，输入 401,047 / 输出 7,526 / cached 21,760；0 retry、0 unknown、active=0、账本关闭。所有响应报告档位也为 default。旧预留与冻结证据保留，没有自动付费后继。

[独立审计](../../experiment-evidence/tb159-capacity-chain-ambiguity-20261025/paid-audit-final-v3.json) 15,382 检查全部通过：逐 HTTP SHA/参数、策略/sentinel 后像、输入 ID/原文/权限分类、普通 Dialogue、原 current/revision、满额拒绝、账本链与用量。现存 envelope 重验，正常被保留策略删除的旧 envelope 仅标为当时 captured basis，没有重造。首次 SHA helper 与 flattened event 标签比较错误的审计报告保留，原数据未改。

## 交付边界

继承主源锁 747 文件，最终 749：15 个已有文件改变、2 个新增测试、732 个保持；另两个 .NET 变更有独立 before/paid/final 摘要与兼容测试。付费后仅澄清具名 sample 不能代表完整 coverage 的注释，不改运行行为，原付费源锁另存。

工具 lineage 上限仍是 32，部分旧 artifact 在工具端不可读与用户要求进入模型是不同事实。明确、真正新增的来源仍受 32 prior/1 MiB 界限约束，需要显式释放或替换；实际模型窗口另受最终预算保护。113 次免费恢复主要验证传递与权限，真实付费是有限的 33 来源轨迹，未证明无限历史、任意语义冲突、全局撤销墓碑或跨供应商迁移。
