# TB80 独立最终审计

状态FINAL_AUDITED_GRADED_FAILED；原reward=0，CTRF18项15通过3失败。审计读取结束后的原文件，未恢复checkpoint、未调用供应商或候选应用。机器逐项证据见[审计JSON](TB80_FINAL_AUDIT_20261010.json)，行为比较见[主报告](TB80_OPERATION_REPEAT_AUTONOMOUS_RETEST_20261010.md)。

## 身份、退出与预算

原admission/host-admission/host-started/host-launch-result及plan SHA匹配；Windows Task ContextAgent-E2E-8f763282b4a7aefe44014a57为Ready，Get-ScheduledTaskInfo LastTaskResult=0，原windows-host-exit=0。Linux unit context-agent-e2e-8f763282b4a7aefe44014a57.service、uid1000、restart=no。首focus seq3/time1791593448083：Task1d0a7a24-fcb7-427d-bc54-7a7971d201ce、Rune4de546b-7f93-4eee-8828-999047b58606、trial live-database-cutover__YG9rPdY；不使用Harbor trial.id作为Task真相。

Native failure最后typed seq10556/time1791614885999，exit1/provider_transport/round_budget=false；普通Host/Harbor0未替代业务成绩。原trial exception为NonZeroAgentExitCodeError，原job明确无Harbor后继重试。本地relay input_limit1拒绝未转发的新逻辑请求；余量111,736，累计已结算+未知15,888,264/16M，非超预算。394完成+3usage_unknown共397转发，ledger796记录完整关闭、无损坏、active0。输出已结算1,008,803＋未知73,728在3,276,800内；393决策及21,437.916秒在400/28,800内。

逐次retry evidence及terminal/admitted ledger顺序、相同body SHA、失败零交付、原durable纯推理许可均核过。未知attempt194/345/350预约分别140,072/141,111/142,527 input，均24,576 output；全数保留。Native最终unknown/attempts0是本地拒绝记录，不增加供应商未知预约。参考USD7.87736552、cached_input905,728来自receipt，不是账单或缓存因果证明。

## 持久证据完整性

当前保留16份checkpoint均两行完整封套，payload长度/SHA、version4、同Run同Task核对通过。原31次checkpoint_durable是事件计数，不等于当前保留文件数。最终文件checkpoint-1791614886372-8a439c2f-7dd7-4b41-9480-3f7f7b2ffdb2.json，snapshot_sequence31、event_cover_seq10557；Task active、operator_closure_only、completed=[]、terminal_commit=false、unresolved_ack_debts=[]。Native摘要状态不覆盖持久Task；无Task完成或恢复许可。

5条authority journal逐行原始内层字节SHA与连续seq通过：broker-reservations63、operations4478、process-effects1014、remote-effects0、workspace-effects42。operations最后seq4478与最终authority一致。process journal按顺序配对507spawn/507exit，无未配对记录；复制及shadow的最终exit_code=null，不能以退出记录冒称自然成功或全部派生进程/DB源静止。

private capture共984文件/105,175,807字节，逐文件大小及SHA、源文件与副本一致；最终checkpoint副本与原件一致。CAPTURED无失败、command_exit_observed=true，may_restore=false、source_quiescence_proven=false。native marker return_code1/drains_complete=true/errors=[]；stdout0字节，stderr1325观察字节，prefix+tail各流总上限1MiB核过。marker由正常Native收尾路径生成，校验不是恢复/join/Core ACK试验。

503份内容寻址artifact共1,107,881字节，文件名SHA核对通过，具体文件数/大小、journal与封套逐项摘要保存在JSON。原run-result/reward/CTRF/test-stdout/receipt/ledger/retry及traffic结果SHA记录齐全。

## 冻结与保留

ELF74,287,944字节/SHA9ed588978681ce42c4fe03b455883769b8ddb8de2922bb85460620e57c29f5d8；517源码manifest c92537e9a61380c01064d1ab466610f25330c5e5bf202323fe7d9042e759617f，冻结副本与当前源码均匹配。plan3487eca71c04b3cd6819920d9fe73a6ea3357a352e1630628bf5975c4e2fff39、grants、原题40文件/controller7文件均匹配冻结SHA。源始环境无旧候选/Runtime/DB/裁判反馈导入，原10grants/5collect未扩大。

实际Docker50容器/51卷/13网络；启动前45/47/12的全部旧容器ID、卷名和网络名保留，missing=[]。新增5容器/4匿名卷/1本窗网络均记录，无Root删除。64份历史保护报告SHA全部匹配；TB79/TB78及更旧未知不冲销、不重放。报告、派生状态更新与自动监督删除不改原runner current/final/receipt。

本审计确认结束证据与边界，不以完整性代替业务通过或长期生产稳定。原StageB失败、工作集重复和验证覆盖限制已如实记录；不自动后继。

最终报告保存且审计完成后，app已确认删除tb80（deleteStatus=deleted），本窗监督停止；未创建后继。

交付检查：`python -B -X utf8 scripts/doc_consistency.py`退出0、13 live docs结构/链接/toolchain通过；`git diff --check -- docs/CURRENT.md docs/NEXT_TASKS.md`退出0。最终compact helper再次运行返回final_preserved=true/writes=0，主报告、STATE和最终审计SHA均未变化；未重跑付费窗或代码测试。
