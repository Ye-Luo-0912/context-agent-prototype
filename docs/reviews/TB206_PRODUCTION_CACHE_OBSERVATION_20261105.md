# TB206 通用缓存生产观测与用量审计修复

本轮于2026-11-04开始、2026-11-05完成。通用缓存能力声明和主模型用量摘要已接入正式Runtime/Native，同时修复ModelUsed写入失败后仍被标记为已记账的问题。本轮供应商调用为0，TB205的真实命中测量继续作为既有独立结果。

## 已接入的生产接口

`ModelCacheCapabilities`位于公共contracts，包含当前缓存机制和用量字段能力。Host可通过`AGENT_MODEL_CACHE_PROFILE`声明自动前缀缓存或显式断点、read或read_write。JSON限512字节并拒绝未知字段。实现通过`ModelTransport::cache_capabilities`传递声明，重试与共享/调试包装完整转发。OpenAI兼容adapter验证声明与实际请求模式一致，声明进入profile指纹。

Rust `RuntimeHandle::status_snapshot`提供`model_cache_capabilities`和`usage_audit_pending`。正式headless的`session_end.cache_observation`包含能力声明、事件采集完整性、恢复状态、主模型用量汇总、已覆盖输入上的命中率和已知输入上的统计覆盖率。

汇总保留input、read、write、miss的实际可用字段。缓存明细缺失时保留null，输入缺失而read已知时保留read但不给出虚构分母。估算用量排除出供应商上报总量，错误缓存桶和数值溢出显式记录。未知用量观察次数包含取消占位，因此它与尚未结算的供应商尝试数需要分别解释。

本版覆盖当前headless会话的主模型ModelUsed观察。正常维护调用由原有ContextCompacted记录提供信息，最终HTTP指纹和失效原因的常驻接线属于后续范围。

## 审计失败修复

故障注入修复前确认了三处行为。日志拒绝ModelUsed后，失败模型仍能接收后续输入。取消中的unknown行写入失败后，取消也返回正常回执。旧请求的迟到用量记录失败与新回合交叠时，新回合仍能进入下一次模型准入。部分迟到、失败及自行取消路径同样在忽略写入结果后更新去重标记。

当前ModelUsed统一经Core事件写入成功后推进accounted/settled标记。失败写入登记当前Actor的未结算义务，并使后续准入进入恢复围栏。旧checkpoint不能清除该义务，checkpoint采集也遵守现有恢复围栏。

模型准备入口和最终派发点均复核未结算义务，覆盖迟到错误发生在后续回合运行中的情况。已经获准执行的模型调用继续记录其真实用量，新增派发被阻止。

取消会继续完成可执行的清理和回滚，再返回用量审计失败。已观测的known用量不会因取消回落成unknown占位。迟到结果只有在同一operation的用量成功落盘后才能解除对应审计义务，Runtime仍通过正常restore流程解除恢复围栏。真实provider调用及工具effect均不由这个过程重放。

义务ID最多保留64项，容量耗尽另存保守overflow标志。该标志阻止旧checkpoint误清空未追踪义务。此保护属于当前Actor的进程内状态，跨进程账单完整性仍需结合原日志和provider账本核对。

## 行为验证

新增用例覆盖无用量失败、携带用量的失败、自行取消、输出上限失败、unknown取消写入失败以及迟到known结算。输出上限恢复在审计失败时停止新增模型调用。迟到known成功落盘后，恢复及下一次正常决策均通过。普通维护取消在用量日志失败时仍join并回滚，排队纠正保持受围栏保护。

正式Native使用本地HTTP fixture运行。自动缓存声明通过profile、重试、共享与debug包装进入Runtime状态及session_end，配置声明字段没有进入供应商请求体。正常场景的250个已知输入中，200个有cache明细、160个命中，输出80%已覆盖命中率和80%覆盖率，同时write字段为null。累计耗尽场景继续返回exit2并保留Task/checkpoint。

| 定向验证 | Windows | Linux |
| --- | --- | --- |
| 通用缓存合同与数值边界 | 6通过 | 6通过 |
| 用量日志失败与迟到恢复 | 3通过，含多个模式 | 3通过，含多个模式 |
| 审计义务容量边界 | 1通过 | 1通过 |
| 既有stream用量路径 | 9通过 | 9通过 |
| 维护取消与回滚 | 11通过 | 11通过 |
| context ACK与用量 | 3通过 | 3通过 |
| 自治执行 | 40通过 | 40通过 |
| 缓存账本恢复 | 2通过 | 2通过 |
| 迟到用量去重 | 2通过 | 2通过 |
| provider声明与profile指纹 | 2通过 | 2通过 |
| 正式Native | 2通过 | 2通过 |

合计每个平台81项定向检查。Windows严格Clippy覆盖相关库、运行时测试和Native。原始故障复现、中间lint及接口构建失败、最终通过记录均保存。命令入口见[本轮证据](../../experiment-evidence/tb206-cache-observation-audit-20261104/)。

## 范围与后续

本轮完整审阅新增差异，局部读取Core事件写入、Runtime结算/取消/恢复、provider包装和Native消费路径。生产观测基于已接受的类型化用量字段，具有明确的缺失、估算、无效和恢复标记。该切片没有新增供应商性能测量，也没有给出新的缓存命中提升结论。

下一重点是把最终wire前缀诊断接到同一观测入口，加入有界的失效原因统计，再验证历史分段及schema变化策略。维护正常compaction批次的费用事件原子性需要独立故障注入，跨进程审计义务恢复需要原日志/provider账本的持久对账设计。
