# TB80 活动操作与重复优化后完整自主复测

本窗由用户明确授权：继续执行完整测试。首 Runtime typed focus seq3，上海 2026-10-10T08:50:48.083+08:00。

- TaskId：1d0a7a24-fcb7-427d-bc54-7a7971d201ce；RunId：e4de546b-7f93-4eee-8828-999047b58606；Harbor trial：live-database-cutover__YG9rPdY。三者分别核对，不用Host/PID代替任务身份。
- 运行窗：target/tb80-autonomous-e2e-operation-repeat-20261010。
- Windows Task：ContextAgent-E2E-8f763282b4a7aefe44014a57；Linux unit：context-agent-e2e-8f763282b4a7aefe44014a57.service。Host不可重启或重放该已admitted身份。
- 原题40文件、controller7文件、grant10规则（仅新窗有效期不同）、原collect5路径与TB79一致；从原始环境开始，无旧候选、Runtime/checkpoint、DB、裁判反馈或人工修复导入。
- 新ELF74287944字节/SHA 9ed588978681ce42c4fe03b455883769b8ddb8de2922bb85460620e57c29f5d8；517 Cargo/Rust源码manifest SHA c92537e9a61380c01064d1ab466610f25330c5e5bf202323fe7d9042e759617f；plan SHA 3487eca71c04b3cd6819920d9fe73a6ea3357a352e1630628bf5975c4e2fff39。构建前后源码核对，无漂移。
- 固定gpt-6-luna Responses max、maintenance0、400决策/460转发/16000000 input/3276800 output（包括未知预约）/28800秒。沿原durable纯推理完整缓冲零交付重试许可，不扩预算、不自动重放未知副作用。
- 启动前实际Docker45容器/47卷/12网络，完整清单在[新窗资源基线](../../../target/tb80-admission-20261010/docker-before.json)。旧资源及历史未知保持。

## 最终结果

FINAL_AUDITED_GRADED_FAILED。原题、原裁判单窗复测已结束，原reward=0，实际CTRF为18项：15通过、3失败。首focus至最后typed失败跨度21,437.916秒（5小时57分17.916秒），393次model started/used、1474次tool started/finished全部配对，397次供应商转发。

终止是本地relay的input预约准入围栏：已结算15,464,554 input＋保留未知423,710=15,888,264，距16M上限剩111,736，下一次请求被拒绝；Native显示不可重试HTTP429并exit1。最终逻辑决策的ModelUsed是unknown/attempts0，未新增上游转发或第四笔付费未知预约。不是上游鉴权拒绝，也未超预算。Windows/Host/Harbor退出0仅表示收尾链结束；Harbor记录NonZeroAgentExitCodeError，不能替代Agent或业务通过。

最终同Task checkpoint可得、全封套校验通过；持久Task实际仍active，OperatorClosureOnly，terminal_commit=false、completed=[]。Native摘要awaiting_operator_review不另建任务真相。checkpoint_saved/event_drain_complete=true；runtime_actor_closed=false，取消ACK是no_active_turn。不得据此声称Task完成、恢复许可或全部业务副作用已收尾。

## 原裁判与自修

- Stage A记录write_attempts=1,073,746、read_attempts=5,365,444、readback_attempts=880,623；hard/transport/write/read/readback失败均0，白名单4xx为6。它只覆盖原负载观察的那段运行。
- 恢复后的Stage B：latency测试中POST /orders和GET /search/reviews均0/60成功；analytics测试POST /orders返回500；search正确性测试GET /search/reviews返回500。没有据此虚构p95数值。候选的依赖、启动版本和全需求验证仍未收敛。
- Agent自行观察首次migration session exit1，修复CDC JSON键bytes问题，并在同Task再次运行，stdout报告已有迁移完成、追到新binlog坐标。Root未插入应用probe或修复；该stdout不替代独立一致性/最终业务通过。
- 供应商194→195、345→346、350→351三次按原许可恢复：完整缓冲、失败响应零交付、durable failed metadata及retry evidence早于terminal ledger，后继准入更晚、请求SHA相同。未知预约423,710 input/73,728 output全部保持；恢复不是未知账单已结算。

## 与TB79比较仓库Agent

|实际指标|TB79|TB80|
|---|---:|---:|
|typed自主跨度|4h35m26.984s|5h57m17.916s|
|model started|321|393|
|工具start|1052|1474|
|失败ToolResult|78|124|
|完整参数额外重复/占工具start|301 / 28.61%|514 / 34.87%|
|排除session后的参数重复率|24.81%|27.29%|
|成功fs.read|344|521|
|同revision/实际行范围额外读取|193|293|
|真实session|16|3|
|Git status/diff请求|23|43|
|Git缺失后省去重复子进程|0|41|
|Context search/fetch/admit|6 / 21 / 0|6 / 44 / 0|
|原裁判通过/总数、reward|16/18、0|15/18、0|

整体重复未改善。514次中163次来自process.session参数重复，合法长任务轮询不能直接当浪费；排除它们后比例仍上升。fs.read完整参数额外重复237次，body-visible-current189次、checked-fresh153次、needs-revalidation117次；这些是观察分类，不能逐项冒称无用读。process.run完整参数重复34→1是窄指标，脚本参数变化不等于逻辑步骤不重复。

43次Git请求中2次原诊断、41次当前缺失复核复用，复用不启动Git且exit_code=null；旧失败的语义未假装解决。三条session为首次迁移、持续复制、PG shadow；没有重复start guard触发，不能把16→3归因于guard，也不能宣称所有投影已被模型消费。最后复制/shadow的typed状态是历史running；进程journal最终退出码null，非自然成功或源静止证据。

44次Context fetch全部带created_context_turn/created_tick及currency=not_revalidated；access_fetches=1是打戳口径，不是API次数。6次Context search均无descriptor；六次缺item_id、三次next_action超过200字符、两次session ID抄错仍出现。此次没有观察到新进度角色误投建议触发，不能声称所有参数错误已解决。最终TaskAnchor acceptance_criteria/acceptance_coverage为空、verification_revision=0，open_loops仍有语义、性能、切换和无MySQL冷启动。

下一切片值得关注预算余量与预留反馈、长回合重复收敛，以及需求—样本—部署版本/冷启动验证覆盖。这是实际轨迹提出的方向，不是本窗自动实施或追加付费测试。单窗不同自主轨迹不能证明降token或费用因果；maintenance0和所有原围栏保持。

## 最终证据与资源

独立[最终审计](TB80_FINAL_AUDIT_20261010.md)及[审计JSON](TB80_FINAL_AUDIT_20261010.json)已保存：16份当前保留checkpoint全封套、5条authority journal校验/连续序列、984份private capture原件与副本SHA、内容寻址artifact SHA、全部397逐尝试记录与预算核对。CAPTURED仍may_restore=false、source_quiescence_proven=false。Native child exit后drain marker return_code1、drains_complete=true、errors=[]，prefix+tail各流合计上限1MiB；不证明Core ACK/Task完成。

实际Docker从45容器/47卷/12网络变为50/51/13，旧ID/卷/网络缺失均0；未删unknown匿名卷。517源码、ELF、plan、原40题/7controller/10grants/5collect冻结核对保持，64份历史受保护报告SHA未变；历史未知和资源全部保留。参考费用USD7.87736552仅来自本窗receipt，非Plus invoice，CPAH内部retry费用不完整，未知预约未冲销。

Root运行期间无代码/候选/配置/预算修改、应用probe、重放、kill/restart/恢复或资源清理。最终审计完成后已通过app删除tb80触发，监督已停止；仅此一窗，不自动新预算、身份、恢复或成功循环。tb70至tb75七项保持PAUSED，tb76至tb79已删除不复活。[机器记录](TB80_OPERATION_REPEAT_AUTONOMOUS_RETEST_20261010.json)已FINAL_AUDITED，compact helper不覆写。
