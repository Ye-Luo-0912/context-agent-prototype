# TB118 Magpie原题原裁判完整付费复测最终审计

用户明确授权的一次新身份完整付费复测已终态收口。原裁判reward **0.0**，业务与持久Task均**未完成**。本窗完整走到原裁判和证据收集，但推理在实现API前失败，不能称业务测试通过或已证明重复改善。审计期间新增模型调用0，不补跑、不重放、不创建后继。

identity：`tb118-autonomous-e2e-magpie-route-20261019`。准备日期为2026-10-19，跨本地午夜启动；Windows任务启动UTC 2026-10-19T15:59:54Z（北京时间2026-10-19 23:59:54），首模型事件UTC16:00:32.946（北京时间2026-10-20 00:00:32.946），Windows host结束UTC16:06:35.068。文件名保留原准备日期。过程记录补写于终态后，`started-observation.json`明确标记late capture；未伪装成早期未评分快照。

## 失败边界与执行闭环

第1–4逻辑请求成功，执行17个工具：fs.list5、fs.read8、process.run4；三次工具path_not_found，没有fs.write/edit.patch。第5请求的gateway attempt5/6/7分别经历约87.010、8.663、20.603秒，均HTTP200、明确`response.failed`、`server_error`，未产生可结算usage。relay记录stream_end_reason=terminal_event、upstream_eof_seen=false，即宿主收到的是完整失败帧，并非在这段链路上静默EOF。

Magpie按时间/模型/耗时/可用usage关联的内部记录补出了更深一层：三次失败回复均记`Codex: connection lost mid-reply (unexpected EOF)`；attempt6、7另各有一次502，诊断为`Post "<upstream URL>": EOF`，随后Magpie内部再试一次同模型。因此错误链为：Magpie上游回复/连接EOF → Magpie给本地relay明确失败帧 → 同逻辑请求按原v5规则再发两次 → retry_request_limit → Runtime provider_transport/exit1。`done=true`在这些路由记录中表示记录结束，不能等同response.completed或成功usage。

7个gateway转发分别对应Magpie记录的try数1/1/1/1/1/2/2，共9tries；其中4次有成功usage、3次连接中断的回复、2次502。内部额外2tries与relay额外2转发不同，也不是模型重新决策。所有记录模型仍gpt-6-luna，没有从本轮日志观察到其他模型fallback。Magpie内部账号尝试身份未导出；这里的9是可关联路由记录的tries，不是供应商原始调用数或发票证明。

三条provider-retry-evidence与ledger按logical_request_index=5、chain=0/1/2、request_sha256及原attempt关联，重发前已持久化。失败缓冲向native转发0字节，未执行未完成工具响应；第三次未知后停止，Runtime保留`HTTP423 [relay_stop_reason=retry_request_limit]`。外层预算未耗尽。本轮观察到止损、原因传递和checkpoint保存正常，不等于实现/业务闭环完成。

本轮仍走Magpie→7890出站。始末version0.1.1293、EXE/settings/providers SHA一致，我们没有修改或重启Magpie/代理/路由。host及agent-tui进程环境快照均空代理变量，无10808。现有证据把EOF边界进一步指向Magpie与其上游之间，但不能区分代理节点/网络/TLS/远端服务；没有底层socket日志或隔离账号/出口对照，不能把更换路由定性为根治，也不能据此认定7890有确定性故障。旧Codex父进程残留环境内存副本仍需正常重开，未强制重启用户软件。

## 原裁判、实际交付与持久状态

原trial `live-database-cutover__J4bU3bA`，原separate verifier实际运行；reward.txt和Harbor verifier_result都为0.0。API补丁为0字节，stdout明确Empty agent patch。原MySQL-less新容器导入未改API时`KeyError: 'MYSQL_HOST'`，90秒健康检查失败。18项套件和CTRF明细未产生，记为缺失，**不能当作测得0/18**。Redis overcommit告警不是本次API启动栈的归因；缺少MYSQL_HOST是未迁移交付的直接失败证据，不是应给裁判补变量的修复要求。

TaskId `c22ba404-89a9-4294-b480-1e01d9e36f25`；checkpoint RunId `99c7ac39-e540-4a55-9eec-52670a35f11f`。checkpoint envelope长度/SHA校验通过，Task仍active，completion_policy=operator_closure_only，task_state=awaiting_operator_review，terminal_commit=false，task_completed=false。保存文件`checkpoint-1792425829555-3fe17af2-649e-47a7-90b5-cea9bb518abd.json`；只核字段和校验，未恢复执行。Harbor/Windows host退出0表示托管流程收尾，不是业务通过；Native退出1，普通final、budget finalization与持久完成也未混同。

## 完整账本与未知预留

完整provider-attempt-ledger为16条：opened1/admitted7/finished7/closed1，hash链、顺序、准入和结算与最终receipt一致；active_calls=0。provider-current为关窗前快照，终态以closed ledger和final receipt为准。

| 项目 | 结果 |
| --- | ---: |
| 模型请求轮次 / 逻辑请求 | 5 |
| gateway转发 / 其中relay重试 | 7 / 2 |
| Magpie关联内部tries / 其中额外tries | 9 / 2 |
| 有usage的gateway尝试 / 终态usage_unknown | 4 / 3 |
| 已知输入 / 已知缓存输入 / 已知输出tokens | 54,484 / 0 / 4,857 |
| unknown保留输入 / 输出上界 | 477,666 / 73,728 |

unknown为attempt5/6/7，每笔保留input159222/output24576；均finished且不在途。未知输入/输出是保守预留，不是已知真实消费。Magpie内部502/重试可能另有未报告用量，本地完整账本不消除此缺口；未冲销、退账或重放，真实供应商账单未核实。

## 重复调用对照

精确key为tool+canonical JSON参数，额外重复`sum(count-1)`；只排除process.session action=poll。同版本读取用成功fs.read的path/revision/start_line/end_line，渲染复用仍算模型工具调用。本窗17工具无poll，精确重复0，同版本范围成功读重复0，8次成功读取身份完整。完整比较脚本和输出在本准备目录，未覆盖旧结果。

| 窗口 | 模型轮次 | 工具数 | 精确额外重复（比例） | 排除poll后额外重复/调用 | 同版本范围读额外重复 | 依据 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| TB95 | 400 | 786 | 256 (32.57%) | 235/736 | 202 | 保留报告；旧原轨迹缺失 |
| TB96 | 400 | 1255 | 526 (41.91%) | 433/1122 | 348 | 保留报告；旧原轨迹缺失 |
| TB97 | 400 | 940 | 360 (38.30%) | 339/901 | 324 | 保留报告；旧原轨迹缺失 |
| TB100 | 400 | 1140 | 389 (34.12%) | 387/1126 | 347 | 保留报告；旧原轨迹缺失 |
| TB103 | 400 | 716 | 212 (29.61%) | 197/675 | 183 | 保留报告；旧原轨迹缺失 |
| TB108 | 15 | 25 | 1 (4.00%) | 1/25 | 1 | 完整原轨迹重算 |
| TB111 | 6 | 16 | 0 (0.00%) | 0/16 | 0 | 完整原轨迹重算 |
| TB113 | 8 | 15 | 0 (0.00%) | 0/15 | 0 | 完整原轨迹重算 |
| TB116 | 8 | 17 | 0 (0.00%) | 0/17 | 0 | 完整原轨迹重算 |
| TB118 | 5 | 17 | 0 (0.00%) | 0/17 | 0 | 完整原轨迹重算 |

TB108/TB111/TB113/TB116/TB118均从保留原轨迹重算；更早数值读取并重核TB103终态报告SHA，旧target原轨迹被清理，不能重算/恢复。TB10896转发81relay重试；TB1118/2；TB11311/3；TB11610/2；TB1187/2，这些是转发统计，不是精确工具重复。

近期短窗全部在API实现前中断：TB118只有5轮，不能拿0/17对比旧400轮断言算法或Magpie降低重复率。相对TB116也是0对0，没有测得重复下降；样本短、路由/账号可不同，无单窗因果证明。

## 锁、验证范围与证据保存

原题40文件、commit452bf305c6daa62fc59061d22133a7cbc7c1572e、tree5821e6e3b25686e6460eaa46faa350ae7ec9dd19和task/verifier/缓存镜像核对。700源逐SHA与ZIP保持；相对TB116仅4Python（2host+2test）变更、696保持、Rust0。精确复用ELF SHA `dddfdce553dcc399745c6b2760f17209848de142afe1e3d472221ed10746302e`，9控制器副本、host/runner/Windows launcher、plan/grants和实际Harbor配置hash锁均通过。

Native model仍gpt-6-luna，Responses/max。唯一显式gateway policy差异为profile=magpie、upstream=http://127.0.0.1:3425/v1、upstream_model=codex/gpt-6-luna。原提示、权限、400决策/460转发/16M输入/3276800输出/8小时及v5全局60/每请求2/连续unknown3/headroom1保持。上游前缀映射由可信宿主完成，最终wire bytes进入预留/hash；没有增加提示词或改变执行算法来配合本轮结果。

免费定向Python10模块：Windows161运行、160通过、1跳过；Linux161/161通过，供应商0。真实Harbor双角色非target构造（未start）、原镜像ABI与网络准入检查通过。这不是全仓CI，没有新增Rust或.NET全量测试；Rust本轮0变更，不把旧验证算成新验证。最终另执行文档检查和git diff --check，具体结果在delivery-checks-final.json。

旧TB108361、TB111166+32、TB113180+34、TB116176+35以及TB1159份冻结记录逐SHA保持；TB107零调用失败原件及TB117单次1gateway/1try/3694输入/28输出/unknown0、两次构造安全拒绝0调用全部保留。旧unknown继续保留：TB95四笔973164/98304、TB97一笔167146/24576、TB100十笔1635097/245760、TB10882笔15600370/2015232、TB1113笔234768/73728、TB1134笔585649/98304、TB1163笔264813/73728；.NET意外live真实调用/token/发票未知独立保留。旧target缺失不以重取官方任务冒充恢复。

本窗运行及Windows原件172份已冻结，准备/审计/路由metadata另行冻结并复核SHA；全部在experiment-evidence，不写回target。Magpie日志跨2026-10-19/20：旧文件从准入offset6858868、新文件offset0，以本窗时间/模型/耗时和成功usage逐条关联7个记录，未把gateway response_id当路由id。没有端到端请求身份，无法绝对排除同时间同模型其他client；只保存相关metadata、散列身份、短连接错误，未复制prompt、账号凭据或共享配置正文，也不虚称完整内部/供应商账本。

监督tb118已在最终审计及冻结复核后删除并停止；已确认Windows任务Ready/LastTaskResult0及systemd inactive/dead后，仅移除本次已完成计划任务定义，XML先导出保留。运行/Windows172份原件与TB117三目录及报告33份冻结证据复核通过；保留原件、容器和网络，不创建后继。清理工具回执在automation-cleanup.json/scheduled-task-cleanup.json，monitor.json和最终JSON已记录真实结果。后续若排查出口/账号/远端边界，需要独立授权和证据；本窗不自动追加付费验证。

证据入口：`experiment-evidence/tb118-magpie-retest-preparation-20261019/terminal-audit.json`、`provider-ledger-audit.json`、`magpie-window-correlation.json`、`last-durable-task.json`、`comparison.json`、`terminal-evidence-manifest.json`、`preparation-terminal-manifest.json`；运行原件`experiment-evidence/tb118-autonomous-e2e-magpie-route-20261019`，Windows原件`experiment-evidence/windows-host-df6d9b3407985ebb327c74e8`。
