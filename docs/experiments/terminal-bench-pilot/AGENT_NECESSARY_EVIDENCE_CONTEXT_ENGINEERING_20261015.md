# E2：原始必要证据与当前节点上下文

2026-10-15，用户“继续”推进既有工程化设计中的 E2。本片已完成生产接线和本地 supplier0 验收。分支 main、HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027` 保持；既有未提交改动保留，没有暂存/提交或新付费窗。

## 实际修复

原装配只挑一份最近验证输出，其他节点的失败原文可能持续缺席；预算紧张时还删除调用或原件引用。持久观察只保存尾部，早先必要错误可能不可见。

现由既有 RuntimeActor/ExecutionState 提供原生、已过输出broker的工具文本：首尾片段共用原512字符总额度，保存完整工具文本SHA/字节数、两片段SHA和UTF8字节范围。恢复时校验范围/片段SHA和大小，完整短文本还校验整段SHA；旧快照没有身份/范围时明确unknown。工具文本可能是stdout的预览、含broker说明，不能把其SHA或字节位置当完整stdout原件的SHA/位置，也不能把范围/计数当业务通过。

原1536字符证据块现在优先保留稳定节点、调用与完整原件引用，再给最多两份见证公平分配原文。相同优先级缺口依既有决策轮次轮换，与NEXT DELIVERY CHECK一致；原失败回指的显式复核优先成对呈现。额外诊断、原文剪裁与未展示见证明确标记；JSON转义计入预算，采用有界二分搜索选择可展示长度。病态转义的身份保留引用字符串SHA及省略标记，绝不将散列或截断引用伪装成取回参数。

短文本被完整保存在既有尾部字段时，显示其原始开头，避免再次尾缀剪裁丢掉必要错误。长文本显示首尾，未观察中间段仍为部分；模型可用已有 `artifact.read(reference=artifact,start_line=1)` 自主读取原件。该工具沿既有目录边界、run谱系和sealed digest校验读取，不能从文本或URI标签推断读权限、文件可用性或业务成功。

恢复保护集合补充 Runtime 持久原生观察的封存原件引用：包括最近观察、稳定节点观察及原未解决失败。只解析明确引用字段，不扫描stdout/头尾正文；draft/伪引用不被提升为封存证据，原64项保护提取及谱系容量、未准入降级、digest/confinement保持。

## 接线与行为证据

| 位置 | 职责 |
| --- | --- |
| [验证契约](../../../crates/agent-contracts/src/validation.rs:18)／[公共观察](../../../crates/agent-contracts/src/context.rs) | 有界文本身份、首尾范围与旧格式兼容 |
| [原生观察](../../../crates/agent-runtime/src/execution/freshness.rs)／[观察校验](../../../crates/agent-runtime/src/execution/validation.rs) | 实际broker后文本捕获、持久与恢复检查 |
| [prompt装配](../../../crates/agent-runtime/src/prompt.rs:2016) | 轮换当前节点、双见证、原失败/复核配对、原件引用与统一计价 |
| [恢复保护](../../../crates/agent-runtime/src/actor/restore.rs:480) | 原生引用进入已有保护集合，不扫描外部正文 |
| [真实Native回归](../../../crates/agent-tui/tests/native_fact_channel.rs:1117) | 实际Core/broker/HTTP、窗口压力、同Task恢复及原件取回 |

新增Native用例16份种子HTTP、2份恢复HTTP，全部本地模拟供应商：两个真实子进程自然exit0但各自报告failed1，必要原文在长输出开头；加入12次无关读取和窗口压力，后继实际HTTP仍含两个节点的必要片段，SHA/范围与checkpoint观察一致。普通final没有提交Task完成；公共 `--resume` 后模型按实际胶囊引用调用artifact.read，读回旧run封存原件中的完整错误链。同Task身份保持；这不是付费模型自主选择的质量成绩。

本片另有六节点饱和/转义/公平轮换、原失败与实际回指复核配对、短完整文本开头、UTF8精确范围及篡改恢复拒绝、旧范围unknown、封存观察引用保护/正文伪引用不扩大保护集合的回归。格式器和实际HTTP的证据块均在原额度内，成本在ContextEngine正文打包前核算，未额外叠加无计价框架。

| 最终检查 | Windows | Linux |
| --- | --- | --- |
| Contracts / Core | 214 / 163通过 | 214 / 163通过 |
| Runtime库 | 538通过，1既有忽略 | 540通过，1既有忽略 |
| tool-runtime库 | 357通过，1既有忽略 | 359通过，1既有忽略 |
| Runtime回合 | 178通过，1既有忽略 | 178通过，1既有忽略 |
| Native | 13通过 | 13通过 |
| conformance | 16 / 11 / 5 / 3通过 | 16 / 11 / 5 / 3通过 |
| Clippy | contracts/runtime/tui all-targets，拒绝warnings，通过 | contracts/runtime/tool-runtime/tui相同严格检查通过 |
| 格式 | workspace fmt --check通过 | 同一源格式 |

命令、退出码、完整日志SHA、最终构建/ABI范围和源文件差异保存在 [本片收据](../../../target/necessary-evidence-context-engineering-20261015/delivery-receipt.json) 与本报告JSON。最终ELF原镜像networknone/read-only --help仅证明ABI可执行，未跑新原题裁判。9 Rust文件本片差异，524开工源码/锁文件逐字节另存，400旧报告逐SHA保持。

## 保留的首次失败

原红用例证明两节点原文仅显示一个；首次公共字段新增遗漏5处测试构造器，补齐。饱和样本最初把开头见证放在“旧后缀”的开头，实际应放在新prefix来源，独立夹具修正后验证新首尾语义。双平台首轮完整Native均12通过1失败，实际恢复请求将完整短文本当后缀再次剪裁，丢失原完整错误断言；修生产短文本处理并加回归，原断言保持，最终各13通过。所有首次日志原样保留，不被成功结果覆盖。

## 边界和下一片

原六节点/两关联来源/512字符观察/1536字符证据块/4096估算token工具面、Core审批/权限/effect/恢复权威以及默认OperatorClosureOnly保持。E2原件检索遵循公开工具；ContextEngine仍可替换，未私读记忆存储。原片段对模型是数据，不提升为system指令或验收。

首尾不保证包含任意中间错误；未展示范围与不可取回原件继续为部分或unknown，需要模型自主检索。声明target/阶段、源码SHA、exit0、自报计数、模板图和短文本完整均不证明加载服务、真实DB或最终交付成功。本片没有新模型采用/付费业务/远端CI/因果降本证明，没有旧预算冲销、未知副作用重放、旧窗复活或Docker资源清理。

下一片 E3 处理实际运行对象与声明区分、最终状态改变后的证据失效、原失败的适用对象/版本复核及最终成功消费者验证；E4再分开评价本地接线、CI、模型采用、原裁判业务与费用。完整方向见 [工程化设计](../../plans/agent-task-evidence-context-20261014.md)。
