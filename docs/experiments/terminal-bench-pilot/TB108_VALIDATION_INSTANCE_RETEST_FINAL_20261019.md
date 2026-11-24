# TB108 终态审计：传输与输入预留限额停止，任务未完成

状态：TERMINAL_AUDITED_GRADED_STARTUP_FAILED。identity `tb108-autonomous-e2e-validation-instance-20261019`。本次原题原裁判链路已经收尾，但业务和Runtime持久Task均未完成；不能证明重复调用问题改善。原独立verifier实际执行并给出reward **0.0**，应用新启动失败，未生成18项测试明细。

## 发生了什么

原配置/预算启动后，累计15个model_started请求轮，仅14个供应商完整返回可供执行；25次工具调用为fs.list 4次、fs.read 10次、process.run 11次，无fs.write/edit.patch，收集的API补丁0字节。停在检查阶段，尚未进入实现和修复闭环。

供应商96次转发中14次completed、82次usage_unknown：76次HTTP200流以request_timeout/stream_incomplete错误结束、缺少Responses终结事件；6次HTTP500/internal_server_error。按request_sha256分组、原retry标记与stream_retry_chain_index连续性复核为15个请求组、81次转发重试；这81次不是模型重复工具决策。

已报告输入262,016 token（含缓存169,856）、输出10,645；82笔未知用量保留输入15,600,370、输出2,015,232。输入“已报告+预留”15,862,386，原16,000,000限额仅余137,614；下一次同请求需预留212,810，因而返回HTTP429 `[relay_stop_reason=input_limit]`，Runtime以provider_transport/exit1停止。没有用完400决策或460转发额度；有效输入额度被未知用量预留占用。预留不能当作已实际消费/已开票token，也不能取消、冲销或补充预算。

这条已观察失败链发生在供应商传输与预算记账边界，不能据此判定新执行算法提升或回退，也不能把低工具重复率当作完成质量改善。

## 原裁判与实际交付

原separate verifier于2026-10-19 13:35:45至13:37:42（北京时间）执行。原test-stdout记录Empty agent patch，原API在新的无MySQL容器中仍要求 `os.environ["MYSQL_HOST"]`，产生KeyError、gunicorn Worker failed to boot，90秒healthz未健康；原reward.txt与trial.verifier_result均为0。没有CTRF/18项通过失败明细；不能写成“0/18已测”，也不能以摘要verifier=null误写成原裁判未运行。

原customer流量结果仍保留：fail_transport=17,647、fail_hard=0。这是未交付候选下原环境的运行期记录，不是已修复服务的性能证明。未另行运行应用探针、健康检查或裁判补跑。

最后checkpoint envelope的长度和SHA校验有效；Task `f19e4987-bdd6-48ef-a5b2-304679ff3837` 仍status=active、task_state=awaiting_operator_review、completion_policy=operator_closure_only、terminal_commit=false、task_completed=false。checkpoint_saved=true只说明状态落盘，不表示持久任务完成。宿主/Harbor exit0只表示收集及评分流程收尾，原生Runtime仍exit1。

## 重复调用对照

| 窗口 | model_started | 工具调用 | 精确参数额外重复/比例 | 排除poll后额外重复/调用 | 同版本范围成功读额外重复 |
|---|---:|---:|---:|---:|---:|
| TB95 | 400 | 786 | 256 / 32.57% | 235/736 | 202 |
| TB96 | 400 | 1255 | 526 / 41.91% | 433/1122 | 348 |
| TB97 | 400 | 940 | 360 / 38.30% | 339/901 | 324 |
| TB100 | 400 | 1140 | 389 / 34.12% | 387/1126 | 347 |
| TB103 | 400 | 716 | 212 / 29.61% | 197/675 | 183 |
| TB108 | 15 | 25 | 1 / 4.00% | 1/25 | 1 |

本次完整终态轨迹的指标为1/25=4%，同path/revision/range成功读额外重复1次。**执行只有15轮并在写入前失败，不能与旧400轮轨迹据比率证明算法改善。** 口径：tool_name+canonical JSON arguments；extra=sum(count−1)；仅排除process.session action=poll；成功读按metadata path/revision/start_line/end_line。渲染复用仍计工具调用。精确重复参数明细单独保存在repeat-details.json，不把合理复验自动判为无效。

旧TB95/TB96/TB97/TB100/TB103统计来自保留TB103终态报告，旧target原轨迹已清理、无法重新计算。当前comparison.json保留其报告SHA与该限制；不是重新审计旧原件，也不是随机性/供应商条件可控的A/B试验。

## 账本、锁与target外冻结

provider-attempt-ledger共194条有效记录、哈希链无错误、admission_closed=true、attempt_count_complete=true。96次admission对应14次已知用量结算与82次已结束usage_unknown；active_calls_after_close=0。usage_complete=false是未能获知用量，不能把它误写成账本缺失，也不能把82笔当在途请求。完整82笔编号与预留见同名JSON和provider-ledger-audit.json。

原题40文件、官方commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、任务树 `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`、原agent/verifier和五服务镜像ID重核。700源/ZIP条目、9冻结控制器、ELF、grants、plan与实际Harbor config的启动锁终态保持。ELF SHA `e322b6a7e0d0a81dad5d65b092c1cdb0f9470e69851b5ab3453e6eeb953c0446`。固定gpt-6-luna/responses/max、原提示/权限/重试、400决策460转发16M输入3276800输出8小时预算保持。

运行根 `experiment-evidence/tb108-autonomous-e2e-validation-instance-20261019/`；准备/比较/审计根 `experiment-evidence/tb108-retest-preparation-20261019/`；Windows根 `experiment-evidence/windows-host-468c2619fc5cac1f1439219c/`。全部新实验原件从启动起位于target外。终态361个运行原件/链接已登记SHA或链接目标（terminal-evidence-manifest.json），覆盖账本、收据、原轨迹、请求捕获、私有Runtime证据和原裁判结果；冻结证据不是恢复授权。

TB107零调用失败原件与旧保留报告逐SHA保持。旧TB95四笔、TB97一笔、TB100十笔unknown及.NET意外live真实调用/token/账单unknown继续独立保留，不冲销/重放。旧原账本缺失的限制没有被本次新证据覆盖。费用仅有已报告与未知预留，供应商实际账单未验证。

## 验证范围与收口

本轮终态仅做只读原件/账本/源码锁/镜像锁/checkpoint字段与envelope审计，执行本次离线比较脚本；未执行应用探针、Runtime恢复、候选修复、评分重跑、新模型调用、全库测试或远端CI。最初Windows Python默认GBK读取失败，改用Python -X utf8执行同一比较脚本；Windows长路径stat不适用，最终checkpoint和完整冻结校验在WSL完成。审核脚本最初将terminal_commit误按nullable断言，确认原契约实际为false后修正审计谓词，未改原件或运行状态。

本次监督已在审计后删除并停止，已移除结束的本次Windows scheduled task定义；保留全部运行证据与原agent环境，不删除旧网络，不创建付费后继。
