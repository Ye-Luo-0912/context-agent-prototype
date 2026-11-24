# TB184：长任务耗时分解与通用准备优化

本次响应用户“继续优化一下，另外300多次请求不应该用这么多时间吧”。已完成免费耗时归因、提示组装重复解析优化和headless终态原因投影修复。未创建新供应商窗口，TB183原16/18、reward0、全部候选与封存证据保持。

## 七小时耗时的证据

以TB183不可改写的typed事件和最终provider receipt计算，所有模型/工具开始结束均配对；工具并发区间按并集计时，不把重叠调用时长相加。后台进程在工具调用之外的CPU工作无法由此反推。原Agent区间26022.764775秒，typed事件跨度25990.4秒，相差32.364775秒归入启动/收尾。

| 阶段 | 耗时 | 占Agent时长 |
| --- | --- | --- |
| Native模型调用等待 | 22669.579秒，约6小时18分 | 87.1% |
| 工具调用/进程轮询等待 | 2403.039秒，约40分 | 9.2% |
| 其余事件间隔及启动收尾 | 950.146775秒，约16分 | 3.7% |

363次实际上游请求平均62.30秒、中位34.98秒、p95 189.21秒、最大697.224秒。relay记录的上游总时间22616.030秒，和Native模型区间仅差约54秒。响应头到达平均5.57秒；大量时间发生在响应头之后，不能把这些时间直接区分为供应商排队、内部推理、网络或网关处理。上报输出共921564 token，单个最长请求上报23704输出token；reported reasoning_tokens为0并不证明没有内部思考。

所以363次串行请求乘平均62秒，本身就约6小时18分。现有账本无供应商重试、unknown或额度等待恢复记录；不能把七小时归因于重试风暴。本次没有改变max请求、输出预算、模型路由、工具时限或取消完整响应后才准许工具的围栏。

通用只读分析器：[analyze_timing.py](../../scripts/terminal_bench_pilot/analyze_timing.py)。支持任意同结构的事件日志/receipt，以明确的model/tool/overlap/other分类统计；缺开始、时间倒退或未结束调用直接拒绝完整结论。工具不访问供应商、不执行候选或控制Runtime。[本窗分析结果](../../experiment-evidence/tb184-long-task-latency-20261028/timing-analysis.json)。

## 已实施的通用优化

`PromptAssembler::assemble_with_catalog_stats_keep`原来分别为checkpoint正文需求与恢复候选解析完整历史，重复校验和构造文件正文；空历史预算探测也构造无人消费的回执和用户正文投影。

现在一次组装内共享已校验的正文来源及保留窗口，需求统计与恢复选择继续各自遵守原有容量、版本、范围、完整性及Fresh约束；没有TaskProgress时跳过必然为空的需求/恢复计算。历史items和foreground均空时，不构造只供这些内容渲染的回执投影。共享值仅存活于当前组装，不建立跨轮缓存或改变Context/权限/存储权威。代码位于`crates/agent-runtime/src/prompt.rs`。

同时修复headless `Drain::finish()`：明确的终态传输/预算失败、超时、中断、恢复/提交失败及事件流缺口优先显示；历史审批拒绝仍保留在`approval_denied`字段。仅有审批拒绝而无其他终态原因时继续返回原拒绝状态。Core拒绝行为与代答准入不变。TB183最后的input_limit/ProviderTransport不再被较早gunicorn拒绝遮盖；旧TB183结果不重写。代码位于`crates/agent-tui/src/cli.rs`。

## 免费验证与实际范围

新增日志驱动离线微基准：[prompt_preparation_replay.rs](../../crates/agent-runtime/examples/prompt_preparation_replay.rs)。从旧日志提取64/256/648个工具观察，组合空/有历史、无/Fresh进度、0/6个保留交换，共24场景、每场景3次。工具调用按单观察构造回合，未重建原供应商reasoning continuation、完整Context materialize或原任务；这些是提示组装对照，不是原7小时路径重放。

24场景前后序列化输入及正文eligible/restored/token统计SHA全部相同。各场景3次测量的中位数之和58.8714ms→43.7406ms，约下降25.7%；648观察、Fresh、保留6交换的空历史4.7674→3.2812ms，有历史6.0828→5.5128ms。部分小场景受噪声影响更慢。该微基准为未优化编译、单组样本；不声称稳定吞吐提升、完整请求准备提速25.7%、整轮节省26%或供应商降费。[逐场景对照](../../experiment-evidence/tb184-long-task-latency-20261028/replay-comparison.json)。

终态优先级新增一项覆盖7种终态的回归，旧实现先红：期望provider_transport，实际approval_denied。修复后与既有纯拒绝、冷恢复、代答和完整性测试一起转绿。

| 实际验证 | 结果 |
| --- | --- |
| Windows Runtime单元 | 677通过，1项既有忽略 |
| Linux Runtime单元 | 679通过，1项既有忽略 |
| Windows/Linux TUI单元 | 各136通过 |
| Windows/Linux五组行为回归 | 各30通过：自治18、完整正文4、最终装箱3、读反馈预算3、协议暴露2 |
| Windows/Linux timing单元 | 各3通过，包含并发区间、未完成调用及坏时间记录 |
| Windows Runtime/TUI严格Clippy | 两包all-targets、`-D warnings`通过 |
| 选定Rust文件格式、文档结构/链接、diff空白检查 | 通过 |

实际命令、退出码、日志保存在`experiment-evidence/tb184-long-task-latency-20261028`。本次仅对受影响模块和直接接线定向验证，未运行远端CI、全工作区CI或新真实长流程。源码检查覆盖相关函数与调用方，不宣称全仓审查。共享工作树未暂存/提交，其他既有源码与TB183封存单独校验。

## 仍然存在的边界

这次去除了局部重复工作并修正停止原因显示，主要瓶颈仍是每轮模型等待。要明显缩短真实长任务，还需要减少不必要的串行决策/反复自验，或在另有授权的对照中验证供应商服务与模型配置。保持max时，不能靠本地毫秒级优化承诺把七小时压成几十分钟。

累计输入余量向Runtime反馈、接近上限时收敛交付，以及候选全程无失败和新容器延迟的业务缺口，本轮未实施；原16M/unknown保守预留与一次窗口授权不被扩张。旧TB183仍然终态，heartbeat已删除，无自动付费后继。
