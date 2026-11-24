# TB80后：工作集反馈与临时完整请求日志优化

用户选定的是优化仓库Agent，并为后续定位问题增加必要日志。本次已实施生产接线及本地回归，没有启动新付费窗，没有修改TB80候选、原题、运行证据或历史未知预约。实现仍在共享工作树，本地未提交。

## 实际原因与修复

原TB80的189次`body-visible-current`读取中，116次在同一模型批次后面跟着Unknown足迹。原提示反向扫描遇到Unknown即停止，即使下一次BeforeModel已经重新核对同一SHA，也不能恢复提示。修复后只允许Actor当前Fresh `path@revision`确认同一身份时跨过Unknown保留历史重复提示；未复核、不同SHA、已知后续修改或失败读取仍退场。原Unknown围栏、Core读调用及`current_request_body_guaranteed=false`保持，未自动阻断读取或复用未知副作用。

`task.manage`原执行层拒绝超过200字符的`next_action`，模型schema没有这个上限；TB80第155/317/359轮分别提交239/242/295字符。现schema直接使用执行层的长度、数组数量和数组项长度常量，Core可在派发前给出约束反馈，保留CAS、只读风险和模型不能修改完成权威的边界。

进程失败的具体错误正文原来主要留在原始工具结果，持久失败行只剩一般退出摘要。现为仍未解决的失败保存有界、合法sealed artifact引用，并在当前工作集的恢复建议里给出`artifact.read reference`。旧checkpoint缺该字段仍可读；draft/路径形伪引用不接受。引用不授权重试，不清除失败，不被当作当前验证；失败行及提示仍受原有容量限制。

本地relay将`input_limit`放在`X-Relay-Stop-Reason`，响应正文为空，Native此前只显示HTTP429。现在仅在明确启用relay协议、响应URL与配置端点完全一致、头部唯一且值属于固定枚举时附上停因。其他端点、重定向、重复或未知头不使用；重试授权、usage未知预约及默认不合格重放拒绝保持。

## 必要日志与完整prompt调试

`ProtocolBodyCacheStats.read_feedback`新增有界计数：候选、实际呈现、复核后跨Unknown恢复、未复核退场、版本/观察变更退场、打包省略。使用最终实际组装的统计；评估汇总也接入。旧事件缺字段默认零，不记录正文、argv或环境值。

模型请求metadata增加TaskId、TurnId、OperationId、generation、Context materialization id，和原RunId/model round/surface revision一起定位同一轮。它是应用侧诊断标识，不是授权，也不进入OpenAI消息正文。

完整请求文件日志默认关闭。显式设置`AGENT_DEBUG_MODEL_REQUEST_DIR`才启用；取消该变量后，后续启动不再采集，不打印prompt。日志保存传给provider transport的完整逻辑`ModelRequest`：各角色消息、完整工具schema、metadata和SHA；记录器置于重试层内部，每次transport尝试都记录，原样同body重试也分别保留。它不改变请求、不记录HTTP鉴权头或取消句柄，也不是最终HTTP wire、供应商准入/费用凭证或恢复源。

单请求正文上限4MiB，实例预留上限256MiB，并检查指定目录已有条目/字节；应使用每Run独立目录。最多4个私有写线程，等待上限100ms；失败/超限/繁忙只给一次简短诊断，不重发请求，不阻塞Tokio关闭，不覆盖或删除已有文件。日志可能含完整用户/工具数据，作为用户明确启用的本地调试资料保存。日志不是Core清理或source quiescence证明。

直接Native运行的PowerShell示例：

```powershell
$env:AGENT_DEBUG_MODEL_REQUEST_DIR = 'D:\Users\Ye_Luo\APP\context-agent-prototype\target\debug-model-requests\new-run'
# 按原方式启动Native；这里只是开关示例，不启动新测试
# 调试结束后，为后续运行停用：
Remove-Item Env:AGENT_DEBUG_MODEL_REQUEST_DIR
```

Harbor adapter已允许宿主显式转发该变量。下一次新窗若启用，可指定容器内`/logs/agent/context-agent/state/debug/model-requests`，由既有private capture收集，原capture容量围栏保持。旧TB80源码副本、ELF及控制器冻结证据未改写。

## 验证与位置

- Windows库回归：Compose55、Contracts201、Runtime495（1忽略）、Provider188、Tool-runtime343（1忽略），通过；完整请求、关闭开关、写失败/容量拒绝、流式保持、逐尝试原样记录有对应行为测试。
- Runtime真实接线回归13项通过：当前工作集失败、schema/CAS、Context参数、读取曝光、协议窗口及输入预算；Actor协议/最后预算决策2项通过。
- Linux固定Debian12 builder内日志行为4项通过，网络关闭，只运行Mock与本地文件测试；不冒称双平台完整CI或长期自主成功。
- 旧事件兼容与新计数评估回归1项通过，adapter Python30项（1跳过）通过。
- workspace all-targets check、受影响6包all-targets Clippy `-D warnings`、fmt检查及差异检查通过。后续微调后的最终检查以[机器记录](TB80_WORKING_FEEDBACK_AND_REQUEST_LOG_OPTIMIZATION_20261011.json)为准。
- 开发中出现的类型/测试构造、eval事件消费者、JSON宏深度、serde属性及Windows源文件映射锁错误，记录保留在`target/tb80-rootcause-analysis-20261011/`。映射锁仅对本次新增测试按fmt差异修正，未杀进程、重启或重置其他工作。

主要代码：[请求日志](../../../crates/agent-compose/src/model_request_log.rs)、[生产配置](../../../crates/agent-compose/src/lib.rs)、[提示投影](../../../crates/agent-runtime/src/prompt.rs)、[Actor接线](../../../crates/agent-runtime/src/actor/model.rs)、[持久失败引用](../../../crates/agent-runtime/src/execution/state.rs)、[任务工具约束](../../../crates/tool-runtime/src/tools/task_manage.rs)、[事件契约](../../../crates/agent-contracts/src/event.rs)、[停因识别](../../../crates/provider-openai/src/lib.rs)。

原始轨迹10557条扫描、所选源码函数局部读取、最终采集补丁完整重建及离线SQL绑定复现见[原因机器记录](TB80_REPOSITORY_AGENT_ROOTCAUSE_20261011.json)。orders绑定故障可离线复现，search缺函数在原PG日志及Agent三次失败中一致；没有人工修复候选。运行进程加载版本及需求—样本—部署/冷启动验证覆盖的自动闭环仍是后续范围，本次没有把普通process exit0提升为可信验证或Task完成。

这些回归验证实现与边界；整体重复率、token下降和业务成绩尚需新的明确授权自主复测。TB80仍原reward0/15-of-18、Task active、未知423710/73728保留，tb80监督已删除且不复活。
