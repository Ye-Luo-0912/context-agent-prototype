# TB181：单次输出预算的统一声明与准入校验

**已完成通用预算配置修复与免费验证，没有新真实供应商窗口。** 单次输出、上报用量容差、上下文输入余量和全程总额现在明确分开；Native环境、relay上限及派生元数据共用受校验的计划声明。现有正式profile仍为单次16384，不自动增加预算或重试。

## 已复现的问题

TB180已确认第9次响应触及max_output_tokens，但全程9/400决策和8h时间尚未耗尽。继续检查生产入口发现：plan声明了per_request_requested_output_tokens等字段，_legacy_make_config仍固定OPENAI_MAX_OUTPUT_TOKENS=16384，_legacy_relay_options也分别写死16384/24576/65536。即使受信任新配置明确声明其他值，实际执行也会被旧常量覆盖；preflight只比对模型，没有核对两个消费者的预算是否一致。

新增回归实际复现了Native/relay与32768声明不一致，以及准入未拒绝二者偏离。Rust红回归另复现budgeted_context_window在margin=0时提前返回，未拒绝输出预留占满上下文。派生输入经余量取整后为0、输出超出Native请求编码u32范围也补入同一启动边界。

## 实现和通用接线

- request_budget_policy(...)按显式参数构造预算字段，并推导estimated_input_budget和send_budget_window；request_budget_from_plan拒绝缺失、坏类型、无效范围、陈旧派生值或单次输出预留超过全程输出总额。
- fixed_policy只在一处定义现有默认，prepare去掉重复的预算常量。所有调用共享构造路径的模型profile均适用；没有按GLM/Magpie/其他模型名分支。正式固定profile仍要求其原声明，不允许手改JSON扩大已冻结窗口。
- Native环境读取同一plan中的context_window、单次输出和input margin；relay读取同一plan中的请求输出、上报输出容差及上报总量界限。preflight纯构造这两份配置，发现预算不一致就在provider/ledger准入前拒绝。
- Native组合根始终检查上下文必须大于输出预留、输入余量取整后非0、输出可表示为请求字段u32；这些检查不因margin=0而跳过。RuntimeActor、Core权限/效果、重试分类、unknown结算和OperatorClosureOnly保持。

官方[推理预算说明](https://developers.openai.com/api/docs/guides/reasoning#allocating-space-for-reasoning)指出max_output_tokens还约束推理等生成部分，可能在可见结果前耗尽。本切片按该预算区别修复配置接线，没有把OpenAI建议值当成GLM的实测需要，也没有猜测供应商内部思考档位。

## 可复核的配置示例

| 字段 | 现有默认 | 免费模拟的显式示例 |
| --- | --- | --- |
| 单次请求输出 | 16384 | 32768 |
| 单次上报输出预留 | 24576 | 49152 |
| 声明上下文 / input margin | 65536 / 30% | 65536 / 30% |
| 可用输入预算 | 34406 | 22937 |
| 发送窗口 | 50790 | 55705 |
| 全程输入 / 输出总额 | 16000000 / 3276800 | 保持相同 |
| 决策 / 转发 / Agent / host | 400 / 460 / 8h / 9h | 保持相同 |

更大的单次输出会占用输入空间，并可能增加一笔unknown的预留，不能只修改一个数而保留陈旧元数据。示例仅保存于本轮validated-budget-examples.json并通过脚本模型验证，没有启用为真实profile，也不保证GLM在该值下完成原题。原总预算并不承诺400轮都能使用单次最大值。

## 实际验证与限制

| 验证 | 结果 |
| --- | --- |
| Python新预算及准入回归 | 先红后绿，涵盖两个消费者、默认不变、坏范围/类型/派生值和配置分歧 |
| Windows / Linux agent-compose库 | 各58通过；零输入空间和编码范围回归转绿 |
| Windows / Linux综合Python | 各253项，跳过6/5项，其余通过 |
| Windows / Linux直接续行调用方补查 | 候选/运行态入口各13项通过，预算及unknown围栏保持 |
| Windows严格compose Clippy、workspace全target编译、fmt | 通过 |
| 最终v2实际Native证据 | 每平台4场景、4个fake上游请求、2工具；真实供应商推理0 |

实际Native使用生产预算构造代码。默认16384在脚本模型阈值下收到不完整终态，工具未执行、未知输入/24576输出预留保持、没有自动重试；显式32768确实出现在3个实际HTTP请求中，Native banner的发送窗口为55705，并经Core完成精确文件交付，持久Task仍待操作员。两项直接注入非法Native环境的负例在启动前拒绝，网络请求0；错误原因指向输出/上下文或u32，不借其他失败分支证明预算校验。Linux在原镜像network=none中执行，Windows只连接本地fake服务。

综合回归曾发现旧日志单测仅写debug_model_requests、没有完整预算声明；按新契约补齐该测试数据后，双平台完整套件通过，没有添加静默运行时默认。Native证据脚本v1继承了容器日志路径，v2将本地重试日志收进隔离证据目录并复核；v1保留，Windows旧路径未创建文件。脚本预算阈值和用量是合成输入，不能当成真实tokenizer、性能或迁移质量证明。

完整命令、红绿记录、源码快照、两平台二进制、Native事件与ledger位于experiment-evidence/tb181-request-output-budget-binding-20261028，封存入口FINAL_AUDIT.json。读取范围为选定生产接线、预算计算、直接调用方和必要回归；workspace check不是全仓测试或远端CI。

旧TB180仍reward0、无18项CTRF，unknown预留144139输入/24576输出保持；旧候选和证据不改写。本轮没有恢复Native、手工重放unknown、改模型思考强度、创建付费身份或heartbeat、提交或推送。后续真实配置选择与复测需在新鲜方案里明确，不能从这份免费验证自动继承已用完的TB180授权。
