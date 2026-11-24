# TB175：Magpie GLM-5.3-Flash 原题尝试

**终态：Magpie已实际返回GLM响应并报告已知用量，但Native因Responses工具调用item ID不一致停止；0工具，官方reward0，无18项CTRF。** 原裁判/采集完成、receipt/ledger关闭active0，两宿主exit0；60项终态核对通过，完成调度导出移除。此窗口没有自动后继、重试或临时切换其他模型。

## 模型、协议与准备

用户明确要求“换成magpie里面的glm-5.3Flash试试，6.1额度到期了”。只读Magpie模型索引确认实际ID为`zcode/GLM-5.3-Flash`，native endpoint为`/v1/messages`，Magpie前端声明提供Responses/Chat/Messages等接口。模型元数据思考档位仅low/high/max，没有medium；按用户降低强度要求选low。服务端现有账户和凭据由Magpie管理，本轮没有创建、导出或打印新密钥。只读ZCode额度信息可用，没有独立付费smoke。

新增固定Magpie GLM profile及三个宿主/runner allowlist，固定low/default。prepare改为核对可信profile的指定gateway，而不是只允许8317；最终路由来自profile常量，防止被旧Magpie Codex默认映射覆盖。原任务、裁判、10grants、400决策/460转发/16M输入含unknown/3,276,800输出/8h Agent/9h host及1条只读委托答复保持。4个免费集成回归包括真正prepare的模型映射校验；完整Win89项（6跳过）、Linux89项（5跳过），其余通过。原镜像network=none真实Native11个fake请求验证模型名、low、default；原40文件、6镜像、Harbor schema、ABI/relay配置和宿主绑定均通过。

## 实际窗口与失败

| 项目 | 值 |
| --- | --- |
| 身份 / Trial | tb175-autonomous-e2e-magpie-glm53flash-20261028 / live-database-cutover__hudX34k |
| TaskId | ea4c8288-d285-4394-9e12-68ee2f5d7945 |
| RunId | 7a32a153-7865-474e-b37d-82c31c6286e0 |
| 请求模型 / 强度 / 档位 | zcode/GLM-5.3-Flash / low / default |
| 上游 | http://127.0.0.1:3425/v1，经Magpie映射同名provider-qualified模型 |
| plan SHA256 | c13be843ad0274a71c216dfe002adec9b5ed6696f1b64def40a334145ae32e4d |
| ELF SHA256 | 8bf6e4fde640f47af9adc51fa45455b8997ba2095519191e8fad1436b9e9f001 |

北京时间02:04:17交独立Task Scheduler/systemd宿主，非root Linux UID1000、PPID1、restart=no。唯一供应商请求HTTP200并以response.completed终结，报告input5526/output33/cached0；relay闭合并按已知结算，不是供应商不可用或额度拒绝。

Native在严格协议校验失败：`response.function_call_arguments.done`的output index1已绑定item ID `fc_18e2751137f6052800000002`，该事件却使用`call_2ee9ad25436b4a8495eb2a4f`。失败类型model/malformed-event，Native exit1、statusfailed、stopfailure。没有tool_started或工具副作用，没有普通final、代答、显式continue或复核；1/400决策、0/2复核、Task active/awaiting_operator_review。严格校验未被放宽。

当前relay只改工具名和有界缓冲，没有修复该ID：repair_missing_tool_call_ids=false、repaired_tool_call_ids0。观察支持“转换后的Responses事件引用不一致”；不能据此断言GLM模型本身生成能力失败。已有健康/配置/正确形状fake wire测试不覆盖这种真实gateway事件序列。

## 使用量、原裁判和边界

最终账本中仅1个attempt：已知input5526/output33/cached0，unknown0、input/output reservation0、无重试、无超cap。Native因解码失败没有读出终态usage，只有1个usage_identity=unknown事件、计数占位0；**这不能覆盖relay/ledger的已知用量，也不能当成0收费**。审计把这个已知响应/Native解码缺口单独记录，未伪造二者用量一致。参考费率不是GLM实际发票。

由于工具尚未执行，交付没有已完成迁移。原API恢复到MySQL-less新容器未通过healthz门禁，原reward0，无18项CTRF，不记0/18。原始候选、PG/Redis和客户结果全部保留；没有人工修补候选或补跑裁判。

[终态审计](../../experiment-evidence/tb175-magpie-glm53flash-execution-20261028/terminal-audit.json)、[最终receipt](../../experiment-evidence/tb175-autonomous-e2e-magpie-glm53flash-20261028/provider-receipt.json)、[Native事件](../../experiment-evidence/tb175-autonomous-e2e-magpie-glm53flash-20261028/jobs/tb175-autonomous-e2e-magpie-glm53flash-20261028/live-database-cutover__hudX34k/agent/context-agent/events.jsonl)提供真实证据。本次Node/Relay接线修复不代表完整任务质量通过。

终态证据目录`experiment-evidence/tb175-magpie-glm53flash-execution-20261028/`，入口FINAL_AUDIT.json。运行中源码/配置/候选/预算冻结；没有额外付费探测。两宿主退出、最终账本关闭且原裁判结束后，已导出移除本窗口完成调度；本轮在直接监督中失败并收尾，没有创建heartbeat。

后续只可先做免费协议复现/适配验证，保留Core调用身份、当前解码一致性和未知边界；不得为了让任务继续而接受任意跨槽ID、重放原请求或自动另开付费窗。用户指定模型不静默替换。旧Terra窗口及所有unknown不改写，未提交/推送或运行远端CI。
