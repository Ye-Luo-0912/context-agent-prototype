# TB111 原题原裁判完整付费复测：终态审计

2026-10-19，identity `tb111-autonomous-e2e-reliability-20261019`。本次单一授权窗口已终态，原裁判实际执行并给出 **reward 0.0**，实际业务和 Runtime 持久 Task 均未完成。宿主/Harbor exit0 不等于 agent 成功；Runtime provider_transport / exit1。模型阶段约61秒，整次 Harbor 约4分钟。未耗尽预算，也未进行重放、恢复、追加窗口或人工候选修补。

## 失败证据与重试机制

6个模型请求轮、5个完整有效供应商响应；8次真实转发，其中2次为传输重试。按完整18条 hash 链 ledger 核对：opened1、admitted8、finished8、closed1，admission关闭、active0；5笔用量已结算，6/7/8三笔终态usage_unknown，账本记录完整但用量不完整。仅依 body hash 不能定义模型轮次，本次按 logical_request_index=1..6 及 retry flags/chain=0,1,2 逐笔核对。

第6个逻辑请求的三次转发都收到 HTTP200 SSE `error`，上游提示 `request_timeout` / `stream_incomplete`，缺少 `response.completed`；relay记 `responses_terminal_missing`。第8笔达到单请求2次重试上限，receipt/重试journal/settlement记录 `retry_request_limit`，向Runtime返回非重试HTTP423后退出。连续unknown也恰为3，但拒绝原因优先选中单请求上限；不能说已单独验证全部breaker分支。全局60和headroom本窗没有成为限制。Runtime failure只显示 `HTTP 423: `，未显示结构化原因；本次从持久账本核实原因，该可观测性缺口单独保留，未修改运行代码。

v5确实限制了此链故障放大；TB108是96次转发/81次重试/82笔unknown并撞输入预算，本次8次转发/2次重试/3笔unknown即止损。但本次更早停止，不能把少花预算等同可靠性、任务质量或完成率提升。传输上游失败的更深原因未由这些原件隔离。

已知输入32,357（含缓存2,560）、输出713。三笔unknown继续保留输入234,768、输出73,728，每笔输入78,256/输出24,576；unknown实际消耗与账单仍未知。已知加预留输入267,125，距16M上限仍15,732,875；输出已知加预留74,441，余3,202,359。价格仅参考，不核实供应商发票，不冲销预留。

## 原裁判、业务与持久状态

原separate verifier在agent退出后实际运行，reward.txt与Harbor trial verifier_result一致为0。收集到 `artifacts/tmp/agent.patch` 0字节，源码写入0次；原test-stdout报告Empty agent patch、新MySQL-less应用90秒health超时，api.log确认 `KeyError: 'MYSQL_HOST'` / Gunicorn worker boot失败。因此未进入18项套件，没有CTRF/18项结果；**不是实测0/18**。artifacts/tmp/results.json是客户流量计数（fail_count0），不能代替迁移完成或18项验收。

最终checkpoint原始payload长度与SHA256均有效，TaskId `01d79c12-f821-4d7b-8a25-04d7551bdf3c`，RunId `2f520387-ec9b-449d-a6d0-9a5c873d3bbf`。Task status=active，completion_policy=operator_closure_only，task_state=awaiting_operator_review，terminal_commit=false，task_completed=false。未恢复checkpoint或从普通final推断持久完成。

## 重复调用完整对照

精确重复=tool + canonical JSON参数额外次数sum(count-1)。仅排除process.session action=poll；本次poll0，因此排除后仍0/16。成功读取重复按path/revision/start_line/end_line；本次8次成功读全部具有版本范围身份，重复0。渲染命中仍计模型工具调用。工具分布：capability.manage4、fs.list3、fs.read8、git.status1（该git.status有一次process_exit失败）。

| 窗口 | 模型请求轮 | 工具调用 | 精确额外重复 | 重复率 | 同版本范围读重复 |
|---|---:|---:|---:|---:|---:|
| TB95 | 400 | 786 | 256 | 32.57% | 202 |
| TB96 | 400 | 1255 | 526 | 41.91% | 348 |
| TB97 | 400 | 940 | 360 | 38.30% | 324 |
| TB100 | 400 | 1140 | 389 | 34.12% | 347 |
| TB103 | 400 | 716 | 212 | 29.61% | 183 |
| TB108 | 15 | 25 | 1 | 4.00% | 1 |
| TB111 | 6 | 16 | 0 | 0.00% | 0 |

TB111/TB108从各自完整原轨迹重算；TB95/TB96/TB97/TB100/TB103仅引用TB103保存报告的终态聚合，旧target原轨迹已被清理，无法重新计算。TB111在任何写入前、6轮16工具就截断，TB108也在写入前15轮截断；这两个短窗无法证明真实重复问题改善，更不能与旧400轮作因果对照。传输重试与模型工具重复分别报告。

## 原配置、源码与证据锁

原40文件、官方commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`及原任务/裁判与缓存服务镜像逐ID匹配。700源码/ZIP/9控制器/新ELF/runner/host/launcher/plan/grants锁核对通过；实际Harbor配置按同schema展开，集合默认字段排序后与当前make_config一致。原gpt-6-luna/responses/max、原提示/权限/400决策460转发16M输入3276800输出8小时保持；与TB108不同的5个v5重试控制字段在preparation和JSON列明，是本次授权修复，不声称重试策略没变。

新ELF SHA256 `d032f0c99c405620f3032b97bcde02378e0614544abfae7371db2c7355d6fed2`。本次运行及Windows host共166份原件冻结于 `experiment-evidence/tb111-reliability-retest-20261019/terminal-evidence-manifest.json`，全部在target外。准备源码ZIP/ELF/gate及独立账本也在experiment-evidence。

TB108361原件逐SHA保持，其82unknown输入15,600,370/输出2,015,232保留；TB107零调用失败原件及旧历史报告保持。旧TB95四笔、TB97一笔、TB100十笔unknown及.NET意外live真实调用/token/账单unknown仍独立保留，详见old-evidence-lock与JSON；原target被清理的历史证据缺口未恢复、不用重新取官方题冒充恢复旧证据。

本次仅只读终态artifact/hash/accounting审计；控制消息0、应用探针0、新增推理0。没有额外CI/运行恢复/候选探测或裁判重跑。准备和TB110本地验证不能替代本次任务质量。本次监督已在审计后删除并停止，已移除结束的本次Windows scheduled task定义；保留原件、容器和网络，不创建后继。
