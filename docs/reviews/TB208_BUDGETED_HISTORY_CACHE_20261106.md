# TB208 容量约束下的历史分段、schema稳定化与供应商验证

2026-11-06，本轮把缓存与Runtime输入容量、Context必要证据和Core调用校验一起优化。`ProtocolBeforeContext`下的历史保留增加有界分段，等价验证检查集合的工具schema采用确定性ID顺序。Windows/Linux各91项定向检查通过，沿既有DeepSeek Flash完成16次有界供应商请求，16个答案全部正确。

## 生产改动与边界

原历史选择器尽可能用满provider send-only headroom。容量饱和后，每次追加一组交互就移动一次尾部起点，从而改写协议前缀。新选择器只在已有`protocol_before_context`布局下，用最多三个已可负担的可选槽位形成至多四组的分段。最新六组交互保留原投影规则，完整审计TurnFrame不变。没有额外headroom、其它布局及活跃opaque continuation继续使用既有选择策略。

分段选择不会增加输入容量，也不会占用Context原有分配。候选重新经过真实协议投影估价，因为正文去重和checkpoint回执可能产生非单调成本。现有固定输入回退、必要正文重材料化、最终发送上限和消费ACK仍是最终约束。生产接线位于[预算选择器](../../crates/agent-runtime/src/budget.rs)及[Runtime模型准备](../../crates/agent-runtime/src/actor/model.rs)。默认布局仍为`CurrentStateLast`；现有`AGENT_PROMPT_LAYOUT=protocol_before_context`配置启用该分段策略。

源码复现还确认，同一组检查仅反转顺序，就会重排工具schema的`validation_check_id.enum`。现在使用现有定义映射的有序键生成枚举。检查ID新增/删除仍改变schema，同ID定义修改仍触发原时间边界缩窄和Core拒绝，模型输出、schema稳定或缓存命中都不成为授权。[schema接线](../../crates/agent-runtime/src/surface.rs)的回归先失败后通过。

## 与其它部分一起验证

本地Runtime + SimpleContext + Core场景验证了最新六组完整调用/结果、当前指令、必要正文、原输入上限、消费ACK与实际可见内容一致，并确认已结算工具没有再次派发。另覆盖没有额外headroom时的必要正文压力、取消重材料化后的同Task继续、失败准备围栏、opaque成本、旧checkpoint费用及unknown保留。普通final仍不完成持久Task。

每个平台的去重检查为：历史策略3、工具面31、真实Runtime输入预算10、自治40、缓存预算恢复2、用量审计3、供应商fixture本地演练2，合计91。Windows严格Clippy覆盖受影响库、Runtime集成测试及对照fixture。本轮完整审阅新增差异，局部读取相关预算、工具面、组装、Core校验及relay转换路径，未进行全仓库审计或全量CI。

## 真实供应商对照

沿用已有DeepSeek Flash / Chat / 非思考模式与凭据。两臂均为协议前置布局，单次512输出上限、32768上下文、供应商默认采样、无传输重试。八个阶段按AB/BA交替执行，每次至少间隔5秒，每臂独立隔离nonce。基线使用原greedy保留，候选使用新分段；查询必须返回当前指定的最新六条源观察值、revision与guard。历史与工具结果为受控fixture，使用生产PromptAssembler和Provider，没有真实工具派发。

预算预先限制16次转发、800000输入含unknown预留、8192输出和30分钟宿主。付费前完成16次loopback演练并冻结可执行文件及源码。运行实际耗时93.875秒，窗口内源码未变。两个方案的必需六条观察相同，候选减少了更旧的可选历史，因此这是保留策略对照，不能解释为等输入布局实验。

| 指标 | 原greedy | 分段保留 |
| --- | --- | --- |
| 请求/正确答案 | 8 / 8 | 8 / 8 |
| 输入token | 51262 | 44028 |
| cached输入token | 4480 | 24960 |
| token加权缓存命中率 | 8.74% | 56.69% |
| 上报覆盖率 | 100% | 100% |
| 输出token | 898 | 898 |
| 完整provider调用p50 | 1164ms | 962.5ms |
| 完整provider调用p95，nearest rank | 1359ms | 1709ms |
| 首段可见文本p50 | 758ms | 608ms |
| 客户端公共字节前缀下界合计 | 21504 | 144384 |

候选输入减少14.11%。采用相同公开峰时费率估算，输入费用从0.01406148降至0.00587016美元，减少58.25%；含输出总估算费用减少54.11%。此为统一费率计算，未查询账户账单。费率于2026-11-06核对，来源为[DeepSeek官方价格](https://api-docs.deepseek.com/quick_start/pricing/)。延迟中位数下降而p95上升，当前样本不能证明稳定的延迟改善。

## 账本与请求边界核对

原持久账本合计16次接纳/16次结算，95290输入、29440 cached输入、1796输出，unknown0、预留0、重试0，closed且active0，宿主exit0。每条客户端用量与relay记录逐项一致，两臂16个答案全部通过独立预期值比较。

直接Provider调用没有重试包装器的`attempts`注记，因此客户端该字段为0；实际物理次数依据relay和正式诊断各16次核实。旧relay的API安全工具名别名会改写类型化函数名，使客户端HTTP摘要与上游转发摘要不同。审计使用冻结fixture、原nonce及相同构建库，在loopback重建16份请求；客户端16/16摘要匹配，经过原relay转换后的16/16上游摘要也匹配，没有新增供应商调用。Chat账本的`request_input_sha256`不是本轮身份核验依据，核对使用完整请求摘要。原始核对失败记录与补充证明均保留。

通用诊断中的`input_modified`仍覆盖两臂每次变化，因为完整输入数组包含动态尾部；公共字节前缀下界才能显示协议段内部的稳定增长。这个分类范围与供应商实际cache token分开解释。

原始调用、逐行账本、重建证明和统计见[本轮证据](../../experiment-evidence/tb208-budgeted-history-cache-20261106/)及[结果JSON](../../experiment-evidence/tb208-budgeted-history-cache-20261106/comparison.json)。TB205/TB207封存继续保留。本轮文档、格式、空白、基线补丁重放及文件摘要检查通过。

## 后续范围

本次结果支持在同类容量压力、当前源观察检索场景中使用有界分段；其它任务分布、长期编程质量、更多供应商及重复实验需独立验证。没有额外send headroom时仍会逐轮移动窗口。后续可细化协议段与动态尾部的诊断，并继续检查历史选择的准备成本；不能为稳定前缀冻结Context选择、必要证据、GC或权限变化。
