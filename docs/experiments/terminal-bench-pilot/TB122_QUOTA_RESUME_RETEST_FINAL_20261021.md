# TB122 原题原裁判付费复测最终审计：控制路径失败、无官方成绩

2026-10-21。identity `tb122-autonomous-e2e-quota-resume-20261021`，Task `496cc0cd-d5e1-4977-8baf-b4cbfb52556d`。本次按用户授权启动了一个新鲜完整预算窗口并启用TB121暂停/恢复，但在约24分钟后提前失败。**原裁判没有运行，reward缺失、18项结果缺失；不能填reward0或0/18。业务和持久Task均未完成。** 宿主/Harbor返回0不代表trial成功。

## 直接失败及执行闭环

原Harbor exception记录明确为`FileNotFoundError`：冻结`harbor_agent.py:1012`的`_run_preserving_quota_native`循环读取`quota-control/state.json`，经`quota_suspension.py:58 os.open`收到ENOENT，导致Agent阶段返回异常。这是新增暂停/恢复控制路径在尚未发生quota时的失败，不是原400轮/460转发/token/八小时预算耗尽，也不是原裁判判错。

终态该state.json存在，宿主writer仍已写出closed；writer代码采用temp+fsync+os.replace，reader对本次open失败直接抛出。运行证据没有记录导致ENOENT的底层文件系统事件，因此只能确认失败边界，不能确认是WSL/NTFS替换可见性、外部删除或其他原因。本次仅读原件，没有修改源码或做故障注入。

控制器finally于北京时间09:30:10.293写`native_alive=false/native_done=false`并取消Python exec等待。**此标记不是实际Native退出证明**：原事件其后仍有3次model_started及3个工具完成，最后事件晚85.734秒。09:31:18.894记录Harbor异常；没有session_end或取消ack，私有Runtime捕获`FAILED/capture_source_changed`、`command_exit_observed=false/source_quiescence_proven=false/may_restore=false`（82文件、10,330,964字节）。不能把取消等待当作清理完成或恢复权威。最终Docker五原服务均exited且restart_count0；没有手工重启、重放、清库或补跑。

五个既存checkpoint均checksum有效，最新`checkpoint-1792546192800-b4de9357-1e25-497a-b90f-994f8e2c21f8.json`中的Task仍active、completion_policy=operator_closure_only。没有最终checkpoint引用或持久完成证据，不能以checkpoint存在、计划勾选或host exit0替代完成。

## 原裁判与实际交付分别记录

原separate verifier目录无结果文件，trial verifier_result为null，18项均未产生。官方异常恢复的collect/finalize仍收集了4文件和manifest：API补丁20,188字节，涉及config.py/db.py/main.py/requirements.txt；pg.dump1,275字节、redis.rdb172字节、customer results31,875字节。收集成功只证明文件被保留，不能证明迁移/新启动/性能验收通过。

原customer结果done=true（负载已finalize），fail_count=7,013、fail_transport=7,013、fail_hard=0；写尝试71,133/成功69,753/失败1,379/白名单4xx1，读尝试350,693/成功345,282/失败5,411，readback尝试57,167/成功56,944/失败223。保留200条失败样本，含PATCH ReadTimeout。没有用新请求探测候选或数据库，没有修改候选来补造成功。

## 完整供应商准入与结算边界

本窗口42笔gateway转发=40个逻辑模型请求+2次relay重试；39次已知成功结算。ledger为opened1/admitted42/finished41/closed1，SHA链有效，但closed记录active_calls1，不能称结算账本完整。两条正常传输重试分别按logical_request_index/chain/hash/先行持久retry记录及2秒下限核对通过，不能只按bodyhash算模型轮次。

已知usage：input1,067,855、cached input100,992、output49,822。三笔unknown预留合计input605,275/output73,728，全部保留：

| attempt | 证据状态 | input预留 | output预留 |
| --- | --- | --- | --- |
| 18 | finished usage_unknown，server_error，后续同逻辑请求重试恢复 | 244636 | 24576 |
| 27 | finished usage_unknown，server_error，后续同逻辑请求重试恢复 | 178075 | 24576 |
| 42 | closed时仍active；receipt冻结usage_unknown/ActiveCallAtClose，ledger无finished行 | 182564 | 24576 |

第42笔不是可退款或可重放的未用额度；保持原准入和unknown预留，不伪造结算。gateway转发数不等于CLI内部尝试或供应商发票，实际额外调用/token/账单仍unknown。没有另发推理或切账号对账。

## 暂停/恢复实际验证范围

production开关、固定账号只读source和max_resumes8均已启用；同一Native最初存活，五服务metadata指纹已建立。但是本窗没有quota wait candidate、没有quota_retry_authorized或真实额度等待/恢复。因此本次不能宣称真实quota恢复通过；反而暴露了常态控制文件读取失败可提前结束Agent，以及取消exec等待没有等待Native真实退出的闭环缺口。

## 重复调用比较

沿用冻结analyze_comparison.py内的TB95/TB96指标函数。该helper原main要求closed后active_calls0；本窗不满足，因此新增只读terminal wrapper复用同一个analyze函数，显式保留不完整结算，没有改写冻结helper或删去最后逻辑请求。口径为tool+canonical JSON参数额外重复sum(count-1)，仅排除process.session action=poll，成功读取按path/revision/start_line/end_line；渲染命中仍算模型工具调用。

本窗40模型轮、59工具，精确额外重复5/59=8.47%，去poll同为5/59（无poll），成功同版本范围读额外重复5。TB120为136/437=31.12%，去poll131/424、同版本范围读114。**TB122提前终止，轨迹长度不同且尚未评分，这些描述性数字不能证明重复问题已改善。**

| 窗口 | 模型轮 | 工具 | 精确额外重复 | 同版本范围成功读额外重复 |
| --- | --- | --- | --- | --- |
| tb95 | 400 | 786 | 256 | 202 |
| tb96 | 400 | 1255 | 526 | 348 |
| tb97 | 400 | 940 | 360 | 324 |
| tb100 | 400 | 1140 | 389 | 347 |
| tb103 | 400 | 716 | 212 | 183 |
| tb108 | 15 | 25 | 1 | 1 |
| tb111 | 6 | 16 | 0 | 0 |
| tb113 | 8 | 15 | 0 | 0 |
| tb116 | 8 | 17 | 0 | 0 |
| tb118 | 5 | 17 | 0 | 0 |
| tb120 | 209 | 437 | 136 | 114 |
| tb122 | 40 | 59 | 5 | 5 |

TB108/111/113/116/118/120与本窗完整可得原轨迹重新计算；更旧TB95/96/97/100/103沿用TB103保留终态聚合，旧target清理造成的原轨迹缺口保持。模型决策、relay重试、中转内部尝试和发票为独立事实，不以单窗作因果结论。

## 源锁、配置与旧证据

终态重新核对703源文件/ZIP、10控制器/副本、精确ELF`eebc324fa917328df85e47e43664d99b21efea12a7ed6dbcd7f094c6662c505e`、plan/grants/host/launcher锁及原40文件commit/tree/裁判和缓存镜像。源码0变更，原模型Responses/max、8317→7890、提示权限、400/460/16M/3276800/8小时、v6 60/5/unknown6/base2/headroom1保持，grant/deadline未延长。gateway起止版本、EXE及配置SHA、7890和内部重试配置保持。

旧冻结manifest及TB107/历史报告逐项核对；TB121 manifest的可变CURRENT/NEXT使用本窗更新前精确副本验证原SHA，其他条目不变。TB12022unknown及更早TB118/TB116/TB113/TB111/TB108、TB95四笔/TB97一笔/TB100十笔、.NET意外live真实调用/token/发票unknown均独立保留，不冲销重放。TB119/TB121模拟记录不是付费。

准入免费验证本轮16/16；同源TB121复用Windows Python200+13跳过/213、Linux213/213、双平台provider199/199、四类真实ELF本地模拟及Clippy。该范围不是全仓CI，也没有覆盖到本次现场ENOENT及exec取消后仍运行的真实故障。

本次所有账本、ELF、ZIP、日志与冻结原件继续在experiment-evidence。原host已0退出，Windows完成任务定义已导出并移除，保留容器/网络。最终审计后删除tb122监督，不创建后继或追加付费窗。结果为**未取得官方成绩、任务未完成、有未结算用量的已审计失败**；审计收口不当任务完成。

证据：[终态锁审计](../../../experiment-evidence/tb122-quota-resume-retest-20261021/terminal-audit-20261021.json)、[结算与重试链](../../../experiment-evidence/tb122-quota-resume-retest-20261021/terminal-provider-ledger-audit.json)、[Native清理边界](../../../experiment-evidence/tb122-quota-resume-retest-20261021/terminal-execution-closure-evidence.json)、[完整比较](../../../experiment-evidence/tb122-quota-resume-retest-20261021/terminal-comparison.json)。
