# E1：有界需求节点与证据关联

用户要求“按照你说的工程化继续”。本片于2026-10-14开始、2026-10-15完成本地验收：复用现有 TaskAnchor/ExecutionState 的六项检查作为需求节点，把层级、依赖、原定义和实际观察接入模型上下文。没有新开付费窗，供应商请求为0。共享工作树原分支 main、HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027` 与既有未提交改动保持；本片不是 main 已提交或远端 CI 的证明。

## 实际行为

`task.manage.validation_checks` 增加可选 `relations {parent_id, depends_on}`。显式无父节点属于用户目标；缺少关系的旧记录保持 unknown。原ID作为稳定节点身份，定义用完整序列化提案的 SHA 派生；父子关系和前置依赖分别拒绝循环、悬空、重复、自引用和超界。通过现有锚点CAS更新，不另建调度器。图是建议与证据关系，模型仍选择执行方法；父节点、依赖、报告或计划勾选不产生 Core 授权、验收或自动执行。

ExecutionState 新观察保存原提案和定义；多次失败保留首个未解决失败及其原提案，最近观察独立保存。改写定义后旧观察仍属于旧范围。移除提案后，未完成证据成为 `retained/history_only` 行，既不会被同名新成功自动清除，也不会强迫模型修复已弃用分支。实际 session poll 沿原启动 operation 和提案关联，即使当前锚点已改写或移除该节点。原源码 SHA 描述已观察字节，不证明服务加载版本或数据库最终状态。

当前节点与保留证据共用原六行容量。提案无法容纳未完成证据时明确拒绝；新关联不能挤掉满表的未完成证据。旧快照可能已有不同满表提案，这种情况下仍保留原表，原生调用在 journal/artifact 保留，另标 `association_overflow`；缺关联保持未知。新旧定义和历史提案在冷恢复时校验身份、定义 SHA 和范围，篡改拒绝。

模型实际输入使用原1536字符检查块的 `REQUIREMENT GRAPH`。先保留全部六项ID、状态、父节点/前置关系、源码当前性和历史标记，再按预算提供定义/原失败引用和描述；被省略详情明确计数。边用行号指向同块中的稳定ID，缺引用为 unavailable。原始失败文本和完整原件引用沿既有独立证据块保留。整个检查块仍在 ContextEngine 正文打包前计价，未增加无预算的新框架。

## 生产位置与本地证明

| 位置 | 本片职责 |
| --- | --- |
| [contracts/validation.rs](../../../crates/agent-contracts/src/validation.rs:107) | 关系提案、六节点图校验、原失败定义及公共观察视图 |
| [task_manage.rs](../../../crates/tool-runtime/src/tools/task_manage.rs:92) | 真正可调用schema与提案校验 |
| [task.rs](../../../crates/agent-runtime/src/task.rs)／[actor/turn.rs](../../../crates/agent-runtime/src/actor/turn.rs) | 现有CAS和活动执行证据容量检查 |
| [execution/validation.rs](../../../crates/agent-runtime/src/execution/validation.rs:37)／[state.rs](../../../crates/agent-runtime/src/execution/state.rs) | 原定义、原失败、移除后历史、容量和恢复校验 |
| [actor/tools.rs](../../../crates/agent-runtime/src/actor/tools.rs)／[actor/model.rs](../../../crates/agent-runtime/src/actor/model.rs) | 原session继承及当前投影 |
| [prompt.rs](../../../crates/agent-runtime/src/prompt.rs:2178) | 有预算的图和省略呈现 |
| [Native行为回归](../../../crates/agent-tui/tests/native_fact_channel.rs:1112) | 实际Core/broker/HTTP、长上下文、原失败和公共恢复 |

新增Native用例有20份种子HTTP及2份恢复HTTP，全部本地模拟供应商：提出三节点图、实际启动原生session、改写并移除检查、poll原session、返回原exit7/错误原件、拒绝循环提案、加入12次无关读取与窗口压力、普通final后以公共 `--resume` 恢复。同Task、新Run、原定义/启动operation及失败仍可辨识；Task没有被提交为完成。另有六项48字符ID、密集合法依赖、转义/长需求和末项失败的预算回归，以及越容量/历史篡改/旧格式兼容/模型伪造status与grant拒绝用例。实际Root/context/Native读取与本地执行已完成；没有读取或解密旧付费私有请求来注入新模型。

最终检查：

| 检查 | Windows | Linux |
| --- | --- | --- |
| Contracts / Core | 214 / 163通过 | 214 / 163通过 |
| Runtime库 | 532通过，1既有忽略 | 534通过，1既有忽略 |
| tool-runtime库 | 357通过，1既有忽略 | 359通过，1既有忽略 |
| Runtime回合 | 178通过，1既有忽略 | 178通过，1既有忽略 |
| 真实Native | 12通过 | 12通过 |
| conformance | 16 / 11 / 5 / 3通过 | 16 / 11 / 5 / 3通过 |
| Clippy | contracts/runtime/tool-runtime/tui，all-targets、warnings拒绝，通过 | 相同范围通过 |
| 格式 | workspace fmt --check通过 | 同一源格式 |

最终独立ELF已从同一源码以固定离线builder构建，原题镜像 `network=none/read-only --help` ABI检查通过；这里只证明ABI，不是原题业务执行或评分。ELF大小/SHA、真实命令、完整日志SHA与退出码保存在本报告JSON及 [本片收据目录](../../../target/task-evidence-graph-engineering-20261014/delivery-receipt.json)。

## 首轮失败及修正

保留所有首次日志，不把它们写成成功：初次新契约用例有Rust类型推导错误，修测试后原实现真正因未知relations拒绝；新增schema误用了Core profile不支持的 `uniqueItems`，导致Native请求0，已去掉该关键字、保留提案层唯一性校验，未放宽Core profile。首次新session夹具误把相隔三次调用的poll按上一次调用找句柄，修独立夹具原启动回指。随后双平台完整Native各10通过2失败；typed surface明确为4104>4096的schema硬拒绝，未开始供应商请求。压缩重复schema说明后相同必需工具组合各12通过，原4096上限保持。首次并行编译中fmt写文件遇Windows映射锁，完成编译后重做格式检查通过。

## 验收范围和下一步

13个Rust文件发生本片差异，开工前524源码/锁文件逐字节另存，398旧报告/证据逐SHA保持。未暂存或提交、改写旧FINAL、恢复旧付费窗、冲销未知预约或清理旧Docker资源。

E1本片实现的是六项需求/验证节点图，尚非任意规模完整工作流或自动完整任务分解。依赖是建议关系，不是新的调度权威或强制执行门。声明阶段/target、源码当前、exit0及子报告仍不能证明真实加载对象或最后交付；没有新的付费模型采用、原题原裁判业务成绩或因果降本结论。

下一片E2应围绕当前节点、相关失败和复核缺口公平装配原始必要片段，记录来源/SHA/范围/完整性/未观察范围和取回入口，在饱和实际HTTP证明统一计价。E3再处理实测运行对象、状态变化与最终消费者验证生命周期；E4继续区分本地接线、CI、模型采用、原裁判业务与费用。实施方向见 [工程化设计](../../plans/agent-task-evidence-context-20261014.md)。
