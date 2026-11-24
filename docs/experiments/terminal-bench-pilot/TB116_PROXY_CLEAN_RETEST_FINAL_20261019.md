# TB116 清理10808残留后同题同裁判单次付费复测终态审计

2026-10-19，identity `tb116-autonomous-e2e-proxy-clean-20261019`，trial `live-database-cutover__GoxQ3cY`。已终态并完成只读审计：**原reward0.0，实际业务交付和Runtime持久任务均未完成。** Runtime provider_transport/exit1；host/Harbor exit0只是宿主与裁判流程结束，不等于Agent成功。没有重启、重放、人工反馈、补跑或自动付费后继。

## 清理效果及本窗失败链

TB115已移除本轮拥有进程及新子环境中的HTTP_PROXY/HTTPS_PROXY/ALL_PROXY=loopback10808；用户/系统持久环境原本无10808。7890/NO_PROXY及API入口保留。运行中仅用/proc和docker top只读元数据核对，host PID806及容器agent-tui PID3287代理环境均为空，10808为0，未执行候选探针。既有Codex父进程保留旧env内存副本需正常重开这一限制仍按TB115说明，不冒充所有运行程序都已更新。

本轮仍失败，说明清理没有解决此次上游不完整流；不能把本轮错误归因于10808进入测试host/model进程。也不能仅凭此单窗确定是代理节点、网络还是供应商内部问题。入口依旧Agent→专用relay→本机8317反向API中转→现有7890出站，未切换eval.env远端入口，不把“API层”和“出站代理层”混同。

8个模型请求轮、7个完整有效响应，10次gateway转发含2次传输重试。前7笔完成，第8逻辑请求对应尝试8/9/10，三次均收到HTTP200 SSE error，request_timeout / stream_incomplete，缺少response.completed；耗时约14.5/11.1/8.9秒，未触及1500秒idle或1800秒absolute限制。最后达到单请求重试2次上限，relay HTTP423 / retry_request_limit，Runtime failure明确保留该原因，任务停止。每个失败local_error_code=responses_terminal_failed、response_terminal_event=error、stream_end_reason=terminal_event、upstream_eof_seen=false，完整错误帧立即结束本地读取；未继续等待EOF、未执行部分输出、未假装完成。

## 用量与完整账本

原22条hash链ledger逐行有效：opened1、admitted10、finished10、closed1，admission关闭、active0。10笔receipt的request hash/logical_request_index/chain/reservation/retry flags与admission逐项一致，state/known usage/status/terminal/code/stop与finished记录逐项一致。按8个logical_request_index分组并核同body、chain0/1/2与flags，2次重试独立于模型轮次。7笔known settlement和3笔finished usage_unknown均核对，完整账本不等于完整用量或真实供应商发票。

已知输入65,313（含cached9,344）、输出1,678。未知尝试8/9/10每笔输入预留88,271、输出24,576；合计输入264,813、输出73,728继续保留。输入已知加预留330,126，余15,669,874；输出已知加预留75,406，余3,201,394。未耗尽外层预算。未知实际token/费用与发票仍unknown，不退预留、不冲销或重放。provider-current是最后一次进行中快照，终态以关闭的provider-receipt与closed ledger为准，不能用旧snapshot relay_closed=false误判仍在途。

## 原裁判、实际交付与持久Task

原separate verifier在Agent退出后实际运行；reward.txt与Harbor trial verifier_result一致为0。收集API patch0字节，fs.write/edit.patch调用0（本窗确有3次process.run，不能说没有执行任何程序）。test-stdout报告Empty agent patch，api.log确认MYSQL_HOST依赖导致Gunicorn worker boot失败；无MySQL新容器的90秒health失败，未进入18项套件，无CTRF。因此18项明细缺失，**不能写作实测0/18**。客户results.json仅为流量统计，不能替代迁移交付或裁判18项。

TaskId `13d180a6-3d4c-45ae-88d6-970ce434d392`，RunId `a62b51c8-ae88-4f65-b9c4-67a76863e0e6`。最终checkpoint原始payload长度和SHA有效，Task status=active、completion_policy=operator_closure_only、task_state=awaiting_operator_review、terminal_commit=false、task_completed=false。校验原件而未恢复执行；普通final/exit0/budget finalization均不当持久完成。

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
| TB116 | 8 | 17 | 0 | 0.00% | 0 |

TB11617工具为capability.manage1、fs.list3、fs.read10、process.run3；精确重复0/17，同path/revision/start_line/end_line成功读取重复0（9成功读均有版本身份），poll0，排除poll后仍0/17。指标tool+canonical JSON额外重复sum(count-1)，渲染命中仍算调用。TB116/TB113/TB111/TB108从完整原轨迹重算；更旧TB95/TB96/TB97/TB100/TB103仅引用保留的TB103报告终态聚合，旧target已清理不能重算。

本窗只有8轮且无API交付，不能用0重复率证明相对旧400轮的重复问题已经改善；也不能从单窗证明清理10808带来/没有带来全部效果。能确认的是本窗无该残留进入host/model环境，仍出现同类gateway不完整响应；2次传输重试不是2次模型决策或工具重复。

## 源码、配置、旧证据及冻结

原题40文件、官方commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`及原任务/裁判/缓存镜像逐ID匹配。700源码/ZIP条目和原始字节、9控制器源与副本、runner/host/Windows launcher/Compose、plan/grants/实际config启动锁通过。源码相对TB113为0变更，ELF精确复用 `dddfdce553dcc399745c6b2760f17209848de142afe1e3d472221ed10746302e`，本窗没有新构建，不虚报为新编译。

实际Harbor配置按同schema展开与make_config及启动字节一致，fixed_policy与TB113相同；gpt-6-luna/responses/max、原提示/权限/400决策460转发16M输入3276800输出8小时、v5全局重试60/每请求2/unknown3/headroom1保持。仅正常身份/路径/授权有效期字段变化，入口不变。免费验证为TB115干净子环境provider195/checkpoint2、模型列表非推理GET和本窗ABI/schema/真实双角色构造/hash，不当全仓CI、完整Runtime验收或真实任务成功。

本窗176运行/Windows原件已冻结在experiment-evidence/tb116-proxy-clean-retest-20261019/terminal-evidence-manifest.json，账本/源码/ELF/捕获/checkpoint/裁判原件全在target外。TB113180运行+34准备、TB111166+32、TB108361、TB1159清理原件及TB107/历史报告逐SHA保持。旧TB1134unknown输入585649/输出98304、TB1113笔234768/73728、TB10882笔15600370/2015232、更早TB95四笔/TB97一笔/TB100十笔及.NET意外live实际调用/token/账单unknown均独立保留；旧target证据缺口不冒充恢复。

本次只读终态源/hash/账本/原裁判/checkpoint审计，控制消息0、应用探针0、额外推理0；未进行候选修补、运行恢复、裁判重跑或新的付费窗口。监督已删除并停止，无重放/补跑/付费后继。本次监督已在审计后删除并停止，已移除结束的本次计划任务定义，保留原件/容器/网络。
