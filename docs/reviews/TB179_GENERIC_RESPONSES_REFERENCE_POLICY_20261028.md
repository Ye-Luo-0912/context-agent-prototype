# TB179：通用 Responses 工具引用策略

**工具item/call引用适配已收敛为显式协议策略，完成免费验证。** 新接口按事实和策略工作，不按Magpie/GLM或其他模型名选择。用户随后明确批准“修复完成后可以跑长流程测试去试试”；本切片先完成免费收口，唯一新鲜真实窗口由TB180独立记录。

## 实际改动

之前的有界适配器仅由normalize_magpie_tool_item_ids开关启用，构造时固定GLM路由；虽然身份检查本身适用于Responses，其他兼容模型无法显式复用。现在CredentialRelay提供responses_tool_item_id_policy，默认strict，显式recorded_call_id_alias才启用共用_normalize_responses_item_ids。

共用适配器要求已有同槽完整item.id/call_id关系、唯一的输出索引和所有快照一致；不生成ID、不改call_id/名称/参数，不接受未知引用、跨槽重复或矛盾终态，仍有512个tuple、256字符ID及原响应字节界限。新策略支持不同逻辑模型和显式上游模型映射，要求既有本地有界Responses/持久账本/严格重试门；与缺失ID生成互斥。策略不从models元数据或模型名自动推断。

旧normalize_magpie_tool_item_ids及私有函数拼写保留兼容入口，并继续原有路由校验；内部只有一份适配算法和一个有效策略。receipt与opened ledger记录responses_tool_item_id_policy，finished ledger记录通用转换数或冲突标志。冲突时不交付工具，不授予重试；成功终态已报告的用量仍按已知结算，不能因协议错误改成unknown或0收费。provider只把受信任端点的通用身份冲突标签作为既有失败诊断。

GLM/max配置升级为bounded-long-magpie-glm53flash-max-default-v2，使用通用策略字段并拒绝旧专用选择器混入；runner及两个宿主allowlist同步。具体模型、路由、max/default、原400决策/460转发/16M输入含unknown/3276800输出/8h Agent/9h host等仍由冻结profile限定。旧v1实验目录、候选和账本未改写，也不由新版本恢复已终态窗口。

## 免费验证及覆盖

| 验证 | 实际结果 |
| --- | --- |
| 新接口回归 | 缺少通用策略参数时先红，接线后转绿；默认strict、独立模型/路由、未知/跨槽/矛盾及无效准入覆盖 |
| Windows / Linux provider库 | 各218通过 |
| Windows / Linux综合Python | 各248项，跳过6/5项，其余通过 |
| Windows严格Clippy、workspace全target编译、fmt | 通过 |
| Windows / Linux真实Native | 各5场景、9个fake请求、4次真实工具调用，供应商推理0 |

两个不同模型及上游映射在每个平台各完成3请求/2工具的文件交付，Core收到的call_0/call_1逐字一致，持久Task仍待操作员。默认strict对同一错误引用首轮拒绝；启用策略后的未知/跨槽引用也在首轮拒绝并执行工具0次。relay保留完整已知usage、预留0、关闭active0，不把已知供应商响应误作零费用；公共错误标签没有重试权。Linux Native在原任务镜像network=none中执行，Windows只连接本地fake端点。

源码读取和验证限定于选定协议/启动接线、直接调用方及必要回归；workspace check不是全仓测试或远端CI，模拟交付也不是业务18项通过。证据位于experiment-evidence/tb179-generic-responses-reference-policy-20261028，封存入口FINAL_AUDIT.json；[配置语义](../CONFIGURATION.md)已同步。

旧TB178、TB177及更早原件和unknown预留保持。TB177仍reward0、无18项CTRF、unknown102238输入/24576输出；本轮不反推原始缺失原因，不退款或重放。未提交或推送。用户新授权的TB180仅在本片验证通过后，以新身份和原范围独立准入，不自动追加后继。
