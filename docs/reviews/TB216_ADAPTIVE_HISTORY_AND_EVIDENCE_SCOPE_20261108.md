# TB216：会话缓存、交付收敛与长期原生执行

2026-11-08，分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。用户要求继续优化 agent 本体，提高缓存命中和长期执行能力，并由原生 agent 执行任务。共享改动保持，未暂存、提交、合并、发布或运行远端 CI；TB215 的候选、四项质量问题及全部旧失败/unknown 保持。

## 本体与生产接线

1. `agent-runtime/src/budget.rs` 将协议前置布局的可选历史分段从固定最多四组改为按可负担容量约四分之一选择，最少四组、最多十六组。64 轮饱和历史在原有 16000 token 余量中，首个保留调用轮换由 16 次减为 6 次，保留红绿证据。最近六组、完整调用/结果配对、实际重算及非单调成本回退保持，不借用 Context 额度，不冻结 GC 或陈旧正文。
2. `provider-openai/src/gateway_session.rs` 和正式 Compose/项目配置增加 `OPENAI_GATEWAY_SESSION=magpie`。显式启用时，将既有隔离域/工作区/端点/Task/lane 的不透明路由键发送为 `X-Magpie-Session`；默认关闭，缺键不猜键，不接受任意头，拒绝超过 128 字节、首尾空白、非 ASCII 和控制字符。默认请求正文和 serving digest 保持；显式模式进入 digest/banner。与本机相同的 [Magpie v0.1.3266 接入契约](https://github.com/yetone/magpie/blob/v0.1.3266/docs/integrating.md) 及 `openCodeSeed` 源码支持该会话映射。它不是 Core 权限或缓存驻留证明。
3. 新增显式布局 `protocol_before_context_data`，仍走现有 RuntimeServices/Compose/ModelInput；当前 TaskAnchor/TaskProgress/Focus 快照作为带 `runtime_state` 名称的 User 数据投影，固定系统规则保持 System。旧布局默认角色不变，其他文字、协议和证据保持。它面向把 System 消息收集到对话前面的后端；本次未独立认证实际远端 token 模板或把所有缓存差异归于此项。Core 审批、效果身份、提交、恢复与完成权威保持。
4. `recent_work.rs` 在最多 24 条保留观察中，对至少三次相同原生调用形式、相同输出 artifact、已知正常退出的普通命令给软提示。跨越文件修改和计划修改仍可观察到重复结果，但不判定失败、验收或零副作用。运行/任务及原生参数/程序/cwd 关联观察，逐调用的 Scope/operation/turn/call 身份不被复用为授权。管理会话 launch key 与普通进程 invocation 分别处理；pending、未知、失败、验证关联及缺少原生事实不提供该成功模式。提示只在 User 层，不能阻断、重试工具或添加完成义务。
5. 共享固定系统规则要求在 Runtime 已报告额度内，优先形成必需交付、可运行基线和早期检查，再做可选扩张；同时区分声明、存在、推断与执行，复读摘要/明细、引用路径及证据范围。没有 APK 专用答案或硬编码语义裁判，仍遵守原有八句约束。
6. `autonomy.rs` 将长任务建议收尾窗口上限从 32 次提高到 128 次，保持约四分之一/min5 及原实际预算。192 次任务首提示由第 161 次提前到第 145 次；新增红绿回归，原截止时间和已用额度不变。128 次任务依然保留最后 32 次建议交付余量。该提示不增加准入或完成权限。

## 免费行为验证

真实原生二进制在本地受控 HTTP 场景执行 132 次决策，第 64 次响应故意中断并携带未接受写调用；同 Task 继续，最后调用真实验收器并经 Core 持久完成。核对 132 次扣减、160 次原上限、原 120 秒截止时间、恢复 1、unknown 1、129 次接受写入及未派发半截调用。Task 数量取自最终类型化状态，而非假定存在的创建事件。该 fixture 是机制证明，不是 132 次供应商质量成绩。

原生 Chat HTTP 场景验证正式项目配置接入会话键：连续调用的头等于实际 `PromptCacheRouting::key_for`，不同 Task 隔离域不同；同样的数据布局可正常可信完成，也仍然拒绝未授权写入。默认 digest 保持、空键不发、字段值边界、原有布局/预算、普通 final 未完成、旧快照不退款等分别回归。

最终 Windows/Linux 各 634 个不同定向检查通过，未将重复执行重复计数，provider 的一项 ignored 不计通过。最新契约、收尾、自治、packing、原生入口与未受后续规则改动影响的 provider/布局/重复观察检查分别核对；相关严格 Clippy、构建通过。[最终去重矩阵](../../experiment-evidence/tb216-agent-cache-and-long-run-20261108/final-verification-summary.json)。没有全仓或远端 CI 成绩。测试目标名拼写、fixture 初版事件断言及逐调用 Scope 关联问题均保留原失败记录后纠正。

## 原 APK 的真实任务

全部新任务只带相同原 APK（39239070 字节，SHA256 `6be02820554fef25d77c3887ac6c0a66fd835b598fb806eb49382aa17ccd3c56`）、4937 字节原业务说明和软件 bootstrap。没有旧分析/候选导入、途中提示或人工修候选。调用始终是原生 `agent-session --settings=... --goal-file=...`，RuntimeActor 组织所有回合，没有 Python 控制器或 credential relay。

三窗保持 `opencode-go/deepseek-v4.1-flash`、Chat 非思考、64K 上下文、16K 输出、3600 秒新决策准入、默认三次外层恢复及 SDK 已有有界格式再生成。决策规划逐窗明确记录，不补发旧 Task 额度，直接路径没有旧 relay 的独立累计 token/费用闸。

| 窗口 | Task | 决策 | 已知输入/输出 | 缓存输入占比 | 实际结果 |
|---|---|---:|---:|---:|---|
| 初版分段/证据规则 | `d9330c14-35ef-479f-b0e6-8577feeead2e` | 256/256 | 14349592 / 68916 | 121216，0.84% | 解析循环，未交付必需报告，未完成 |
| 会话/数据布局/重复结果 | `741fb7ca-ea34-4b3b-ad20-48336793c158` | 192/192 | 10371357 / 59254 | 5712256，55.08% | 完成较多取证及 REPORT/findings，缺其余交付，未完成 |
| 交付优先/扩大建议窗口 | `8d8454ea-72d5-4643-a2e8-26c360f7e2c4` | 128/128 | 6438460 / 52496 | 0，0% | 五份文档生成，基础清单及只读复现通过，引用错误未解决，未完成 |

前两窗 Core unknown 均为零，已知失败用量仍保留，原生退出 2、检查点与预算核对后分别封存。[初版审计](../../experiment-evidence/tb216-agent-cache-and-long-run-20261108/native-adaptive/live-audit.json)、[会话版审计](../../experiment-evidence/tb216-agent-cache-and-long-run-20261108/native-routed/live-audit.json)。未从文件存在或缓存命中推断完成。

第三窗也退出 2、保存校验过的检查点，Core unknown 为零且没有 CompletionRecord。[最终窗口审计](../../experiment-evidence/tb216-agent-cache-and-long-run-20261108/native-delivery/live-audit.json)。模型自行生成五份报告及 19 项证据，纠正 JSON 转义和摘要后，固定验收最后仍返回 `valid evidence references`；该次检查的实际基础事实和无网络只读清单复现通过，但整体 `ok=false`。结束后只读定位到 `/architecture/evidence_ids` 引用了索引不存在的 `EV-CLASSES`，未反馈或改写候选。[结束后引用诊断](../../experiment-evidence/tb216-agent-cache-and-long-run-20261108/native-delivery/final-reference-diagnostics.json)。另有两次 bare `python -c` 不匹配既有绝对程序前缀而被 Core 拒绝，未因此修改权限或绕过检查；末尾进度与执行 disposition 混合提案仍被拒绝。

本轮三窗合计 576 次逻辑决策，Core 已知输入 31159409、输出 180666、缓存输入 5833472（合计占比 18.72%）、unknown 0。该 unknown 仅是本轮原生 Core 口径，不清除 TB214/TB215 的旧未知预约。三 Task 均未完成，不能把第三窗文件齐备、第二窗 55.08% 或任何单项基础检查当成完整成功。本轮没有生成“已验证完成”的交付包，也未执行完成后的冷恢复证明。

初版结束后只读检查其原生日志：同一普通命令的授权 Scope 每次不同，原有反复读取提示也不覆盖此模式。原生调用形式及输出 artifact 的 24 条窗口中，第 22 次决策后已有三次相同结果，全程 32 个可观察窗口；这是结束后的诊断，未反馈给旧 agent，也不证明它收到新提示后的质量。[观察记录](../../experiment-evidence/tb216-agent-cache-and-long-run-20261108/alpha-repeat-observations.json)。

## 解释与剩余边界

会话版实际缓存读取提高，但同时改变了状态布局、会话映射、提示及模型轨迹，不能作为单变量因果或真实账单降幅。第三窗前段仍报告零缓存，必须保留波动；本地字节/消息前缀稳定、供应商 token 缓存、费用和任务质量分别报告。目录模型标识与费率来自本地 catalog，不认证远端部署或账单。

Magpie 起初没有响应，激活既有应用后只读 hello 确认版本 0.1.3266；没有修改全局供应商、账号、路由或隐私设置。外部 Go relay 不在实际调用链，未以其会话指纹逻辑解释本次缓存。运行状态数据布局是明确配置选项，不是所有应用的默认角色迁移。

当前仍是单项目/会话进程的原生入口。跨进程预算接管、多项目全局调度、Dart 完整恢复及 APK 修改/内购不在本轮已验证范围。源码机制、生产接线及定向回归有证据；真实任务准确持续到完成和稳定缓存收益仍未达到。后续优先解决证据引用自检、普通命令可执行形式发现及进度/报告接口的恢复体验；保留本次真实失败，不通过手改候选或降低验收美化成绩。选定差异的精确重放、格式、文档及 diff 检查见 [源码验证记录](../../experiment-evidence/tb216-agent-cache-and-long-run-20261108/source-validation.json)。
