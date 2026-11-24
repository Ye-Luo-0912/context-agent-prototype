# TB98修复重新核实（2026-10-18）

结论：当前工作树的局部机制修复有效；不能把三项统称为重复调用和任务未完成的全部或唯一根因，更不能宣称真实任务已经修好。上次“根因”的表述应按本次复核收紧。

## 逐项结论

| 项目 | 问题是否存在 | 当前修复核实 | 不能推出的结论 |
| --- | --- | --- | --- |
| poll API成功与子进程结果混用 | 确认。TB97原事件4687/4744/4856/5207/5695/6078/6383均为API ok=true、child exit1/success=false | 七份原输出经当前公开ExecutionState入口离线计算，分别记1条执行失败；非空摘要的running/未排空/完整成功转换补验通过 | 不能说整个Runtime原先看不见失败。ValidationObservation已保留native process结果，validation检查已有needs_attention判断；本次修的是一般命令失败账本和执行分类 |
| !ok提前return跳过正文失效 | 分支缺口确认 | 当前失败命令先按footprint失效/挂起，原回归重新通过 | 生产输入原本还有Fresh identity gate。未证实旧正文曾实际送进模型，不能直接称其为TB97重复或业务失败的根因 |
| 纯新近替换挤掉热点窗口 | 旧替换行为和修前夹具失败确认 | 新热点策略夹具通过，版本/range/byte限制和优先验证源仍有效 | 属于有界策略改进，不是重复调用拦截；不能处理所有body-visible重复或artifact.read重复，真实降低效果未实测 |

TB97的324次同版本/range重复中有42次正文已在当前请求可见，这部分不能由“保留缺失正文”解释。7份原poll是6个会话，最后同一会话的失败被再次读取；统计没有把它们当作7次供应商失败。

## 本次执行与覆盖

- 当前五个改动源文件与上次final-source-manifest逐SHA相同，原验收日志与patch的SHA也保持；本次未改生产代码。
- 重新运行：cargo test --offline --locked -j2 -p agent-runtime --lib -- --test-threads=2，566 passed/0 failed/1既有ignored。不是本次重新跑了双平台全包；此前963/965全包结果仅核验其日志和对应源码未变。
- 新离线审计程序读取原ToolOutput，调用公开observe_tool_with_digest，与生产观察入口共用observe_tool_inner。没有执行Core工具、供应商请求或候选应用。七份原样输出各自独立计债；后续状态转换是明确构造的fixture，不代表真实终态会话被复活。
- 原单元测试使用空digest，不能单独充分证明“running不能清除同操作失败”；本次用非空真实参数摘要补验，当前代码仍通过。独立审计程序有自己的Cargo.lock；正式库回归使用仓库原--locked依赖。
- 首次审计程序误用私有execution模块导致编译失败，改用既有公开ExecutionState入口后通过；失败log保留，没有扩大公共接口。

## 任务未完成的核实

重新读取原CTRF仍是16/18，失败项为stage_a_no_failed_requests和stage_b_collation_lookup。最后持久checkpoint中Task active、operator_closure_only、acceptance_criteria为空、verification_revision0。Runtime未持久关闭与原题未通过是两种事实：默认operator关闭要求按设计保留；业务两项失败没有被本次本地机制回归修好。

因此应报告“确定的执行账本缺陷和缓存失效缺口已经修复，正文保留策略已落地并过回归”；“重复调用和业务未完成的最根本原因已经全部找到并根治”没有充分证据。没有新增付费窗口，也没有新的原题成绩或真实重复率。旧unknown和冻结证据未改写。

证据目录：target/tb98-execution-algorithm-repair-20261018/reverify。原事件SHA 979d50ec723d9c02c6bd2b0ea53ed5dd777c6724fa105831624e0692e335fda5；包含原poll摘录、独立审计源/lock、初次编译失败与最终重放日志、重新执行的库测试日志、原裁判和checkpoint事实、result.json。审查只覆盖相关判断/直接调用/旧快照/必要测试，未作全仓源码审查。
