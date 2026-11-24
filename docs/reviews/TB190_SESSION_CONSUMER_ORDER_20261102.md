# TB190：异步检查的消费者顺序与poll预采样

**继续检查TB187相关验证路径，修复了有限异步检查无法记录消费者顺序，以及poll缺少原始检查预采样的两处问题。** 已在真实Actor/Core、本地Python会话和checkpoint中验证接线。按用户要求只执行11项相关单元回归、Windows三项相关集成检查及Linux一项新增会话检查，没有运行全部单元测试或供应商任务。

分支`codex/tb190-session-consumer`，HEAD仍为`50bccd2086bb7a6cce6adb7638635bb74440f027`。开工933项共享工作树改动，原有TB188/189和其他改动保留，无暂存、提交、重置或清理。本片证据在`experiment-evidence/tb190-session-consumer-20261102`。

## 确认的问题

1. **已经完成的独立会话检查缺少可达的消费者顺序证据。** `associate_validation_check_pinned`只对process.run/verify.run关联清理后的消费者；process.session即使明确绑定受管服务、在准备完成后才启动、自然exit0、输出排空并报告完整delivery信息，也无法得到consumer_after。旧实现回归实际返回`consumer_order_unobserved`，因此重复运行同类会话检查不能补齐缺口。[先红记录](../../experiment-evidence/tb190-session-consumer-20261102/red.log)。
2. **poll执行前没有继承原始check，外部目标被执行后采样的未知状态覆盖。** 工具契约让poll继承启动时的check，但Actor预采样只读取当前参数中的validation_check_id；普通poll省略此字段时没有采样该check的目标。结果关联虽然找回原始定义，却在观察poll影响后重新解析目标，可能保存SourceUnknown。新增真实Actor/本地进程用例复现了这个遗漏：[接线失败记录](../../experiment-evidence/tb190-session-consumer-20261102/native-consumer.log)。

这些问题来自对本轮验证受阻路径的进一步审查和免费复现；不将它们认定为TB187全部十五次ready拒绝或三次业务硬失败的原因。

## 实现

[validation.rs](../../crates/agent-runtime/src/execution/validation.rs)对自然退出、成功且输出已排空的会话检查，使用原生启动记录的时间核对先后关系。准备操作与消费者必须来自同Task、同Run、不同原生operation，准备结束时间不得晚于消费者真正启动；较晚的poll时间不能把清理前就运行的daemon转换为新消费者。标签、报告计数或exit0本身不建立这种顺序。

checkpoint的消费者关联校验也复用上述原生启动信息。[instances.rs](../../crates/agent-runtime/src/execution/instances.rs)在现有16条原生实例索引内保护仍被消费者依据引用的检查启动记录；记录缺失时校验拒绝，不用空集代替未知。旧的同步消费者记录继续兼容，没有新增共享contracts字段。

[actor/tools.rs](../../crates/agent-runtime/src/actor/tools.rs)在poll/stop执行前，按当前Task的原生session记录继承原始check及其目标快照；旧定义只作为历史观察，不能用新计划重贴标签。结果关联保存独立检查所引用的外部服务的预采样；检查进程自身的退出仍使用实际的新生命周期记录。空的成功poll保留已记录的消费者及准备操作，实际失败、目标终止、源码变化和恢复失效继续生效。

本片针对明确绑定受管服务的独立有限会话检查，没有改变未指定目标时的隐式会话自身绑定语义。持续运行或强制停止的daemon不会凭报告行变成自然完成的消费者，模型报告仍不生成Core PASS或持久Task完成。

## 必要验证

| 范围 | 执行与结果 |
| --- | --- |
| 消费者生命周期单元 | `--lib execution::validation::tests::lifecycle`，10通过，673过滤 |
| 原同步消费者兼容 | `--lib separate_post_cleanup_consumer_retains_binding_and_reopens_after_mutation_or_restore`，1通过 |
| Windows真实Actor/原生会话 | 新异步消费者、既有v1/v2服务重启、既有批次定义拒绝，各1通过 |
| Linux会话行为 | 只运行新增异步消费者1项，通过；未重复单元全套 |
| 静态与文档 | Runtime lib和该集成target严格Clippy、修改文件rustfmt、文档与范围diff检查通过 |

Cargo均通过`python -B scripts/compact_cargo.py test -p agent-runtime ...`执行，Windows的四个既有定向检查命令及退出码保存在[命令记录](../../experiment-evidence/tb190-session-consumer-20261102/targeted-check-commands.json)。Linux使用WSL中python3执行同一新增集成测试。Clippy范围为`clippy -p agent-runtime --lib --test execution_repair_actor -- -D warnings`，未扩到全仓或所有测试target。

新增单元回归验证：清理后启动成功、清理前启动拒绝、空poll保留、缺少启动记录时checkpoint拒绝、索引轮换不丢必要启动依据、恢复后失效，以及不产生Core证明。既有生命周期回归覆盖真实失败、未知修改、源码变化与服务终止。

[新增集成测试](../../crates/agent-runtime/tests/execution_repair_actor.rs)使用真实builtin工具、Actor/Core和有限Python子进程：启动受管服务→记录准备操作→启动显式指向该服务的异步检查→按typed生命周期poll到自然退出及输出排空→保存并校验消费者顺序和原服务目标→停止测试自有会话。Linux首次用例观察到“已有输出但尚未退出”的合法中间态，随后修正用例按实际状态有界续读；没有把一次poll返回或stdout当作退出成功。

[Windows最终会话结果](../../experiment-evidence/tb190-session-consumer-20261102/windows-native-settled.log)、[Linux最终会话结果](../../experiment-evidence/tb190-session-consumer-20261102/linux-native-settled.log)与[最终生命周期结果](../../experiment-evidence/tb190-session-consumer-20261102/lifecycle-final.log)保留实际输出。供应商推理0，未对冻结候选运行应用探针或原裁判。

## 范围与限制

本轮局部阅读validation的关联、投影、顺序校验与失效，原生实例保留、Actor预采样及直接调用、会话poll契约和对应回归。不是全仓逐文件审查或全仓CI。

TB188的目标身份修复及TB189的原始失败关注点保留继续存在；本片没有放宽Core授权、未知副作用、恢复或OperatorClosureOnly。TB187仍为17/18、reward0，三次业务硬失败仍需独立调查；本轮没有实测GLM重复轮数、完整任务质量或费用改善，没有启动付费后继或恢复旧窗口。
