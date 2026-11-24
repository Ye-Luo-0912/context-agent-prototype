# TB113 同题同裁判单次付费复测终态审计

2026-10-19，identity `tb113-autonomous-e2e-terminal-stream-20261019`，trial `live-database-cutover__8rZKfck`。本次授权新窗已结束并审计，原裁判实际执行、reward0.0；实际交付和Runtime持久任务均未完成。Runtime provider_transport/exit1，host/Harbor exit0不等于成功。没有重放、补跑或自动付费后继。

## 断流与已修机制

8个模型请求轮，7个完整有效响应，11次gateway转发含3次传输重试。第7个逻辑请求的第7笔转发断流，同body第8笔重试成功；第8个逻辑请求对应9/10/11三笔都断流，达到单请求2次重试上限，最终HTTP423 / retry_request_limit。这削弱了“每次遇到某一请求形状就确定性失败”的解释，但不能排除其他上下文或服务因素。

4个失败尝试都有完整SSE error / request_timeout / stream_incomplete；本窗本地归因responses_terminal_failed，response_terminal_event=error、stream_end_reason=terminal_event、upstream_eof_seen=false，说明完整错误帧已立即结束读取，未继续等EOF。Runtime原始failure中现有 `relay_stop_reason=retry_request_limit`。TB112两项本地修复在这一次付费窗得到对应机制证据；**上游为何提前结束仍未知，未证明供应商/代理可靠性改善。**

转发器用量库另有对应11条记录（7成功4失败、同auth_index哈希），作为TB114只读诊断旁证，未作为发票。未知尝试为7/9/10/11，输入585,649、输出98,304预留继续保留。已知输入65,264（含cache20,224）、输出6,302。完整24条hash链ledger为opened1/admitted11/finished11/closed1，7笔known settlement与4笔finished usage_unknown逐项和receipt一致，active0、admission_closed=true，完整账本不等于完整用量。按logical_request_index及retry flags/chain核对，不仅按body hash分组；11是本地gateway转发边界，不当实际供应商账单调用数。

## 原成绩、实际交付与持久Task

原separate verifier已在agent退出后实际运行，reward.txt和Harbor trial verifier_result一致为0。收集的API patch0字节，fs.write/edit.patch调用0；新MySQL-less容器启动因MYSQL_HOST依赖失败，Gunicorn boot失败、90秒health未达标，未进入18项套件、无CTRF。因此18项结果缺失，不能记为实测0/18。客户results.json流量统计不是18项验收，也不能代替迁移完成。

最后checkpoint长度及SHA256有效；TaskId `de84e2c7-2879-4f39-9027-fd0557996736`，status active、completion_policy operator_closure_only、task_state awaiting_operator_review、terminal_commit false、task_completed false。仅校验原件，没有恢复执行；普通final/exit0/budget finalization不当持久完成。

## 完整重复对照

| 窗口 | 模型请求轮 | 工具调用 | 精确额外重复 | 比率 | 同版本范围读重复 |
|---|---:|---:|---:|---:|---:|
| TB95 | 400 | 786 | 256 | 32.57% | 202 |
| TB96 | 400 | 1255 | 526 | 41.91% | 348 |
| TB97 | 400 | 940 | 360 | 38.30% | 324 |
| TB100 | 400 | 1140 | 389 | 34.12% | 347 |
| TB103 | 400 | 716 | 212 | 29.61% | 183 |
| TB108 | 15 | 25 | 1 | 4.00% | 1 |
| TB111 | 6 | 16 | 0 | 0.00% | 0 |
| TB113 | 8 | 15 | 0 | 0.00% | 0 |

本窗15工具：capability.manage1、fs.list2、fs.read8、process.run4；精确参数额外重复0，成功同path/revision/start_line/end_line读取重复0（8个成功读均有版本身份）。poll0，因此排除process.session action=poll后仍0/15。指标为tool+canonical JSON参数sum(count-1)，渲染命中仍计工具调用。TB113/TB111/TB108从完整原轨迹重算，更旧TB95/TB96/TB97/TB100/TB103仅保留TB103报告聚合，旧target已清理无法重算。三个新短窗都没有API交付，不能用8轮15工具证明相对400轮的重复改善或因果。

## 锁、范围与冻结

700源码/ZIP/9控制器/新ELF、40原题及官方commit `452bf305c6daa62fc59061d22133a7cbc7c1572e` / tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`和原任务/裁判/缓存镜像逐ID核对。实际Harbor配置按schema归一与准入make_config匹配；原gpt-6-luna/responses/max、提示/权限/400决策460转发16M输入3276800输出8小时及v5 60/2/unknown3/headroom1与TB111完全相同，无策略变更。ELF `dddfdce553dcc399745c6b2760f17209848de142afe1e3d472221ed10746302e`。

本窗180运行/Windows原件已冻结在experiment-evidence/tb113-terminal-stream-retest-20261019/terminal-evidence-manifest.json。准备/源码/账本/冻结全在target外。TB111166+32和TB108361逐SHA保持，TB107及旧报告保持；TB111三笔、TB10882笔、旧TB95四笔/TB97一笔/TB100十笔unknown与.NET意外live真实调用/token/账单unknown独立保留，不退预留、不重放。旧原轨迹缺失不冒充已恢复。

本次终态只读hash/accounting/checkpoint/裁判原件审计，控制消息0、应用探针0、额外推理0；未重新运行全仓CI、恢复候选或重跑裁判。本次监督已在审计后删除并停止，已移除结束的本次计划任务定义，保留原件/容器/网络；不创建后继。关于代理的TB114调查仅只读本机配置与日志，不影响本窗参数。
