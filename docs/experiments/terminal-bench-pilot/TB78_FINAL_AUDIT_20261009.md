# TB78 最终独立审计


## 最终独立审计（2026-10-09）

**FINAL_AUDITED_GRADED_FAILED。原题、原独立裁判已完整执行：reward 0，18项测试16通过、2失败。** 请求无失败要求发现28,241次non-transport失败；延迟检查 GET /products/{id}/reviews p95=25.8ms，超过25ms预算。数据表、行数/spot checks、无孤儿、PostgreSQL路由、analytics、search和collation检查通过。原裁判结果优于TB77的12通过/6失败，但仍不满足业务验收，不作因果归因或成功宣称。

原typed focus seq3至turn_completed seq10519跨度23,655.326秒（6小时34分15.326秒）；400次模型决策、1,471次工具调用配对完整，142次工具ok=false，按完整工具名+参数统计426次额外重复/133组。原9个process.session身份保留（8次迁移及1次pg check），迁移在同Task内经历7次exit1及实际edit.patch自修，最后第8次exit0；Agent生产日志报告cutover，但原裁判仍发现不可用和延迟失败。Root未应用probe、修复候选、反馈裁判或重放请求。最终Context GC原诊断及全session origin/poll尾部保存在独立审计；Context search/fetch/admit计数为0，不能把更少工具或缓存当成功。

406次供应商尝试：401完成、5 usage_unknown；已知input14,771,625/output1,173,720/cache863,744；五条未知预约653,175/122,880全部保留。五条合格零交付流失败按原持久许可重试并完成，不冲销原未知。input含未知15,424,800/output含未知1,296,600，均在原16M/3,276,800预算内；整体406转发未超过460、跨度未超8小时。SSE本窗最大raw1,933,371字节、最大normalized494,412字节、合并32,313 delta，无8MiB上限失败；不能据此证明任意未来响应永不超有效上限。参考已知用量USD7.94514216，非Plus invoice，CPAH内部retry费用不完整；独立诊断与历史未知另保留。

原Host/Harbor/Windows退出0，provider receipt relay_closed=true/active_after_close=0；原ledger814记录完整连续校验、usage_complete=false/may_resume=false仍保留。最终同Task checkpoint v4、snapshot30、cover10521，payload5,448,381字节/SHA8887f34ad652d6d80658abfac69937594382e994351b09e71eba4aef329430fd。18封套校验通过，578个保留制品7,291,034字节按内容地址校验；operations4469/process1180/workspace52/broker78/remote0逐记录checksum及seq无不符。Task仍active，terminal_commit=false/operator_closure_only；Native awaiting_operator_review/task_completed=false，runtime_actor_closed=false不能冒称Actor join或持久任务完成。CAPTURED/may_restore=false/source_quiescence=false保留，未恢复。

514源码、7controller、40原题及plan/grants/ELF冻结SHA无漂移。实际Docker40容器/43卷/11网络，启动前35/39/10均保留；新增5容器/4卷/1网络全部保留，不删除未知匿名卷。SDK独立verifier沿正常收尾，Root无资源清理。所有TB77/TB76及更旧报告和未知预约保持。

[完整最终审计](TB78_FINAL_AUDIT_20261009.json)、[封套及制品清单](TB78_FINAL_ENVELOPE_PREAUDIT_20261009.json)、[逐journal与完整参数统计](TB78_FINAL_TRACE_PREAUDIT_20261009.json)、[实际Docker对照](TB78_DOCKER_FINAL_OBSERVATION_20261009.json)。本窗结束，停止tb78监督；不自动新预算、身份、恢复或成功循环。
