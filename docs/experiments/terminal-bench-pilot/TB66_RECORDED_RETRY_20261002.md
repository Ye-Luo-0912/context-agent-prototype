# TB66 原题自主测试：记录后有界重试

2026-10-02，**NOT_GRADED_HOST_LOSS，正式评分缺失，未通过验收**。Agent自主执行约2小时59分58.784秒后，于上海19:11:33因本地relay连接失败结束；宿主launcher/runner/Harbor随后核验均不存在，relay无监听。普通Native失败终态已保存，原collect和分离裁判没有完成，不能填reward0、18项分数或沿用旧成绩。正式身份为`tb66-autonomous-e2e-dynamic-400-20261002-r2`，16:10:25启动，原launcher128536、Linux runner635。Runtime TaskId `65a23c8c-e4f7-4ed7-9548-fae60f8e5850`，Harbor trial `live-database-cutover__eqXHqXg`。结束后的有界离线决策反馈切片已实现并通过定向/GC保留回归，GC算法未无依据调参。机器记录见[TB66_RECORDED_RETRY_20261002.json](TB66_RECORDED_RETRY_20261002.json)。

最后宿主快照停在19:11:26：99次转发中98已结算，已知input3,219,140/output494,485，第99条缺最终用量、保留input143,583/output24,576预约。旧快照仍显示active_calls1及budget_unknown=false，这是宿主停止前暂态，不能当当前健康或费用完整性。最终provider-receipt/run-result/trial result/launcher exit-code缺失；不改写current或伪造final。Native最后逻辑调用确有3次尝试/2次有界连接重试并GaveUp，本地relay额外合格流重试记录0；不能将Native连接重试计作已发生的新供应商转发。

## 宿主丢失与留存

Native失败为`provider_transport`、`retryable=true`、exit1，task active/awaiting_operator_review、task_completed=false、checkpoint_saved=true；最后文件为`checkpoint-1790939493257-8a27a761-ace3-44de-8b89-152628d36bb7.json`。15个checkpoint长度/封套SHA-256均验证、TaskId一致、没有恢复或重放。原40输入、plan/grant/冻结controller及旧ELF摘要匹配。

宿主快照停止、本地relay无监听、launcher及Linuxrunner/Harbor均消失，确认故障边界是宿主编排/relay生命周期丢失。11:16监督工具另报code-mode-host.exe缺失、11:26恢复；两者时间接近不足以证明应用更新、用户操作或某特定进程导致宿主退出。Docker重新可访问后部分255退出时间记为19:31:55，是恢复时观测值，不能据此推算实际应用执行跨度；OOMKilled均false。

Agent实际产生的完整`/app`、api与entrypoint已从停止容器导出到本窗`host-loss-evidence`。没有原customer results/PG dump/裁判文件，不手动恢复数据库、补采集或重放原任务。五个本窗停止容器及网络按精确ID/label核验后已删除；三个本窗原始数据库/Redis卷仍保留作未评分取证资料，不是逻辑备份，未删除其他trial或用户数据。清理、导出、checkpoint核验均记录于本窗取证目录。

## 已完成的离线优化切片

真实轨迹出现4次edit.patch schema拒绝（old/op/path等结构字段）及若干invalid_request/ambiguous_match；均按原Core/工具边界处理。Core原拒绝只展示第一个缺失字段和通用恢复提示，没有fault节点的全体修复形状；原工具schema本就在模型工具列表中，未据此声称schema从Context丢失。对应反例由红转绿：现在由当前不可变`SchemaProfile`直接提供节点的required字段、有限字段类型/enum及额外字段规则；有界JSON最多2KiB，受限时报告omitted/truncated，不反射被拒绝的值或自由描述。编译profile与ToolSpec不同的fixture仍按真实验证profile给出提示，避免双重解释。

这段信息只写入model-visible ToolOutput和schema元数据。审批前拒绝、executed=false、effect/lease身份、参数验证、恢复围栏和OperatorClosureOnly保持；不自动改参数或替模型执行。真实Runtime/真实ContextEngine+脚本transport验证：错误提示进入同一task的下一次决策，改正后只发生1次dispatcher执行，3次model fixture请求，普通final不关闭任务；随后实际GC仍保留未验证错误及修复提示。

本窗最后观察驻留约0.5MiB、GC0，Context降级来自可选预算排除，未把这些计数直接当GC故障。本片没有改变GC算法/阈值或放松引用/语义终态保护；用43项实际GC保留、外置、背压、存储删除等定向回归验证新修复信息不会丢失。不是已证明模型质量提升、GC性能提升或完整长期自主验收。

实际检查：SchemaProfile22、Core lib161、Runtime feedback+GC1、Context GC43、conformance schema fault1通过；affected clippy警告拒绝通过（先修正1个新测试的unit-variant pattern警告），fmt/diff/文档检查收尾。未跑全仓CI，未人工修应用，离线后继供应商调用0。源码位置与摘要见JSON。

## 已完成的实现与接线

- Responses `request_timeout`漏列为不可重试：原解析器真实反例失败，加入该明确错误码后通过；auth、context长度、quota仍保持不可重试，输出/格式及已交付流的既有边界保留。
- 原relay只读嵌套error，漏记顶层code/message。现在两种结构都读取，只保存允许码、固定消息分类、SHA-256及事件类型计数，不保存自由格式错误/请求/回复正文。TB65旧文件缺少这些信息，不能据新实现声称其实际错误码已确认。
- 新policy仅在受信任整流缓冲、Responses `store=false/background=false`、无previous_response_id、仅客户端function工具时启用。完整错误事件后的流断开及未开始响应的HTTP408/500/502/503/504可消耗许可；原HTTP408模式及所有其他调用默认仍保留旧规则。auth/quota、半行/坏协议、未知工具副作用不由该许可重放。
- 每条合格失败先写私有`provider-retry-evidence.jsonl`并fsync，再发放下一次相同body的资格；记录失败即停，改变请求body即拒绝。同请求最多两次额外流重试，全窗最多八次；原native格式信用另允许一次修复，传输+格式总尝试上限4，全部仍进入460次本地转发总账。没有第二任务调度权威或工具授权。
- unknown记录和预约始终保留。成功重试只结算成功尝试，允许后续决策不等于旧用量恢复已知；reported totals只是已报告小计，未知预约不是已证明的供应商实际用量上限。Core、RuntimeActor、Checkpoint仍各持原权威。
- Responses function明确发送`strict:false`、保留原ToolSpec参数schema，避免默认严格化改写可选参数语义；本地JSON解析与Core审批/参数/效果校验保持。这遵循[OpenAI Docs函数调用规则](https://developers.openai.com/api/docs/guides/function-calling)。它是兼容性修复，尚未证明旧SSE失败由schema导致；[代理项目的相关报告](https://github.com/router-for-me/CLIProxyAPI/issues/5555)只提供调查线索。
- 开启已有native typed retry observer，导出`agent/context-agent/retry.jsonl`。被动观察新增首个模型时间、首个写入尝试时间、工具/失败分类计数、驻留峰值；session_end无timestamp不再抹掉最后typed时间。写入尝试不是Core Applied/Durable，GC计数0不是算法缺陷。

## 实际验证及限制

Windows：provider-openai lib174通过、provider全targets clippy警告拒绝通过、真实transport_checkpoint1通过；Python retry9、relay32、SSE7、autonomous11、pilot29通过/1 POSIX跳过。WSL原先受影响Python检查全部通过，再以最终HTTP分支重跑retry9/autonomous11通过；不是全仓CI。

新ELF在`rust:1.97-bookworm`内离线构建，SHA256 `adc4370e419b7afbe4f709acab7a41d824a99b518b4b83dffefa223df461957a`，目录`target-debian12-agent-retry`；旧ELF不覆盖。初次构建挂载Cargo缓存遮住cargo执行文件，未接触供应商，改为独立CARGO_HOME挂载后构建通过。原完整任务镜像的实际native离线证明：首次响应包含写工具调用后request_timeout，整流缓冲丢弃，工具执行0；相同请求第2次成功，失败记录fsync/unknown预约保留、原TaskId/checkpoint保存、task未关闭。r1本地假服务遗漏output_index导致协议失败的证据保留，修正fixture后的r2通过；不把fixture修复冒称agent修复。

Windows准备提示缺少Linux Docker/Harbor只属该宿主；实际WSL Harbor0.23.0、两原镜像、ELF ABI、JobConfig/TaskConfig、原五collect、模型路由均READY、零供应商预检。最初TB66准备包从未admit或模型调用；HTTP重试分支补齐后重新冻结r2，前一零调用准备包保留，不混入正式窗。

plan SHA256 `b06321f76576e84f56f305bf2038788f6f25d765677585a91c5acf0e9befa93b`。原commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、40文件、完整数据/负载/原独立裁判不变。普通agent自行实现及自验；外部probe/指导/旧失败回送/人工候选/旧恢复均无。冻结400决策、460本地proxy转发、16M已报告input加预约、3,276,800已报告output加预约、28800秒，无最低时长；请求output16384、已报告单次output24576/总token65536、输入余量30%。Plus路由为既有用户选择；本地proxy内部retry3不在本地转发计数中，不能当完整供应商费用审计。

旧TB64 r4的10个冻结证据及旧TB65的9个证据摘要全部匹配，旧unknown与预约不清账。当前`main / 50bccd2086bb7a6cce6adb7638635bb74440f027`，既有未提交改动保留、未暂存/提交/推送。

## 当前执行与后续

本窗运行中保持冻结，监督只读snapshot/原日志，没有save_receipt、应用probe或指导注入。宿主丢失后未重启或另开付费身份，原窗口和旧TB64/65未知预约保持。最后未知推理费用不称结算完整。

测评结束状态、未知预约、同task/checkpoint、冻结输入与本窗清理已收取；正式grade缺失作为事实保留。有界离线生产切片及真实Runtime/GC回归已完成。最终回执保存后已通过app工具暂停本监督，并核对状态PAUSED。完成原benchmark仍需解决宿主独立生命周期并另行运行获得原评分；这属于剩余限制，不自动开启新付费窗。
