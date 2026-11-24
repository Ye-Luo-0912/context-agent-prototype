# TB90 验证证据机制修复（2026-10-14）

状态：`IMPLEMENTED_LOCAL_VALIDATED_SUPPLIER0`。用户已授权修复后再测一窗；本报告保存时尚未准入新的付费窗。原TB90仍reward0、13/18，旧FINAL、未知预约和原候选不改写。

## 实际故障与本次接线

原轨迹自测把4xx负向响应相等当作主要写入对比，脚本内负面布尔值却不使进程失败，改写检查定义后六项全部unobserved；原始信息部分可见仍未形成可靠闭环。本次修复通用证据机制，不手修原题SQL/API，不将原裁判答案写入模型提示。

- [报告契约](../../../crates/agent-contracts/src/validation.rs)：新增有界 `ReportedValidation`。这是子进程报告的计数断言，既不是宿主验收，也不是Core PASS；外部producer伪造native facts仍被清洗。
- [原生采集](../../../crates/tool-runtime/src/tools/validation_report.rs)：process.run与session start/poll/stop共用有界流采集，观察明确的 `agent.validation.v1` 单行报告；按原进程区分stdout/stderr，跨片段解析，聚合时不让后面的pass覆盖同次调用的fail。普通任意JSON/布尔字段不自动成为验证结论。
- [Runtime关联](../../../crates/agent-runtime/src/execution/validation.rs)：保存未解决负面观察及其原定义、源码版本和来源。新定义仍未验证，旧负面证据继续可见；poll观察原启动定义，不能给重写的新范围背书。无报告的exit0、其他范围成功不会清掉报告失败；同一定义的后继原生自然exit0且明确报告正常成功用例后，只解除这条建议观察，仍不铸造受信验证或任务完成。
- [必要原始信息](../../../crates/agent-runtime/src/prompt.rs)：单独的user-role `ORIGINAL VALIDATION OUTPUT` 保留准确的已交付工具文本后缀、原始artifact引用、进程/报告分离、观察时间、旧范围与截断标记；超预算显式省略，不伪造缩短后的引用。原始全文通过公共artifact.read取用。该片段单独计价后再做Context打包，保留原检查图1536字符、TASK PROGRESS2048字符及行动/预算/session通道。
- 原检查图新增 `reported_failed`、`reported_unknown`、`prior_unresolved`、`no_positive_report` 与 `positive_unobserved`；只有拒绝用例被报告通过时，正常成功路径仍明确未观察到。检查源优先级同步覆盖报告失败/未知和无正向报告的检查。
- [默认策略](../../../crates/agent-contracts/src/context.rs)要求稳定检查定义、有效成功与拒绝分支、可执行断言、已知失败对照、符合任务方向的度量，以及最终状态/独立重建后的正常写入读回、交付入口和并发方式；要求失败或未观察的必要检查非零退出并报告。保留原跨交付物核对、权限/未知副作用和八句策略约束。这里是模型执行策略，不是框架替模型生成了完整业务oracle。

## 大事件接收修复

[relay](../../../scripts/terminal_bench_pilot/credential_relay.py)的完整缓冲Responses事件/行上限改为复用既有32MiB完整响应存储预算；上游raw仍64MiB。仅对完整合法大JSON做无损字符转义规范化，保留要求的opaque项、文本、参数和未知字段/JSON类型。Native传输上限同步32MiB；语义续接状态8MiB、模型token/工具/授权/未知用量边界保持，真实越界仍拒绝。旧2MiB只作诊断阈值。

完整推理项用于后继输入，参照[官方Streaming events](https://developers.openai.com/api/reference/resources/responses/streaming-events#response.output_item.added)。不解密opaque，不依据事件前缀删除字段，不声称TB90未保全的大字段一定由转义、padding或重复造成。

实际最终ELF（76,312,624字节，SHA `433177293a2778d9b2e697fee86ed49383c594a0c5cef14736e59e0f7889e495`）在原题固定镜像、network none下经真实Native+relay跑2次本地HTTP、0供应商、0工具：9,000,441字节单行通过，3,000,000字节必要续接值在下一实际请求中逐SHA一致；未知预约0。该独立合法大事件复现证明传输封套修复，不是原付费业务通过。

## 已执行验证

| 验证 | Windows | Linux |
| --- | --- | --- |
| 实际Native/Core/broker/请求投影 | 9通过 | 9通过 |
| Contracts / Core | 212 / 163通过 | 212 / 163通过 |
| Runtime | 524通过，1既有忽略 | 526通过，1既有忽略 |
| tool-runtime | 355通过，1既有忽略 | 357通过，1既有忽略 |
| provider-openai | 192通过 | 192通过 |
| Conformance unit / integrations | 16 / 11 / 5 / 3通过 | 16 / 11 / 5 / 3通过 |
| 7受影响包 all-targets Clippy | 通过 | 通过 |

Python SSE26、关联ledger/terminal/retry85通过；fmt通过。新增真实Native用例覆盖报告失败但exit0、范围重写、session原身份、70,000输出token模拟打包压力和checkpoint公共Core恢复后的同Task/新Run、准确原始片段/指针；仍是脚本化本地HTTP回归，不冒充实际付费模型自主验证。

保留首轮失败日志：一个新unit夹具整块覆盖metadata丢失自身native facts、一个新Native夹具poll误取紧前的task.manage结果、全库检查发现原策略条款被移除，均修正并复验；未放宽生产事实或既有断言。Linux首次无init的容器中3个进程清理测试失败；另起受控子进程复现无init为Z、有init被回收，再以init完整复验通过；未重观测原失败PID，不将此直接归因生产回归。首个大事件夹具空grants被CLI拒绝，改用一条未使用的有界fixture grant后通过，原日志保持。初次fmt受Windows映射文件限制，最终fmt gate通过。

## 范围与下一步

16个Rust文件（15修改、1新增）及2个Python文件涉及本轮实现/回归；完整diff与真实命令、stdout日志SHA和回执保存于 `target/tb91-agent-verification-repair-20261014/`。未暂存、提交、清理或重置继承的共享工作树改动。

362旧报告/证据、523个旧TB90源码副本、原ELF逐SHA保持。旧unknown不退回、不重放。不能把结构化报告、原始输出呈现、本地回归或更多可见上下文当作业务通过、持续部署覆盖或因果降本。

下一步沿本次用户授权执行一个新的原始环境、原题原裁判完整付费窗：不导入旧candidate、Runtime、checkpoint、数据库或裁判反馈，不注入人工API修复；保持400决策/460转发/16M input/3276800 output含未知/8 active小时、gpt-6-luna Responses max、maintenance0。运行期间源码/ELF/controller/配置/原题/预算/候选冻结，只读监督，原裁判、最终审计和独立解释后停止监督，无自动后继窗。
