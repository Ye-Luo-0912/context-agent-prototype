# TB155：Dynamic 摘要预算与取消边界

本轮落实 TB154 队列中的 Dynamic 维护预算切片：把生产配置接入实际发生摘要的 ingest 路径，补充同源失败退避、有限 token 预算下的未知用量准入，以及取消/原地恢复边界。真实供应商调用为 0，没有启动或重放付费窗口。

## 故障与实际修复

原 `build_context_engine(Dynamic)` 只用 `MaintenanceBudget` 决定是否挂载压缩器；正数的 call/token/backoff 配置没有传到引擎。摘要在 `ingest(UserMessage)` 内发生，仅限制 maintain 内调用无法约束它。

真实生产构造函数加脚本模型的复现中，连续输入 32 条触发 episode 切换的决策，在第一次 maintain 前，配置“最多 1 次”仍调用压缩器 **31 次**。修复后为 **1 次**。后续 maintain 结束窗口，下一批输入才重新获得额度。第二配置分支保持调用上限 10、把 token 门槛设为 18，也只允许一次已报告 11 输入 + 7 输出的调用。

这验证连续 ingest 场景的准入机制。Runtime 通常会在每次用户输入后维护，因此不能把 31 → 1 当作普通长任务已经减少的真实模型调用或费用。

- **共享窗口。** 上次维护报告之后的 episode 调用共用预算，本次成功 maintain 报告结束窗口。GC、checkpoint、原地 restore 不重置已消耗的 live admission。生产组合默认最多 4 次、token 无上限、同源退避 4 次机会；直接构造 `SimpleContextConfig::default()` 保持历史无限额度/零退避，由组合根注入生产限制。
- **诚实的 token 门槛。** 累计 observed/estimated 输入加输出达到门槛后，阻止下一调用。单次正在执行的调用可以超出门槛；测试明确验证门槛 14 时，第一调用实际 15，第二调用被挡。有限门槛下，unknown 或带重试的用量下界也阻止当前窗口继续花费。调用额度数的是逻辑压缩器调用，HTTP 重试仍遵循原 transport 限制。
- **同源失败退避。** 标识绑定 Task、源正文和 `folded_items` 数量。相同请求的匹配机会消耗退避；无关维护不推进退避，改变请求解除旧失败的限制。首次实现遗漏来源数量，新增红回归复现了正文拼接相同、metadata 不同的新请求被错误拦截，最终已修复。
- **取消守卫。** 在 await 前消耗额度。若中断发生在调用尚无结果时，下一维护报告携带 Unknown 记录；已得到用量但未完成状态发布的结果由守卫保留。Runtime 仍拥有 abort/join 和 checkpoint 回滚权威，没有新增任务调度器或自动请求重放。
- **保留来源与覆盖边界。** 预算/退避阻止调用时，不生成摘要卡，不制造 `DerivedFrom` 覆盖或虚假模型用量。原文按原有生命周期保留、归档、外置；没有为了预算长期 pin 或删除证据。报告添加稀疏的 `episode_distill_deferred_sources` 与 `episode_distill_budget_exhausted`，0/false 不改变既有 wire 形状。来源计数是被暂缓的候选出现次数，不是去重后的条目数，也不表示已排队自动重试。

实现入口：[预算与中断守卫](../../crates/context-simple/src/distill_budget.rs)、[ingest/maintain 接线](../../crates/context-simple/src/engine.rs)、[生产构造与配置提示](../../crates/agent-compose/src/lib.rs)、[报告契约](../../crates/agent-contracts/src/context.rs)。启动提示已明确“达到累计门槛后停止新调用”，没有继续把 token 设置描述为单次硬上限。[配置说明](../CONFIGURATION.md#maintenance-admission)

## 复现与验证

[生产接线红证据](../../experiment-evidence/tb155-dynamic-maintenance-budget-20261024/before-budget-actual.log)记录 31 次实际脚本模型调用，而期望为 1；[来源数量绑定红证据](../../experiment-evidence/tb155-dynamic-maintenance-budget-20261024/backoff-binding-red.log)记录新请求被错误继承退避。此前 fixture 的模型字段和轮换触发条件错误保留在原始日志中，不作为生产缺陷证据。

最终预算回归覆盖：零额度保留原文且无虚假卡片、累计 token 门槛、unknown/retry 下界、恢复不补额度、真实异步调用中 abort/join 后恢复、同源失败跨窗口退避与新任务独立、报告旧形状兼容、来源数量改变请求身份。生产测试通过公共 `build_context_engine`、真实 `ModelBackedCompactor` 和 Dynamic 引擎，分别验证 call 与 token 配置接线。

| 已执行检查 | Windows | Linux |
| --- | ---: | ---: |
| Context 全库，包含一万轮工作集有界回归 | 524 通过 | 524 通过 |
| 最终预算回归（补齐来源数量后） | 8 通过 | 8 通过 |
| Contracts 库 | 251 通过 | 251 通过 |
| Provider 库 | 211 通过 | 211 通过 |
| Runtime 库 | 657 通过，1 既有忽略 | 659 通过，1 既有忽略 |
| Compose 库 | 57 通过，最终重复确认 | 57 通过，最终重复确认 |
| 相关 Compose 集成 | 4 通过 | 4 通过 |
| Runtime ingest 取消/停止/正常结算 | 3 通过 | 3 通过 |
| Conformance | 35 通过 | 35 通过 |

最终 Windows 五包全目标 Clippy、全工作区 `check --all-targets`、`fmt --all -- --check` 通过。分阶段验证明确分开：完整库矩阵之后只补了退避标识中的来源数量和预算提示语，重新运行双平台 8 项预算回归、Compose 57 + 生产预算集成 1，以及 Windows 静态/编译门；没有把它写成“最终版本完整 Context 525 项重跑”。

精确命令、退出码、source SHA 和分开的 stdout/stderr 见 [初阶段 Windows](../../experiment-evidence/tb155-dynamic-maintenance-budget-20261024/validation-windows.json)、[初阶段 Linux](../../experiment-evidence/tb155-dynamic-maintenance-budget-20261024/validation-linux.json)、[最终 Windows](../../experiment-evidence/tb155-dynamic-maintenance-budget-20261024/delivery-validation-windows.json)、[最终 Linux](../../experiment-evidence/tb155-dynamic-maintenance-budget-20261024/delivery-validation-linux.json)。全部使用离线锁定依赖；Linux Rust 检查运行于 `network=none` 容器。这里没有真实供应商质量或账单测量，也不是远端完整 CI。

完整读取范围为新增预算模块、变更函数、直接回归与生产接线；大型 engine、Runtime 取消/恢复、Rolling 预算及 compactor 契约属于相关路径局部读取，没有全仓逐文件审查。实测取消落点是压缩器尚未返回；“用量已返回、状态尚未发布”守卫分支仅完成静态读取，没有宣称该时序已独立实测。

## 限制与剩余重点

这是每个维护窗口的准入，不是整个 Task 的持久花费上限。冷启动建立新窗口，持久供应商账本仍负责历史费用和未知预留；原地 restore 不返还 live admission，与冷启动语义不同。摘要机会被暂缓不代表源永久驻留或后台自动重试。取消用量守卫在当前引擎生命周期内报告，不能替代进程崩溃后的持久账本。

本轮没有重构 Runtime 的任务指令历史、模型协议历史或缓存布局。后续优先项仍是：追加约束的长期保留/替代/撤销；已消费大型历史回执在版本与覆盖事实满足后的有界投影；复杂显式缓存请求、per-TTL 写入计量及真正长程混合任务质量。TB154 的真实输入与缓存结果保持原结论，没有把免费预算机制验证当作新增降费证明。

共享工作树起点为 `main@50bccd2086bb7a6cce6adb7638635bb74440f027`，834 条既有状态。相对 TB154 的 736 源基线，修改 5 个已有源文件、新增 3 个，731 个原文件字节保持；没有暂存、提交或清理其他改动。原始来源副本、分阶段源清单与最终差异保留在 [本轮证据目录](../../experiment-evidence/tb155-dynamic-maintenance-budget-20261024/)；旧付费结果与 unknown 未改写或重放。
