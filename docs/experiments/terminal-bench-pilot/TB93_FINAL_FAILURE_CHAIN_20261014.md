# TB93 原裁判与提前收口的独立失败链 — 2026-10-14

本窗已完成原题原裁判评分，**reward0.0，18项2通过16失败**。持久Task仍active/operator_closure_only/terminal_commit=false，Native与Host退出0不能替代业务成绩。原FINAL审计与原证据保持SHA不变；本文件为新的独立解释。

## 原交付对象的具体失败

原test.sh顺序已完整只读核验：应用候选patch，恢复采集的PG/Redis状态，安装候选依赖，从交付入口启动API，检查健康门，然后运行原pytest。13500字节patch应用成功，健康门通过，pytest/CTRF实际运行；这是正常可评分失败，不是未启动裁判或依赖安装失败。

原pg.dump仅1275字节。隔离networknone的原verifier镜像只运行pg_restore --list读取原件，目录中TABLE/TABLE DATA/SEQUENCE均0，仅公共schema元数据；没有启动DB或API，也未改原archive。原test-stdout明确六张业务表users/products/inventory/orders/order_items/reviews全部缺失，PG日志的UndefinedTable与它一致。

因此11项表存在/数据基线/seed抽查/无孤儿检查因前置关系缺失失败；API路由检查POST users500；延迟检查包含users/products各0/60成功及读请求0/80成功，不能声称已获得这些请求的有效p95。analytics在选择orders前置时失败，search/collation在创建users前置时失败。不能套TB92的users_pkey序列碰撞或queue-stats66.9ms原因，也不能虚构这些测试后半段语义断言已执行。原CTRF的16个失败名称和2个通过名称在同名JSON完整保留。

## 为什么第80轮就收口

直接控制链已有三层证据：7次task.complete提案中6次遭任务完成门拒绝、1次schema拒绝；最终同Task checkpoint里的completion_repair为refusal_count6/no_progress_steps6/terminaltrue；原第80轮tool_surface_planned selected_total0，13项工具被标记completion_finalization。冻结源码actor/model.rs在completion_repair_terminal时调用force_completion_finalization，task.rs本次冻结的NO_PROGRESS_STEPS阈值为6。上一轮还有13项工具，本轮转为强制纯文本收口。

本次实际80模型/80完整转发/163工具，过程跨度2974.851秒。输入已知2242280、剩余诊断13757720；输出已知133590、剩余诊断3143210；决策还有320槽、转发380槽，rejections空、budget_exceededfalse。输入/输出预约未知为0。已关闭窗口的剩余额度不授予恢复或后继消费，旧窗口未知仍保持。

这证明提前收口走的是完成修复终态，而非预算强制收口或Root提前取消。OperatorClosureOnly的持久关闭授权拒绝与剩余业务推进之间的耦合成为下一步必须验证的控制问题：应区分关闭调用的不可解条件与真正阻止业务操作的安全/恢复围栏。不能通过放宽Core完成政策、抬高次数阈值、重放不确定副作用或自动新窗来解决。模型为什么多次提完成，只能依据可见请求和调用继续分析；本文件不推断隐藏推理。

## 上下文与闭环实际范围

80份实际逻辑请求JSON/SHA/同Task同Run已核；79份有可调用process spec且完整报告/phase根规则均在，缺0；第80份工具因completion_finalization移除，不能误判为schema丢失。检查表、缺口和NEXT DELIVERY CHECK各53份呈现，原始验证输出块44份。实际原生报告0，四项最终业务检查仍无完整执行见证，criteria/coverage均0、open_loops5。候选阶段声明及驱动安装session不能证明完成迁移；记录中直接命名migrate.py的启动0，不单凭词法统计断言所有后代行为。

与TB92相比，本次工具163对794、完整参数重复19.63%对32.87%，业务2/18对13/18，均reward0。早停和不同轨迹不构成因果降本或优化成功。最明确的新缺口是完成修复终态先关闭工具面，且最终交付未形成业务表和数据；仅增加树状格式或原始信息量不足以替代这条控制链验证。

## 保全与后续

32份完整checkpoint、journals及167份私有capture逐SHA核验，capture CAPTURED/32760759字节，may_restore/source_quiescence仍false。本窗无新终态未知，历史unknown不冲销/重放。Docker115容器101卷26网络，旧110/97/25资源缺失0；524源码与386旧报告保持。只写本独立解释，原FINAL、候选、运行结果与原裁判未覆写。

工程化设计仍是提案。后续先将“持久关闭门与业务推进门分离、保留安全/恢复围栏”的行为验收纳入E1，再实施节点/依赖/证据与上下文关系，不能把本次接线成功当业务成功。本窗最终报告与解释保存后按授权删除监督并记录停止，无自动后继实现或付费窗。
