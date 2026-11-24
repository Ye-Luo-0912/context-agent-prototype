# TB186：会话容量拒绝避免误触发复核

本次继续减少实际工具调用造成的多余决策和自验，修复进程会话容量拒绝的知识标记与恢复反馈。GLM-5.3-Flash/max配置保持；本轮供应商调用0，旧TB183成绩、候选和全部unknown保留。

## 确认的问题

TB183原始typed日志有7次`process.session start`容量拒绝，全部返回`InvalidRequest`并带`may_mutate_workspace=true`。这些拒绝没有启动新进程；普通错误路径却丢失了宿主知道的“未准入”事实。Runtime依此产生Unknown修改足迹，推进工作区版本、降低已有资源依据的新鲜度，并可能使无关验证需要重新建立依据。

原提示只有“limited to 16 concurrent sessions”和“修正参数”，没有列出当前任务可观察的会话。实际限制是最多16个保留句柄，已退出但未stop的会话仍占用句柄；重复start不会释放它们。[原始拒绝摘录](../../experiment-evidence/tb186-session-capacity-feedback-20261102/trace-findings.json)。

不能把7次拒绝或所有后续检查直接换算为节省的模型轮次。旧记录中有后台工作、分块检查和真实状态变化；本轮只修复容量拒绝本身的错误失效信号。

## 通用修复

在原注册表锁和原16槽上限内，先检查容量，再做重复启动的旧子进程探测。容量已满时，不分配Pending槽、不启动新进程，也不在拒绝前探测或持久化旧进程的新退出状态；因此返回的是一次纯准入拒绝。

拒绝现在通过既有ToolOutput错误通道返回：`ok=false`、`InvalidRequest`、`executed=false`、宿主原生`may_mutate_workspace=false`。Runtime沿用原mutation_footprint逻辑，得到None，不为这次拒绝新增未知修改。Core对进程启动的审批、effect身份、预算与清理权没有转移。

恢复反馈包含容量、占用槽数，以及当前Task的有界会话观察：句柄、父进程状态、观察时间和输出是否待收集。注册表/单会话锁均不等待异步I/O；会话正忙、Pending预留或任务身份未知时明确标记inventory incomplete。反馈不导出其他Task的句柄、标签、argv、环境或输出。

观察可能过时，父进程退出与整棵进程树清理分别处理。模型可依据这些信息选择既有poll/stop调用；后续操作仍由Core授权。本次没有自动停止/删除会话、扩大上限、重启任务或复用未知效果。

实现位于[session.rs](../../crates/tool-runtime/src/tools/session.rs)的`capacity_refusal_output`与start准入分支；没有题目、模型或旧运行ID特判，没有新增工具动作或共享契约字段。

## 验证

新增容量拒绝回归先红：旧实现返回普通Err，无法给出无副作用原生事实。修复后在注册表预留已满时确认无新句柄、无子进程身份、mutation footprint为None，并保留失败状态。

任务隔离/锁竞争回归使用真实长进程加有界Pending预留，覆盖：本任务句柄可见、其他任务句柄不可见、未知Task不泄露观察、忙锁2秒内返回且incomplete、满容量重复启动不顺便探测或改写旧子进程观察。并发启动回归继续证明最多16次启动，其余为已知未执行拒绝。

新增真实RuntimeActor/Core/BuiltinToolDispatcher集成：同Task分批启动16个短进程，读取稳定文件，再尝试第17次启动。确认16次启动成功、额外请求失败但`executed=false`、返回16个本任务会话观察；最终工作区版本仍为16，源文件依据保持Fresh，Task未标记完成。正常shutdown执行原有进程树清理。

| 实际检查 | 结果 |
| --- | --- |
| 最终Windows/Linux会话回归 | 38/37通过 |
| 最终Windows/Linux自治集成 | 各22通过，包含真实容量路径及TB185原21项 |
| Windows/Linux tool-runtime全单元 | 各387通过、各1项既有忽略 |
| Windows/Linux Runtime全单元 | 679/681通过、各1项既有忽略 |
| Windows/Linux TUI全单元 | 各136通过 |
| Windows builtin conformance | 5通过 |
| 最终Windows三包all-targets严格Clippy | `-D warnings`通过 |
| 格式、文档链接/结构与diff检查 | 通过 |

全单元后为保证纯准入语义，将容量判断移到旧进程探测之前；随后重跑最终双平台会话和自治回归及Windows严格Clippy。首次集成fixture使用了过期的tool-requirement revision，修正为focus已安装的revision 1后通过；保留原失败日志，未修改生产规则绕过版本检查。

命令、退出码、红绿日志和源文件差异保存在`experiment-evidence/tb186-session-capacity-feedback-20261102`。未运行远端CI或新供应商长流程，未暂存/提交；源码调查限于会话准入、观察/清理、Runtime新鲜度消费及直接测试。

## 结果范围

已证明容量拒绝能保留既有资源依据，并提供当前任务的具体恢复信息，避免凭空增加未知修改和盲目重试。真实GLM是否据此减少自验、减少多少决策或缩短整轮时间，尚未重新测量。

会话仍需显式授权收尾；忙锁/未知/未收集输出不转为空集或成功。普通poll/stop及后台进程的副作用边界保持，既有16槽限制、max偏好、全程预算和旧unknown保持。TB183/TB184/TB185封存单独核对，无自动付费后继。
