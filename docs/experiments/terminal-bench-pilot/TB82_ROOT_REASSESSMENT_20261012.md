# TB82 根因重新定位（2026-10-12）

重新定位完成；两类底层缺陷已由真实Native本地机制复现，其中执行结果误分类已做只改变输出措辞的对照。没有修改生产代码、旧候选或冻结实验，没有收费调用、新付费试验、旧Task控制或恢复。不能证明唯一业务根因，也没有修后质量A/B；本次更正上一轮将配置编辑拒绝/失败提示持续性放在主因位置的排序。

## 主结论

最底层可确认的问题在agent回路的信息传递：执行后的输出字符串能变成错误的无执行事实；模型返回的续接状态及公开commentary/phase没有完整穿过adapter/contracts/Actor/下一请求。随后，当前任务投影仍展示旧计划，原始历史与旧故障占据输入，缺少随实际结果更新的决策状态。

这解释的是结构机制。TB82一次任务的具体行为也受模型能力、候选算法/性能、环境和预算影响；不能声称修复其中一项就必然业务通过。MYSQL_HOST/EOF换行仍是已核末端失败链。第240轮之前已经有数百个动作没有Runtime可认可的产物/验收推进，配置拒绝不可能单独解释全部前期停滞。

## P0：执行真相被输出文本误判

TB82第302轮seq7465：Python已经运行，返回exit1，尾部实际为statistics.StatisticsError；stdout包含对不存在API路径的HTTP 404 Not Found。classify_process_outcome把任意tail里的not found映射为CommandUnavailable。这个枚举又被nothing_executed视为没有执行，mutation_footprint因此返回None；提示还错误建议“换一个命令或process.run”。后续seq7467显示no_progress而非Unknown invalidation。

真实Native本地对照只修改打印措辞；其他动作相同：先fs.read建立已知SHA，再用一次精确授权的Python命令改本地fixture.txt并exit1，最后捕获实际请求/封套。

|观测|打印HTTP 404 Not Found|打印普通status=404|
|---|---|---|
|子进程真实运行/写文件/exit1|是|是|
|被赋予的failure class|command_unavailable|process_exit|
|world revision|0|1|
|最终保留SHA|旧SHA|真实新SHA|
|旧SHA仍标Fresh|是，错误|否，已正确复核|

不是只有提示文案不准确；下一轮依据的知识状态也错误。该复现只写一次性本地夹具，不调用原应用；没有证明Core审批被绕过、未知副作用被重放或任务错误完成。

生产链：tool-runtime/src/tools/process.rs在spawn/exit之后调用tools/mod.rs:935 classify_process_outcome；tools/mod.rs:1025 looks_unavailable匹配任意输出词；agent-contracts/tool.rs的nothing_executed及mutation_footprint把它变成None；ExecutionState没有对这次实际写入安装Unknown/重验证。整改应把宿主证明的pre-dispatch拒绝与已启动进程失败分开。stdout/stderr是诊断数据，不能证明没有执行；保持预检的真正CommandUnavailable与Core权限边界。

## P1：跨轮模型续接不完整

当前Responses wire为store=false，没有previous_response_id，也没有回传reasoning input item的通路。ResponsesAccumulator只收assistant text/function calls/usage，忽略reasoning item和assistant phase；ModelOutput只有content/tool_calls/usage。Actor在有tool_calls时仅push_tool_calls，连该响应公开返回的content也不进入TurnFrame，随后重建空正文assistant工具调用消息。

本地模拟服务向真实Native返回合成的reasoning item、公开计划说明、commentary phase和fs.read调用，下一次实际HTTP请求只保留function_call/function_call_output：opaque marker、公开说明和phase全部不在请求里。Native exit0，fs.read成功；这是传递缺项复现，不是业务质量测试，不涉及读取或解密真实隐藏推理。

原TB82至少397次响应在上游最大SSE行诊断中观测到encrypted_content，合计至少9254656bytes；400个已知用量响应累计550578 reasoning tokens，占已知output671114的82.04%。这只证明供应商返回了可续接数据及本地没有载体，不证明相同内容被反复推理或节省金额。TB82上游仅最后attempt401有公开text delta，不能说其此前每轮都丢了公开计划文本；公开content丢失是本地复现的通用路径缺陷。

[OpenAI官方Reasoning指南](https://developers.openai.com/api/docs/guides/reasoning)建议工具调用续接保留返回的reasoning items，stateless可使用encrypted_content管理返回项。文档当前说明store=false会默认返回该字段，不能以“include未显式请求”断言它没有续接用途。这是通用API指导；实际gpt-6-luna兼容网关的质量效果尚需验证。不能把逻辑ModelRequest日志冒充原HTTP wire证据，也不能把KV缓存当作reasoning续接。

整改需要有界、provider/profile/Task/Run/turn绑定的类型化续接载体，以及公开assistant说明/phase的保留。Provider私有数据不进入Core权限/完成权威，不把opaque内容放成system指令；取消、恢复、配置/指令换界和未知请求不能盲目继承，预算与每请求字节/token上限保持。不是无界回放整个历史或任意开启云端存储。

## P1：当前任务投影陈旧，决策缺少可更新依据

唯一task.manage进度更新在第113轮；从114至400共287份请求，Next action完全相同：先诊断CDC再切换/验证。计划仍写“API currently routes to MySQL”，而第240—242、250等请求的Tool层同时保留postgres观测。计划是模型提案，stdout是一次观察，都不能自动升级为任务真相；当前投影却缺少清楚的版本/时间/提案现势性，容易给出互相冲突的决策背景。

最终18条failed_commands中仍有第8/9轮一次性的psycopg导入失败，而后来同python3、无env override的导入脚本已经成功15次。不能任意把一个成功当作所有旧失败已修复，但旧诊断也不应一直以未标明时效/相关性的高优先级当前条件压住核心验收。

|轮次|实际输入/选择|未闭合项|
|---|---|---|
|113|写入一次任务进度/下一步|随后未刷新该决策状态|
|113—239|500工具结果，Runtime outcome_advances仅1|Raw观察不等于业务覆盖；opaque DB推进可能未被计入，不能把499条全称无用|
|240|读过当前config且要求仍在，整块编辑拒绝|EOF多一个换行；它是局部事件|
|241|带明确拒绝反馈，下一步却去查DB/HTTP/进程|没有再次修改配置|
|242—250|读入口/配置/迁移文件，查Context和poll|不断新增观察，没有落实同一配置变更|
|265—399|426工具结果，Runtime outcome_advances仅1|最后一处迁移文件修改后再次长期观察/stop/start|
|399|仅剩1后续决策仍start CDC、git.status、read文件|最终诚实报告未完成|

没有证据证明上述动作每一个都无意义。可确认的是，要求始终保留、反馈也已经能进入请求，但具体假设/预期结果/实际结果/下一实验没有形成随执行更新的有界决策状态。单纯增加更多“不要重复”文字或强迫使用task.manage，尚无因果验收依据。

## P2：上下文是大量执行痕迹，而不是有效决策状态

401份日志的消息/调用参数字符中位数118356，最近assistant调用+Tool输出的字符占比中位数65.53%，消息数中位数48；这些是字符统计，不是token或费用测量。367份请求还注入还原正文，中位数23244字符。

严格检查完整Tool正文是否被还原缓存原样重复，仅1份请求命中；read feedback已进入239份请求、packing omitted0。不能把当前问题再简单归咎于正文缓存全量重复或提示被裁掉。更重要的是旧计划、历史事故、当前观测和应验收事项缺少清楚对应/排序，模型的400轮没有获得可靠的持续决策状态。

## 修复与验证顺序

1. 先修P0结果真值：以宿主执行阶段/真实spawn及settlement事实判断“未执行”，对已启动后的失败保持保守footprint；覆盖打印误导文本、实际写入、信号、timeout、stop与真正预检拒绝。
2. 修P1协议与公开决策续接：真实Core+Native+Responses wire验证返回项顺序、关联、phase/commentary、边界与预算，不能以仅DTO/短PASS代替。
3. 修P1决策状态：将当前目标、未落实行动、实际结果、尚未解决条件、证据版本/时间及下一实验分开，按真实执行更新；过去事故可退出热展示、原证据仍保留。模型声明仍不是权限或PASS。
4. 再做选择性打包/重复收敛，最后在明确授权的新单窗上验证完整业务质量。保持工具可用、Core权限、unknown不重放与旧证据，不用固定search配额或广泛禁用读取/会话。

## 证据范围与限制

完整typed轨迹解析、401逻辑请求机器扫描，重点请求层与下一动作审读；小型相关契约/函数完整读取，大调用方局部读取，未全仓审读。8个问题相关组件SHA与TB82冻结源码一致。两个本地机制测试和一个措辞对照，共3个Native fixture/8个loopback请求、0供应商请求；原benchmark及旧Runtime没有控制操作。

完整机器复核数据位于target/tb82-root-reassessment-20261011。代码/旧报告/原私有请求不改写，不上传完整请求正文或reasoning数据。此次只完成定位，尚未实施这些新修复；API/缓存/模型续接对原业务分数的相对贡献仍需修后对照。不能宣称找到唯一可验证的业务根因，也不能宣称修后业务通过。
