# TB180：GLM/max 通用引用策略长流程终态

**原reward为0，迁移交付和持久Task未完成；此次已明确记录单次输出上限原因。** 前8次模型响应成功、15次工具调用全部结束；第9次上游HTTP200以response.incomplete结束，明确报告max_output_tokens。relay保留unknown并拒绝重试，Native以provider_transport退出。空API补丁、PG归档无表；原裁判新MySQL-less容器仍依赖MYSQL_HOST，启动门禁失败，无18项CTRF，不能记为0/18。

## 授权、配置和实际轨迹

用户明确“修复完成后可以跑长流程测试去试试”。[TB179免费修复与验证](TB179_GENERIC_RESPONSES_REFERENCE_POLICY_20261028.md)通过后，仅启动这一新鲜原题、原裁判窗口。没有恢复旧Native或导入旧候选。

| 项目 | 实际值 |
| --- | --- |
| 身份 / Trial | tb180-autonomous-e2e-glm53flash-max-20261028 / live-database-cutover__H8TEKhk |
| TaskId | 1c4bf2f2-1070-4f92-bdfb-58bf6abcda5f |
| RunId | 70b9a3ef-11d1-4ed1-95f4-a76d2afe2fa6 |
| 模型 / 请求思考 / 服务档位 | zcode/GLM-5.3-Flash / max / default |
| 上游 / profile | Magpie3425 / bounded-long-magpie-glm53flash-max-default-v2 |
| 引用策略 | recorded_call_id_alias；旧专用选择器false |
| plan SHA256 | a54865f9af79a1f158da38fb0d872f7485aeeea9adee587499ec6896afb4d462 |
| ELF SHA256 | 4f9efe10a8c4ce39c754c73af8d8fe3f2f2ecf13b6542e11293212df8fed2bda |
| 准备封存SHA256 | 052e8a35795bd10e4e6abf3760f5fdd903f6ed89c0f6b322d12440dd0e8f0c21 |

原40文件/6镜像/57静态输入/777源码快照、10grants范围及1条冻结委托答复保持。原400决策、460转发、16M输入含unknown、3276800输出、8h Agent/9h host，以及每请求16384输出上限保持。北京时间2026-10-28 12:31独立TaskScheduler/systemd启动，Native实际12:33:00至12:44:47，706.846565秒。Linux/Windows宿主均在12:47:33前后退出0；宿主exit0不是业务成绩。

## 已确认的停止原因

第9次请求持续408.424秒，收到HTTP200和response.incomplete；response_incomplete_reason=max_output_tokens、state=recognized，并进入持久ledger及Native错误标签relay_incomplete_reason=max_output_tokens。最终记录有16384个reasoning_summary_text.delta，约3.99MB响应、165318字节最大数据行。这些计数不是tokenizer证明；单次输出上限判断来自明确的结构化终态原因。

Native看到不可重试HTTP502/usage_unknown/provider_transport；该分类不代表已证网络断线。账本未出现字节界限、idle/total deadline或身份冲突；请求9/400、复核0/2，Agent未到8h。没有普通final、显式continue、待审阅声明或委托代答。取消记录为失败后的no_active_turn，不能写成用户提前取消。

通用引用策略在实际窗口生效，转换计数0、身份冲突0；现有Native命名空间处理完成了前8次响应和15个工具，不必靠生成或放宽ID。通用终态诊断此次实际保留了停止原因；这不等于迁移质量通过，也不能反向补造TB177当时未采集的原因。

## 交付、验收和持久状态

agent.patch为0字节，pg.dump为1275字节，可读取但无TABLE/TABLE DATA条目。原裁判恢复API到新MySQL-less容器时触发MYSQL_HOST的KeyError，Gunicorn启动失败，90秒healthz门禁未通过，原reward0。没有18逐项CTRF，不记0/18。原负载customer done=true/fail_count0只说明原服务负载结束，不能当成PG切换或最终验收成功。

持久Task仍active/awaiting_operator_review，OperatorClosureOnly保持。所有已开始工具已结束、未发生Core审批拒绝；没有把工具成功、语义声明或宿主退出提升为持久Task完成。代答0/1，原冻结答复未被消费，总预算未补。

## 用量和可解释范围

| 口径 | 实际值 |
| --- | --- |
| 转发 / 已知响应 / unknown | 9 / 8 / 1 |
| 已知input / output / cached input | 112816 / 7295 / 23872 |
| unknown input / output预留 | 144139 / 24576，全部保留 |
| Native observed / unknown ModelUsed | 8 / 1 |
| 请求思考/档位 | 9次max/default |
| reported档位 | 未提供可确认档位；8次已知usage的reasoning_tokens报0 |

最后不完整事件的response_incomplete_usage_present=true，说明观察到usage对象；本策略没有采集该事件的计数或作最终结算，因此receipt仍为usage_unknown并保留预留。不能写成“上游没有usage”、0费用或已验证的已知用量。上述已知token/保留值是本地最终账本口径，不是GLM发票。请求max、reasoning事件与供应商内部档位分别看待。

[70项终态核对](../../experiment-evidence/tb180-glm53flash-max-execution-20261028/terminal-audit.json)、[最终receipt](../../experiment-evidence/tb180-autonomous-e2e-glm53flash-max-20261028/provider-receipt.json)及[原run-result](../../experiment-evidence/tb180-autonomous-e2e-glm53flash-max-20261028/run-result.json)核对了原裁判/交付/同Native和Task/预算/公开私有事件/通用策略/类型化原因/known-unknown/冻结SHA。最终ledger/receipt关闭active0、采集/原裁判完成和两宿主退出后，已导出移除ContextAgent-E2E-4035dd63d612622837928675。候选、容器和全部旧unknown保留。

完整审计后删除tb180-glm-max heartbeat并封存执行证据，入口experiment-evidence/tb180-glm53flash-max-execution-20261028/FINAL_AUDIT.json。运行期监督者仅只读观察，没有改源码/候选/配置/答复/预算、提供裁判反馈或运行应用探针；没有自动付费后继、提交或推送。后续若优化单次输出预算与持续执行，应先免费设计和验证，并独立决定新配置及真实复测范围。
