# TB131：兼容与增强重试版完整付费复测终态

**完整复测已执行并审计：原reward0，18项中2过16失败；业务迁移及OperatorClosureOnly持久Task未完成。** 本窗跑完400模型决策，Native/宿主/Windows均exit0，但最终是decision_budget_finalization，Task仍active/awaiting_operator_review、terminal_commit=false。普通final和exit0没有被记为持久完成。

identity `tb131-autonomous-e2e-stream-compat-retry-20261021`；Task `43e25a9a-8eaa-492f-b2cf-eef0abd33f7a`；run `a7a2728b-5e0d-47da-935b-2cf55565531a`；trial `live-database-cutover__wDdZiQc`。

用户授权修复后的一次新身份原题原裁判完整复测。原40文件/commit452bf305c6daa62fc59061d22133a7cbc7c1572e/tree5821e6e3b25686e6460eaa46faa350ae7ec9dd19/裁判及缓存镜像保持，原gpt-6-luna/Responses/max/8317→7890/priority/提示和权限保持。707生产源码ZIP、10控制器/副本、精确TB126 ELF `06d8cad1e75f79fdea9146b2b0cb9bf8bf4586e5b1cc6e7ce49fbe904106017d`、plan/grants/host/launcher/hash锁复核保持。Rust未改且未重建ELF。本次全部[运行账本](../../../experiment-evidence/tb131-autonomous-e2e-stream-compat-retry-20261021)、[准备/审计证据](../../../experiment-evidence/tb131-stream-compat-retry-retest-20261021)、源ZIP和冻结原件均target外。

## 原裁判与实际交付

原Harbor collect/finalize及原裁判实际运行，CTRF18项存在；Stage A流量与无失败请求两项通过，Stage B全部16项失败。原负载done=true、fail_count=0、fail_transport=0、fail_hard=0；写445879次（445873成功、6次允许4xx）、读2229229次成功、readback365687次成功。持续流量可用不代表PostgreSQL迁移交付完成。

原裁判恢复交付归档后，`public`下users/products/inventory/orders/order_items/reviews六张正式表缺失；原POST /users探针HTTP500，随后种子数据、引用、路由、延迟、统计、搜索和排序等失败。原api.log未显示启动异常，不能沿用旧TB127的api_migration_state启动失败解释本窗。

已交付agent.patch **12003字节**（config.py/db.py/main.py/models.py/requirements.txt）、pg.dump **40194244字节**、redis.rdb **172字节**、results.json **327字节**。对冻结交付pg.dump仅在network=none、只读挂载容器执行`pg_restore --list`，没有启动数据库或查询应用。归档列出六张`public._mysql_migration_stage_*`表及数据段，未列出六张正式表，和裁判的缺表失败一致；未验证暂存表实际行数或推断数据可无损恢复。没有外部修补、重新seed、换裁判或重放旧trial。

## 模型决策、转发与未知用量

- **400模型决策、686工具调用**；Native retry stage显示1次模型工具格式再生成与3次relay传输重试。因此为401个初始逻辑请求+3次同body重试＝**404个gateway转发**，不能把401当401个Runtime决策。
- 404准入/404finished/1closed、SHA链与逐logical_request_index/chain/链接完整，active_at_close=0，无未结算在途请求。401次completed、3次终态usage_unknown；完整账本不代表usage已完整。
- 已知输入**12311732**（其中cache**924800**）、输出**510776**；3笔unknown永久保留输入**443015**、输出**73728**，不退还、不冒充零用量。累计预算记输入**12754747/16000000**、输出**584504/3276800**；404/460转发、3/60传输重试，执行约8885.074/28800秒，原deadline与grant未延长。
- unknown为attempt9（request_timeout）、240（server_is_overloaded）、241（HTTP500/internal_server_error），逻辑9在attempt10恢复，逻辑239在attempt242恢复。重试evidence先持久落盘，实际exact-body、logical id及退避均核对，unknown预留未冲销。
- 所有请求shape均priority；回包{'default': 401, 'unreported': 3}。请求档位不等于实际出网调度或1.5倍速；未独立核供应商调度、费用或发票。CLI内部重试完整账本未取得，不能把404gateway当供应商实际总尝试或账单。

## 修复机制实际覆盖

TB130生产每请求额外重试10/连续unknown11，原全局60及预算/headroom保持；退避2/4/8/16/32/60秒封顶、idle180/total1800/Native1860。**本窗最大链仅重试2次，未越过旧每请求5次边界；response.done规范化与SSE event补type命中均0，未触发quota等待/恢复。** 可以确认生产接线、失败回收和exact-body链保持，不能把本窗跑满400轮归因为新增10次上限、兼容分支或真实quota恢复，更不能声称上游物理断流根治。

免费证明保留：Windows217通过+15跳过/232、Linux232/232，最终7项兼容回归双平台通过；精确ELF+当前relay七次合成失败后第八次恢复、真实2/4/8/16/32/60/60退避与全部unknown保留、等待中取消通过。复用同源TB126 provider201/compose56双平台/Clippy及同Native quota模拟；这些是定向免费验证，非全仓CI、供应商真实quota恢复或业务成功。

## 重复调用比较

同TB95/TB96口径：tool+canonical JSON参数，extra=sum(count-1)；仅排除process.session action=poll，成功读按path/revision/start_line/end_line，渲染命中仍计工具。原轨迹逐份重算TB131/TB127/TB124/TB122/TB120/TB118/TB116/TB113/TB111/TB108；TB103及更旧只能保留报告聚合，旧target清理缺口没有重建。

| 窗口 | 模型决策 | 工具 | 精确额外重复 | 同版本范围读重复 | relay重试 |
| --- | ---: | ---: | --- | ---: | ---: |
| TB131 | 400 | 686 | 226 / 686 = 32.94% | 181 | 3 |
| TB127 | 95 | 163 | 42 / 163 = 25.77% | 36 | 27 |
| TB124 | 49 | 70 | 12 / 70 = 17.14% | 6 | 18 |
| TB122 | 40 | 59 | 5 / 59 = 8.47% | 5 | 2 |
| TB120 | 209 | 437 | 136 / 437 = 31.12% | 114 | 21 |
| TB118 | 5 | 17 | 0 / 17 = 0.00% | 0 | 2 |
| TB116 | 8 | 17 | 0 / 17 = 0.00% | 0 | 2 |
| TB113 | 8 | 15 | 0 / 15 = 0.00% | 0 | 3 |
| TB111 | 6 | 16 | 0 / 16 = 0.00% | 0 | 2 |
| TB108 | 15 | 25 | 1 / 25 = 4.00% | 1 | 81 |
| TB103（保留聚合） | 400 | 716 | 212 / 716 = 29.61% | 183 | 见旧报告 |

本窗精确重复226/686=**32.94%**；排除62次poll后185/624=**29.65%**，同版本范围成功读重复181。相对TB12725.77%、TB12031.12%及同400决策的TB103保留聚合29.61%，本次没有重复率改善证据。样本长度、供应商状态与中转版本不同，单窗不作因果结论。

## 退出、连续性与持久状态

单个有效token command-start/command-exit配对，Native真实exit0、stdout/stderr双drain完成，无host cancel-signal或forced_stop；不能把未触发的取消/恢复当真实验证。原5服务ID、image、StartedAt与NetworkID重建的fingerprint精确匹配初始continuity hash，RestartCount全0，终态服务已停止但容器/网络保留。

所有32份checkpoint长度/SHA有效，最终`checkpoint-1792591661002-e34f7fff-89b9-4b84-be42-1b3ac7b40f4e.json`，SHA `9fa0c75361cb931c53dd08d6e886898e5544c28a7e773cba3bdfe2364400f3f0`；Task active、operator_closure_only、terminal_commit=false。私有capture798文件逐SHA验证，CAPTURED/实际退出观察为真，但may_restore=false、source_quiescence_proven=false；捕获并非Core恢复授权。

8317起止实际8.0.37/ce07d189，EXE/config/GUI hash保持，Windows PID81672及CreationDate精确一致，仍7890/request-retry3；旧core-version.txt8.0.34不是权威。未发现本窗起止中转漂移，不据此宣称完整内部出网行为已被抓取。

准备封存97项中96项保持；只读observe_progress.py读quota字段state→phase在封存后变动，启动前检查失败未阻止启动。这一偏差完整保留于sealed-observer-deviation.json，不改旧清单、不虚报97项全不变；实际707生产源、10运行控制器、ELF/config/预算保持。后续v2只读observer与新启动报告有独立原件。首次非root环境读取null、Windows长路径/编码或shell引号失败均记录为观察错误，未当候选/Runtime故障；root后续证实host/Native proxy环境空，未增加推理。

## 冻结与收口

旧TB12728笔5734892/688128、TB12419笔3665800/466944、TB1223笔605275/73728（含42号闭窗未finished）、TB12022笔3942745/540672、TB1183笔477666/73728、TB1163笔264813/73728、TB1134笔585649/98304、TB1113笔234768/73728、TB10882笔15600370/2015232，以及TB95四笔973164/98304、TB97一笔167146/24576、TB100十笔1635097/245760、.NET意外live调用/token/发票unknown独立保持，不退款/冲销/重放。TB107零调用失败、TB117验证、TB119/TB121模拟及TB125/TB126各单次probe独立保留，未当本次付费。TB121历史CURRENT/NEXT hash用TB122事先副本核对，本次可变入口不混用。

原Windows与host确exit0后，计划任务定义已导出并移除；原件、容器及网络保留。运行/Windows和准备/报告清单分别生成逐SHA复核，monitor生命周期最后另行封存。完成终态冻结后删除tb131监督，无付费后继；这只完成本次测试审计，原Task与业务仍未完成。
