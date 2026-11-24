# TB178：通用 Responses 不完整响应诊断

**共享provider和relay已补齐类型化终态诊断，完成双平台免费验证；未启动新付费窗口。** 本切片按用户“这些东西最好优化为通用的”收敛，不按Magpie、GLM、模型名或TB身份分支。固定实验profile仍负责具体模型/预算，协议事实由通用适配器报告，Core/Runtime保持原有授权和任务权威。

## 问题与通用接线

TB177第11次收到HTTP200/response.incomplete，但当时relay未保存incomplete_details.reason，Native只看到了usage_unknown。该窗口已终态封存、reward0、无18项CTRF；缺失的原因不能由后来实现反推，unknown预留102238输入/24576输出继续保持。

通用生产接线为：Responses SSE终态→安全结构化诊断→receipt/持久ledger；直接provider SSE→公共WireResponseObservation.incomplete；严格relay HTTP错误→受端点约束的诊断头→公共WireHttpErrorObservation.relay_incomplete_reason及Native失败信息。直接路径在没有model、system_fingerprint和usage时也会保留不完整终态观察，不再被早退过滤。

- provider-openai公开ResponsesIncompleteReason、IncompleteReasonState及IncompleteResponseDiagnostic，所有配置到该协议的模型共用。允许明确的max_output_tokens、max_messages、content_filter、steered；区分missing/null/invalid/unrecognized/conflicting_status，未知正文不复制到诊断中。
- relay按同一协议含义记录response_incomplete_reason、response_incomplete_reason_state、response_incomplete_usage_present；覆盖标准事件、已有response.done别名和SSE event字段回退，持久账本保存这些有限字段。usage_present只说明存在对象，不声称完整、有效或可结算。
- X-Relay-Incomplete-Reason只在原usage_unknown拒绝、终态账本持久写入成功后附带。provider仅在显式严格relay模式、实际URL与配置URL完全一致、头字段单值且原因受支持时读取；普通模式、异源、重复头或未知文本均忽略。诊断头不参与重试授权判断。
- 不完整响应继续拒绝交付部分工具调用；不增加请求输出上限、token/time总额、重试次数或Core grants，不退款/重放unknown，不把终态或普通final当成持久Task完成。未来的未知原因能明确留下unrecognized状态，不能由自然语言猜测成暂态。

原因枚举依据[官方Responses终态契约](https://developers.openai.com/api/reference/resources/responses/streaming-events#response.incomplete)。[官方推理预算说明](https://developers.openai.com/api/docs/guides/reasoning#allocating-space-for-reasoning)说明输出预算可能在可见输出前耗尽；这为未来带有max_output_tokens原因的响应提供解释，不证明TB177未保存的具体原因，也不证明Magpie内部使用了哪个推理档位。

## 实际验证

| 验证范围 | 结果 |
| --- | --- |
| 新增诊断回归 | Python缺字段/HTTP头先红后绿；Rust无model/usage观察丢失先红后绿 |
| Windows / Linux provider-openai库 | 各218通过 |
| Windows / Linux Python定向套件 | 各159通过，无跳过 |
| Windows严格provider Clippy、workspace全target编译、fmt | 通过；编译有文件系统硬链接缓存降级为复制的警告 |
| Windows / Linux实际Native | 各5个场景、每场景1个fake上游请求，合计10请求、0真实供应商请求 |

Native使用五个任意配置模型别名，验证四个明确原因和一个未知原因。每个场景先提供有合法ID/名称/参数的fs.write工具结果，再发不完整终态；实际Native均只请求一次、执行工具0次、未创建目标文件、退出1且Task保持active。明确原因出现在失败信息中，未知值未泄漏；4096输出预留和对应输入预留保留，relay/ledger关闭active0，持久Task决策只扣1次。Linux Native在原镜像network=none内执行；Windows Native只连接本地fake relay。直接SSE公共观察、严格HTTP观察、非严格模式与不可信头回归另由真实本地HTTP/provider测试覆盖。

Python回归还覆盖：伪装为暂态错误的不完整响应仍无重试权；部分工具输出未放行；后续不同输入被unknown围栏阻止；完成事件和正常重试路径保持；坏形状/任意私有字符串不进入receipt或ledger；终态持久写入失败时不发原因头；不完整事件即使含usage对象也不据此释放不确定预留。没有把模拟机制证明升级成真实模型质量或原题验收。

Linux首次运行被当时沙箱以Wsl/E_ACCESSDENIED阻止，自动审批因服务账号登录过期返回401，命令未执行。用户随后把执行权限恢复为unrestricted并继续，本切片才按当前权限重做同一免费检查并通过；保留阻断与恢复记录，没有宣称该审批账号已重新登录。

完整命令、红绿日志、源哈希、Native typed事件与账本位于experiment-evidence/tb178-incomplete-terminal-diagnostics-20261028，封存入口FINAL_AUDIT.json。代码覆盖为该切片生产实现、直接调用方与必要回归，workspace check不是全仓测试或远端CI。配置说明见[CONFIGURATION](../CONFIGURATION.md)。旧TB176/TB177封存和所有既有unknown保持；未提交、推送、新建heartbeat或付费后继。
