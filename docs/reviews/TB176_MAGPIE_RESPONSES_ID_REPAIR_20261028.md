# TB176：Magpie Responses 工具调用 ID 免费修复

**已完成免费修复与定向验证，真实供应商推理请求为0。** 参数事件按item_id路由、call_id独立核对；新Magpie/max固定profile只对同一输出槽中明确记录的item.id/call_id关系做有界转换。未知引用、矛盾快照、跨槽复用仍拒绝，Core工具调用身份、权限和参数未改。用户另已明确授权验证通过后执行一次max原题/原裁判/原预算长流程；该真实窗口由TB177独立记录。

## 故障和证据范围

TB175原始结果是首请求HTTP200/response.completed，relay已知5526输入、33输出，Native在output index1把call_引用与已绑定fc_条目比较后失败。旧原始流未完整保存，不能据错误字符串断言该事件只有错误item_id，或把合成序列冒称原始逐字节重放。

读取当前生产解析、直接relay/宿主调用方和相关回归后，确认Native的两个参数事件使用了输出条目共用的required_call_id函数，优先读取call_id。官方Responses参数终态事件的路由字段是[item_id](https://developers.openai.com/api/reference/resources/responses/streaming-events#response.function_call_arguments.done)。若gateway附带正确call_id和正确item_id，旧实现也会错误比较两个命名空间。3项新增Rust回归先红后绿，另用TB175 ELF在原镜像复现此形状及call引用形状；这证明兼容缺陷，不补造TB175未留存字段。

## 实现和生产接线

- provider-openai的参数delta/done优先按item_id绑定条目；附带call_id时独立绑定并核对其槽。无item_id的既有fallback保留；未知条目、错误调用ID、跨槽所有权、工具名称、终态参数与顺序检查仍执行，空delta也核对身份。
- credential_relay增加默认关闭的normalize_magpie_tool_item_ids。只允许显式有界本地GLM Responses路由、严格重试权威和持久账本；禁止与缺失调用ID生成同时开启。先核对所有输出条目/终态快照，再只转换已有同槽完整pair的call引用，最多512个身份tuple，每个ID最多256字符，原总响应字节界限保持。仅改参数事件item_id，不生成call_id、不改参数或工具身份。
- 身份冲突时不交付响应、不授权重试；已报告usage照常持久结算，未知usage仍保留预留。receipt与opened ledger记录opt-in，attempt记录转换次数或冲突，不保存响应正文。
- 新增bounded-long-magpie-glm53flash-max-default-v1，固定zcode/GLM-5.3-Flash/max/default、Magpie同名路由与专用适配。runner、Linux宿主和Windows启动器均按冻结profile准入；旧low及Terra/Luna profile保持。原400决策、460转发、16M输入含unknown、3276800输出、8h Agent、9h host、10grants和1条委托答复不变。

## 已执行验证

| 验证 | 实际结果 |
| --- | --- |
| Windows/Linux provider-openai库 | 各215通过；新增3项回归先红后绿 |
| Windows Python定向套件 | 188项，182通过、6平台跳过 |
| Linux Python定向套件 | 188项，183通过、5平台跳过 |
| Windows provider严格Clippy、workspace fmt check | 通过 |
| 离线构建新Linux Native ELF | SHA256 ebb1ab8c1eeb7a2bd7098fcfeb71665a1f451c1fa41420890b0129e34196805f |
| 原任务镜像network=none真实Native | 9场景、39次fake请求、18次真实工具调用；真实供应商0 |

Native三条成功轨迹各11请求：正确双字段直连、call引用经relay、仅call_id经relay。均完成4次同Task/Turn显式continue、精确文件交付，原call_身份逐项一致，11次决策与0次复核准确记账；Task仍active/OperatorClosureOnly。旧ELF双字段/call引用各首轮失败。新ELF对未知引用、错误call_id、跨槽冲突、矛盾参数各首轮失败且0工具，严格relay开关下没有第二请求；relay已知5输入/1输出按实结算、预留0、closed/active0。合成测试不能证明真实GLM任务质量或真实计费。

首轮验证命令误列不存在的relay_ledger模块，保留失败记录并以真实retry_http/retry_gate/inference_retry套件替换。Linux初跑继承了不绕过loopback的宿主代理；在测试子进程显式配置NO_PROXY后全套通过，没有改系统代理。Native初版测试脚本漏传生产已有OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION，导致负例被通用重试包装再次请求；v2按生产配置补齐后9场景全部通过。以上均为测试命令/fixture修正，旧失败证据未删除；不计为生产机制成功或真实供应商请求。

证据位于[TB176目录](../../experiment-evidence/tb176-magpie-responses-id-repair-20261028/FINAL_AUDIT.json)，其中各命令、源哈希、红绿日志、离线Native请求及typed事件保留。覆盖是本切片的源码读取和已列定向验证，未执行远端CI或全仓测试，不声称业务18项通过。共享未提交改动和TB175/更早原始结果、unknown预留均保留；未提交或推送。
