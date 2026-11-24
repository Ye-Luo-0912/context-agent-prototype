# TB110 执行可靠性修复与本地验收

2026-10-19。用户指定的R1–R5问题已接入生产路径并完成免费验证。本轮供应商0，没有新付费窗口、原候选探针或反馈。交付是共享工作树未提交修改，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`；实际验收字节见700源清单，不能仅用HEAD代表本次修复。10个源文件变化，其余690个源逐SHA保持；旧TB108的361个冻结原件及TB107/保留报告保持。

## 重试预算与故障停止

新准入策略 `bounded_request_retry_unknown_breaker_v5` 把relay流重试总credit设为60（460转发−400决策），每逻辑请求最多2次重试，连续3次usage_unknown停止。授权重试前同时保护该次重试和1个未来同大小请求的转发次数、输入、输出与价格余量；不是提前预留全部剩余400轮，也不保证真实账单。

全局credit不会因一次成功恢复而补满，只有成功且持久结算才重置请求链/连续故障；换正文不能绕过pending或熔断。retry_request_limit、retry_run_limit、retry_unknown_streak_limit及retry_*_headroom等进入receipt、retry journal和attempt ledger；拒绝为423，不自动等待后重放。失败unknown预留保持。

未来续接逐一核对关闭祖先账本与计划/收据哈希，拒绝缺失/循环/超过64层的祖先，按实际重发累计取min(父剩余额度,max(0,60−全部祖先重试))。50次历史重试只剩10，70次剩0；0额度仍允许初始推理，第一次失败不再重发。原外层400决策/460转发/16M输入/3276800输出与时限、模型/提示/grant不扩张。native transport外层460、通用默认重试和独立格式再生credit保持；legacy可选HTTP408 credit0–4仍独立，新固定策略传0。

入口为run_autonomous_e2e.py fixed_policy/continuation_policy和credential_relay.py _stream_retry_stop_reason。此为未来准入的显式策略升级，不修改TB108等旧冻结窗口，也没有证明上游超时根因消失。

## 检查证据生命周期

同一完整native session/invocation的无新报告、无API/进程失败的后续生命周期观察，会更新实例事实但保留最后一次独立Delivery consumer观察。原生失效先执行：Unknown mutation、源码变化、真实退出/停止、恢复失效仍保留；新负报告或失败不会被旧成功遮住。当前真实poll保守声明可能有副作用，因此保留consumer内容后仍可能显示runtime_source_unknown/state_changed，不能把它恢复成Core PASS。

节点保留携带原proposal的coverage/runtime_target等条件；活跃、移除保留和detached视图共用project_validation_basis。未测Latency等不会因删除节点或目标在宿主清单中释放而消失，真正完成记录仍可释放位置。原运行、源码与检查定义不重贴到新调用；必要负历史、checkpoint及Task身份校验保持。

## 恢复槽位与实例关联

实例行新增serde-default inventory_released，只表示完整可信宿主清单确认该精确活动句柄已缺席/Exited；原native Running与未知退出结果保持，不伪造成功退出。只有无引用的已释放历史/终态行可被回收，完整清单覆盖所有活动身份才清除索引overflow/history不确定；None/incomplete/身份不符继续保守。

持久basis、显式历史target、unresolved旧调用及本次派发context.runtime_target/context.check.runtime_target同时受保护。插入新checker不先淘汰它已固定的旧目标；全16行都被必要证据引用时仍有界失败。无需重启或重放旧进程。

最后补齐一条窄状态优先级：只在观察本身是process.session、完整native invocation与目标相同且状态Restored/Unobserved时，覆盖旧Running产生的pending。独立活跃checker、缺失native身份、SourceChanged/SourceUnknown/DefinitionChanged/Ambiguous继续维持原pending优先级。该公开follow-up是建议状态，不是Task或Core完成权威。

## 重试日志并发

JsonlRetryObserver保持独立transport ID，改用进程共享append gate，JSON与换行先形成同一缓冲，长度查询/含换行容量检查/write_all/flush处于同一临界区。同文件别名也受保护，无无限路径锁注册表；低频日志跨不同路径会互相等待。仅覆盖同进程普通I/O，不声称跨进程、崩溃或磁盘失败的审计持久性。Python供应商账本是另一条通道，旧日志未重写。

## 实际验证

| 主体回归（source-final-manifest） | Windows | Linux |
|---|---:|---:|
| Runtime --tests | 1024通过 / 0失败 / 2忽略 | 1026通过 / 0失败 / 2忽略 |
| provider-openai --lib | 194通过 | 194通过 |
| Compose读取复用与进程隔离 | 5通过 | 5通过 |
| conformance | 35通过 | 35通过 |
| 受影响包Clippy、workspace全目标check | 通过 | 通过 |
| Python9模块 | 124通过 / 3跳过 | 127通过 / 0跳过 |

主体通过后，最后的同native陈旧会话提示只变更contracts/validation.rs及instances.rs测试；交付字节记录在source-delivery-manifest和repaired-source-delivery.zip。对此最终增量，双平台再次运行Contracts+Runtime全部库测试（Windows843通过、Linux845通过，各1既有忽略）、execution_repair_actor真实跨层回归各6项、conformance各35项、含contracts受影响包全目标Clippy及workspace全目标check；Windows最终fmt check通过。没有在该最后增量后再重复完整Runtime --tests，不能把主体数量冒充最终字节全量CI。

原TB109六项红色复现未经改写，在主体修复后的隔离副本全部转绿：delivery观察保留、未测覆盖保留、完整Exited/恢复空清单容量、并发日志及字节上限。相同8000行夹具从5611坏行变为0坏行；不是生产损坏率或实际重复率。该复验早于最后陈旧会话提示增量；最后增量由上述库/Actor/契约补充覆盖。

Python使用临时本地HTTP服务与真实临时哈希账本，覆盖断流、恢复、HTTP429/500、换正文、credit累计、输入/输出/转发headroom、未知预留、持久拒绝和续接祖先。Rust全部offline/locked；Linux固定已有镜像、network none、源只读。真实Actor测试只使用自己的有界临时子进程；未触碰原业务候选。Windows初次新增测试错误地要求生命周期时间戳不变、或把source_unknown优先级当state_changed，已修正测试断言，原始失败日志保留。主体后独立复核发现保留视图旧basis和派发中目标保护缺口，已补联合回归。

## 证据、边界与交付

全部新记录位于experiment-evidence/tb110-agent-runtime-repair-20261019：700源before、两阶段清单/ZIP、主体和最终补充原始日志、Python双平台结果、原6复验、独立复核补丁及同名repair-result.json。具体命令、退出码、SHA与阶段归属逐项保留。源码审查围绕所改函数、直接调用方、契约与回归，不是全库源码审计；全工作区仅编译检查，未执行全部crate测试、.NET或远端CI。

旧TB108账本用新只读恢复器再次得到96 admission/81 stream reissue，未知输入15,600,370/输出2,015,232保持；旧TB95四笔、TB97一笔、TB100十笔unknown和.NET实际调用/token/账单unknown继续独立保留。旧target原件缺失的限制仍在，未用新清单冒充历史恢复。

未新增业务指导提示，RuntimeActor/TaskAnchor/ExecutionState仍是既有编排与任务事实，Core审批/effect/提交/恢复权威保持，普通final不成为持久完成。本轮完成局部机制修复与免费验收；没有新付费原题成绩、真实模型重复率、账单或业务完成结论，也没有自动付费后继。
