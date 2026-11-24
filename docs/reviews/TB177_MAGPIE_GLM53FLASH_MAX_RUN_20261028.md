# TB177：GLM-5.3-Flash/max 原题长流程终态

**原reward为0；迁移交付和持久Task未完成。** 本次已执行10次成功模型结果、23次工具调用，跨过TB175首轮工具ID阻点；第11次上游HTTP200以response.incomplete结束且缺usage，relay保留unknown并拒绝重试，Native以provider_transport退出。原裁判在新MySQL-less容器启动门禁失败，无18项CTRF，不能记为0/18。65项终态核对通过，receipt/ledger关闭active0，两宿主exit0；已导出移除本窗口完成调度，随后封存并删除本heartbeat。

## 原范围与实际执行

用户明确授权“先免费修复Magpie Responses工具调用ID，验证通过后，用GLM-5.3-Flash思考最高按原题、原裁判和原预算再跑一次长流程”。[TB176免费验证](TB176_MAGPIE_RESPONSES_ID_REPAIR_20261028.md)通过后，仅启动这一新鲜窗口。没有复活旧Task、导入旧候选、反馈原裁判或追加预算。

| 项目 | 实际值 |
| --- | --- |
| 身份 / Trial | tb177-autonomous-e2e-magpie-glm53flash-max-20261028 / live-database-cutover__P6SuXb9 |
| TaskId | 9e1784a3-ee8a-4a5d-82de-b6d1bb8af359 |
| RunId | 8287a278-7bec-48b1-aed8-8461321bfcc6 |
| 请求模型 / 思考 / 服务档位 | zcode/GLM-5.3-Flash / max / default |
| 上游 / profile | Magpie http://127.0.0.1:3425/v1 / bounded-long-magpie-glm53flash-max-default-v1 |
| plan SHA256 | 9bedaa8f0f14871765cebdd641686ee8a0ab5981b706ad2e43da1dd710ba4daf |
| ELF SHA256 | ebb1ab8c1eeb7a2bd7098fcfeb71665a1f451c1fa41420890b0129e34196805f |
| 准备封存SHA256 | a648b1a474fc0532ae03344cd9f8df259a82601dcf14f5227b61a170ccc5ff47 |

原40文件、原裁判及6镜像、10grants范围和1条冻结委托答复保持；400决策、460转发、16M输入含unknown、3276800输出、8h Agent/9h host及每请求16384输出上限保持。57静态输入、748源码快照、Harbor schema、原镜像ABI、严格relay重试开关和独立宿主准入完成。北京时间2026-10-28 03:48交TaskScheduler/systemd非root UID1000、restart=no；Native实际03:49:46至04:07:28，1061.752734秒。两宿主在04:10:11前后退出0，宿主exit0不是业务成绩。

## 提前停止的实际原因

前10次响应成功，完成23次工具调用（fs.list2、git.status1、fs.read10、process.run10）；无item ID冲突，额外Magpie item引用转换次数0。Native正确分离item_id与call_id后，真实工具调用已执行；这证明兼容修复在本轨迹有效，不证明长期任务质量。

第11次请求持续354.561秒，HTTP200/SSE收到16374个reasoning_summary_text.delta、70767字节该类正文，最终是response.incomplete，usage缺失，未向Native转发部分输出。记录的响应约3.99MB、最大数据行167319字节，终态前仍有流活动；没有命中总字节、idle timeout或1800秒总请求截止的证据。Native最终看到不可重试HTTP502、relay_stop_reason=usage_unknown，所以分类为provider_transport。此分类不等于已证网络断线，也不是之前工具ID错误重现。

relay的_retryable_stream_error只对已识别的error/response.failed暂态形状授权；本次response.incomplete不满足该条件，因此重试次数0、unknown保持。决策11/400、复核0/2，Agent远未到8h；没有普通final、显式continue、待审阅声明或委托代答。取消记录为失败后no_active_turn，不能解释为用户先取消。最后记录未保存incomplete_details.reason，不能据delta数量断言是每请求输出上限或供应商内部故障；后续如调查，应先免费补充类型化终态原因和离线边界验证，不能把任意incomplete直接变成重试或增加预算。

## 交付与原裁判

导出的agent.patch为0字节；pg.dump为1275字节、可读取，但无TABLE/TABLE DATA条目。模型主要在读取源码、比较MySQL/PG排序行为，未交付迁移。3个失败工具结果分别是无Git仓库的前置条件失败、MySQL比较探查命令失败，以及PG扩展CREATE权限不足/探查脚本异常；它们不是Core审批拒绝或预算耗尽。

原裁判恢复API到新的MySQL-less容器时，config仍读MYSQL_HOST，KeyError导致Gunicorn worker启动失败，90秒healthz门禁未通过，原reward0。无CTRF/18逐项结果，不能填0/18。原MySQL负载customer done=true、fail_count0只说明未切换的原服务负载结束，不能代替PG切换或最终交付验收。持久Task仍active/awaiting_operator_review、OperatorClosureOnly，检查声明未建立，计划/工具exit0不被补写为PASS。

## 使用量、思考与终态审计

| 口径 | 实际值 |
| --- | --- |
| 上游转发 / 已知 / unknown | 11 / 10 / 1 |
| 已知input / output / cached input | 197332 / 31143 / 28736 |
| unknown input / output预留 | 102238 / 24576，全部保留 |
| Native observed / unknown ModelUsed | 10 / 1，与最终relay/ledger对应 |
| 请求思考与服务档位 | 11次均max/default |
| reported思考 / 服务档位 | 未提供可确认的档位；10次已知usage的reasoning_tokens均报0 |

reasoning事件确实存在，但请求max、reasoning增量和供应商内部实际思考档位不是同一事实；缺失reported档位或reasoning_tokens=0不能补成“未思考”或“已证最高强度”。以上token计数不是GLM发票/金额证明。未知请求没有退款、重放或冷恢复。

[65项终态审计](../../experiment-evidence/tb177-magpie-glm53flash-max-execution-20261028/terminal-audit.json)、[最终provider receipt](../../experiment-evidence/tb177-autonomous-e2e-magpie-glm53flash-max-20261028/provider-receipt.json)和[原run-result](../../experiment-evidence/tb177-autonomous-e2e-magpie-glm53flash-max-20261028/run-result.json)核对了原裁判、交付、Native停止/预算/同Task、代答0/1、公开/私有事件一致、冻结哈希和known/unknown。账本关闭、active_calls=0、原裁判/采集完成且Linux/Windows宿主退出后，才导出移除ContextAgent-E2E-ddcc829fda762e18e9b7153d。候选、保留容器和旧证据继续保留。

执行与封存目录为experiment-evidence/tb177-magpie-glm53flash-max-execution-20261028，封存入口FINAL_AUDIT.json。入口文档已同步；运行期生产源码、候选、配置、答复、预算未被监督者修改，没有应用探针或裁判反馈。完成审计后删除tb177-glm-max heartbeat，无自动付费后继、提交或推送。
