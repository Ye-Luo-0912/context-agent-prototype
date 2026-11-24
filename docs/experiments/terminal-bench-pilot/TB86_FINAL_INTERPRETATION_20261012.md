# TB86 最终结果与剩余 scope 修复（2026-10-12）

原题原裁判实际执行18项测试，12通过/6失败，reward0。Task `21d32b0e-9afc-43ea-a0e3-9af4d1412299`／Run `88ba50bb-7b61-4328-a117-7fe03f8db2f2`；67模型请求与67转发全部完整usage，160工具配对，13失败工具。本段input2059628/output104522，cached152576，新unknown预约0、retry0；父TB84未知489745/49152及更旧未知全部保持。原累计400决策/400转发、12973328 input和784237 output含旧未知；决策额度已用完，不自动新付费窗。

旧冷启动健康阻塞已跨过，pytest/CTRF确实执行，不能再把旧MYSQL_HOST或旧/app/.database-control PermissionError套成本轮原因。实际PG表users61126/products38624/inventory38624/orders1053363，order_items和reviews均0，低于原baseline1000000/50000。POST /users返回500而非201；写入探针无法建立导致多个延迟测试未获得足够成功样本，analytics得到null；search/collation在创建探针用户时就500。失败项为数据基线、PG写入、延迟、analytics、search、collation。具体代码/SQL根因仍需独立审查，不能从六个症状直接归成六个独立根因或只说耗尽预算。

Native0/Host0/Windows0，原final stop=turn_completed、task_completed=false；最终完整Task active/OperatorClosureOnly/terminal_commit=false、completed=[]。完整封套/journals/capture每文件SHA、67当前请求与334父副本区分、逐尝试账本及520冻结源码/7controller/原40文件/293旧报告核验通过，原最终审计evidence_gaps为空。CAPTURED仍may_restore/source_quiescence=false；配对282 process记录包括父217与本段65，不把历史进程当本段。Docker75→80容器、70→74卷、18→19网络，旧资源缺失0，Root无清理。

完整安装链已真实通过，大SSE接收政策未在本段触发旧2MiB拒绝；本段自然paid最大单行207972字节，是否实际自然超过旧2MiB为False，超过2MiB字节完整保留的证明来自先前独立loopback，不能互换。当前重复率10.625%、同版本同范围额外读21，相比TB84降低，但这是有反馈同Task剩余段，不是因果A/B或质量成功。

已核全部67当前逻辑请求：TASK PROGRESS/DECISION OBSERVATIONS/VERIFICATION STATE均67呈现，VALIDATION OBSERVATIONS和launch_context均0。最终受信观察表4行，Linux UID0保持，说明当前scope在模型投影端仍未验收。verbose整块PRIO_FRONTIER存在省略路径；后续修复将使用真正恢复长任务的Core+broker+Native实际请求回归，压缩非必要说明并保留当前launcher及部署/运行版本/coverage unknown，不挤掉行动恢复、预算或活动session。原报告已FINAL_AUDITED不再覆写。

最终审计与本独立解释均保存后，app删除tb86监督并保存停止回执；随后只继续用户授权的源码scope修复和本地supplier0回归，没有新总预算/任务身份/付费循环。旧tb70至tb75七项PAUSED，tb76至tb85不复活。
