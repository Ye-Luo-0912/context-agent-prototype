# TB173：Terra 原题长流程终态与审计

**终态：官方reward0；候选新容器启动失败，未生成18项CTRF；Native因provider_transport退出，持久Task未完成。** 实际付费用量仅发生在r2窗口：70次转发、69次已知、1次unknown。原裁判和采集已经结束，最终账本关闭active0，两宿主exit0；60项终态核对通过，完成调度已导出移除，heartbeat `tb173-terra`已删除。没有自动后继或重放未知请求。

## 停止与原裁判边界

Native在北京时间17:32因上游HTTP429停止。relay将该请求记为`usage_unknown`，向Native返回`HTTP502 [relay_stop_reason=usage_unknown]`，Native以`exit1/status=failed/stop=provider_transport`结束。原始错误提示归类为`other_or_absent`，没有已验证的quota reset时间或可恢复授权；不能只根据429断言账户额度的具体根因。

本窗70/400决策、0/2终稿复核，Agent实际648.338957秒（约10分48秒），没有耗尽8h时间或token/转发cap；没有审批拒绝、模拟用户答复或普通assistant final。`cancellation_requested=true`是失败收尾，ack为`no_active_turn`，不是用户取消。没有触发显式continue或终稿复核，不能据本窗宣称TB172的继续机制已改善真实任务质量。

原裁判给出`reward=0`。恢复API补丁、Postgres和Redis状态后，MySQL-less新容器的API无法健康启动，90秒健康门禁失败。具体导入链：`api.main:11 -> api.db:9 -> api.config:6`，后者仍执行`MYSQL_HOST = os.environ["MYSQL_HOST"]`，抛出`KeyError: MYSQL_HOST`，gunicorn worker boot失败。原18项pytest/CTRF没有运行到产出阶段，**不是0/18，也不能与TB171的16/18按通过率直接比较**。

候选当时仍在实现中。导出补丁新增/修改`migrate.py`、`pg_schema.sql`、`pgdb.py`、`pgmain.py`、`requirements.txt`、`search.sql`，没有替换原`main.py/config.py`入口；该事实与新容器仍加载旧MySQL路径一致。PG归档30,832,979字节，离线`pg_restore --list`可读，包含六张应用表和迁移checkpoint/快照完成标记、搜索统计等辅助表及数据。表和数据存在不证明切换、零陈旧读或完整验收成功。

客户结果记录done=true、fail_count0：32,584次写入尝试（32,583成功、1白名单4xx）、162,908次读取、26,716次写后读取成功，transport/hard/write/read/readback failure均0。这是运行期间的计数，不是已经执行的Stage A两项测试，也不能替代最终新容器与迁移成功证明。

## 原授权和初始零用量启动修复

用户明确“启动”批准TB173。首个身份`tb173-autonomous-e2e-terra-20261027`于16:52:37启动，因legacy relay builder仍硬编码Luna，被Terra配置保护在构造器求参时拒绝；尚未创建relay、Harbor或Native任务。无provider ledger/receipt/jobs/console，无新unknown；两张网络已释放并确认不存在，两宿主exit1，失败调度定义导出移除。该次没有业务成绩。原admission和失败证据保留于`tb173-terra-long-window-execution-20261027/FINAL_AUDIT.json`。

必要免费修复只改三文件：Terra profile显式覆盖固定逻辑模型；preflight在准备阶段纯构造并验证生产relay配置；增加3个回归。3项修复前2 error/1 failure、修复后3/3通过，包含真正CredentialRelay向本地假上游转发Terra并闭合账本，以及坏relay配置在admission前拒绝。完整启动/宿主/profile测试Win82项（6跳过）、Linux82项（5跳过），其余通过。原任务、路由、额度、权限及Native ELF不改。

确认初始0用量且资源全部结清后，r2使用新鲜身份继承同一个尚未执行窗口的启动授权。没有重放旧身份，没有增加第二次付费窗口额度。实际r2开始真实推理后未重启或再换身份。

## 身份与预算

| 项目 | 实际值 |
| --- | --- |
| 运行身份 / Trial | `tb173-autonomous-e2e-terra-r2-20261027` / `live-database-cutover__ucGQknN` |
| TaskId | `adc38c4a-fd58-4d31-ab9f-8fd445b0e381` |
| RunId | `61c43307-3016-48ce-a080-512e8ca87aad` |
| 模型 / reasoning / 请求档位 | `gpt-6.1-terra` / high / priority |
| plan SHA256 | `fe3bc416d2c304975d6cbf3b2a9c0d476528a1008b51467ff92a4a48eafe1bad` |
| Native ELF SHA256 | `1ce4c796e15363dd95af754a9d3d0475e83b6d0066372f15108897f12d0bd218` |
| caps | 400决策、460转发、16M输入含unknown、3,276,800输出、8h Agent/9h host |
| grants / 答复 | 原10 grants；冻结答复配置1条、实际应用0条 |
| checkpoint | 同Run拥有70/400决策、0/2复核；Task active，awaiting_operator_review，OperatorClosureOnly保持 |

r2于北京时间17:20:36交独立宿主，Agent阶段17:21:36.943935至17:32:25.282892；随后原裁判完成恢复/健康门禁。Windows与Linux宿主均exit0，宿主退出不替代Native exit1或业务reward0。全过程没有修改活跃源码、配置、候选、答复或预算，没有应用探针、实时裁判反馈、人工补丁、额外供应商smoke或付费后继。

## 最终用量和证据

| 账本项 | 最终值 |
| --- | --- |
| 转发 / 已知 / unknown | 70 / 69 / 1 |
| 已知输入 / 输出 | 2,195,519 / 25,729 tokens |
| cached输入 | 201,600 tokens |
| unknown输入 / 输出预留 | 156,077 / 24,576 tokens，保留 |
| 含unknown的输入 / 输出占用 | 2,351,596 / 50,305，未超cap |
| 请求 / 已知报告档位 | 70次priority / 69次default |
| 终态 | receipt/ledger已关闭，active_calls0，无账本写入失败 |

第70条请求SHA为`eec9aac4e300fd55579c6dfc823ffceac9b5300e7322f7d593e36ebfeb109797`，没有重试。Native有70个model_used事件，最后一个`usage_identity=unknown`，usage为null而顶层0仅是占位，不能按0收费解释。审计将69条observed事件与69条完成账本对齐，单独保留未知事件及预留。用户随后反馈额度已刷新，不改变此未知记录，也不复活已终态Native。

只读重复审计覆盖70份Native请求、90次Core参数摘要和公开/私有副本：14次精确参数重复；18次显式poll，排除后72调用中5次重复。18次成功fs.read中5次同版本区间重叠，共197行；阈值512字节以上的完整回执重复额外可见52,927字节。参数重复、缓存报告和可见字节不直接等于冗余副作用、可安全删除或账单节省。本窗没有配对对照或真实费用因果结论。

模型注册了compat、migration、performance、startup四个验收范围，仍是提案；它没有报告ready，实际消费者验收尚未完成。私有采集CAPTURED、command_exit_observed=true，但source_quiescence_proven=false、may_restore=false，不提供恢复或重放授权。pg_restore列表仅在原Agent/裁判结束后，以固定镜像、network=none和只读挂载读取交付归档，没有重跑裁判或探测应用。

[终态审计](../../experiment-evidence/tb173-terra-recovery-execution-20261027/terminal-audit.json)、[重复审计](../../experiment-evidence/tb173-terra-recovery-execution-20261027/terminal-repeat-audit.json)、[最终receipt](../../experiment-evidence/tb173-autonomous-e2e-terra-r2-20261027/provider-receipt.json)、[原裁判stdout](../../experiment-evidence/tb173-autonomous-e2e-terra-r2-20261027/jobs/tb173-autonomous-e2e-terra-r2-20261027/live-database-cutover__ucGQknN/verifier/test-stdout.txt)保留实际结果。没有CTRF就不补造18项表格。

## 收尾与后续边界

60项终态核对通过：原reward/健康门禁、Native失败/未知事件、ledger/receipt、预算、checkpoint、原40文件/ELF/grants/controller/答复、源冻结、公开/私有副本和两宿主退出。已导出移除`ContextAgent-E2E-ba7134e1697a178f31ad615f`完成调度，并删除heartbeat `tb173-terra`；候选、容器、unknown和旧封存保留。实际窗口执行证据独立封存，入口为`tb173-terra-recovery-execution-20261027/FINAL_AUDIT.json`。

本窗已结束。额度刷新不能恢复已退出的同一Native/Runtime，更不能自动重放未知请求。后续按用户最新要求，Terra推理强度由high降为medium；新的实际窗口需要新鲜身份和独立准入，当前结果和high配置不改写。本次没有继续发起供应商请求、修改旧候选或补跑原裁判。
