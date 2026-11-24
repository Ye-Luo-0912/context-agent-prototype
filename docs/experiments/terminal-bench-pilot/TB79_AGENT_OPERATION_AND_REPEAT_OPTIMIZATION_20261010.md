# TB79 后续：活动操作与重复问题优化

2026-10-10，本地生产实现，尚未提交。依据用户“可以继续优化，重复问题也应该解决一下”，本次选定[仓库 Agent 审查](TB79_REPOSITORY_AGENT_REVIEW_20261010.md)中的活动操作、重复启动、已知 Git 缺失、参数角色修正及历史观察时效。没有启动新供应商窗口或修改冻结 TB79 候选/裁判/预算/账本。

## 已实施行为

**活动会话持续可见。** 新增 host-owned、同 Task 的非阻塞 session inventory 契约；BuiltinToolDispatcher 提供，CapabilityAwareDispatcher 只转发可信 base，RuntimeActor 在 BeforeModel 采样。持有锁、待启动或枚举不足明确为 incomplete，未知 provider 返回 None。观察包含原 Core operation/digest、最后状态/观察时间、新输出字节、quiet polls、output_pending 和退出码；不携带 argv、环境、标签或正文，不主动 poll/drain/kill。它不是当前业务进展或自然成功证明，也不从 checkpoint 恢复活进程。

完整 inventory 有界16条；提示展示最多2条，明确省略数，与既有建议共享原2048字符上限。存在 managed handle 时沿既有 lease roots 保留 process.session schema，仍不授予执行权限。真实接线测试撤掉 Task 的 MustSurface 声明后，跨回合仍能取得并使用原 session。

**等价重复启动不再创建新子进程。** 同 Task 下按实际可执行文件、参数、工作目录及显式/继承环境确定等价启动；排除标签、等待策略及并行表达。Pending 预约和 Running 比较共用 registry 原子 admission；真实 try_wait 确认进程仍在运行，忙/不确定则保守拒绝新启动并返回原 session 身份。不同任务或不同真实启动条件不合并，无 Task 身份的旧调用不推测等价。

有意并行需显式 allow_parallel=true，仍经过原 Core 对完整调用的授权，既有授权不会自动扩展。不会自动 stop/restart/replay。防重复拒绝保留 durable ToolFinished 及当前协议反馈，属于 transient guard，不增加要求停掉再启动才能清除的业务失败债务。poll/stop 及活子进程的 Unknown mutation 边界保持。

**已知 Git 缺失按条件复用。** 首次仍执行固定 host Git discovery 并取得精确诊断；后续仅在 canonical workspace 及所有祖先的 .git/HEAD/objects marker 仍明确不存在时复用。根目录缺失、marker 出现、symlink、bare repository 候选或 I/O 不确定都回到正常 Git 路径，没有 TTL。缓存只存于工具实例，不从旧 checkpoint 推测环境。

复用回执明确没有新 Git 进程、没有新退出码，保留原诊断来源，单独说明 live marker revalidation。重复正文少于300字符；原失败仍未解决，替代读取不会清债。后来创建真实仓库后，相同检查立即重新执行并可用匹配成功解除原条件。生产代码不执行 git init。

**参数角色修正有独立的当前建议。** 把进度字段发给 context.manage 时，Core 的 schema refusal 明确指向 task.manage 的进度 CAS，要求更换工具而不是继续补 op。RuntimeActor 的 protocol result lane 保存一条有界 advisory，能累计变化参数下的同类误用；它不进入业务失败/完成义务，也不扩大工具权限。

建议按四个实际进度字段的精确身份记录，CAS base 可以变化。只有同 Task 的匹配内容在 Runtime 真正提交后才撤下建议；过期/拒绝 CAS、不同内容及无关命令成功不会清除。旧 checkpoint 缺少此建议时保持 None，恢复验证限制其身份长度。已有有效性、相关性和 failure overflow 边界保持。

**历史 fetch 标明尚未重新验证。** 头部增加 created_context_turn/created_tick 和 currency=not_revalidated，解释这是 Context 时钟，不是 wall time 或当前世界状态。取回不刷新观察，也不将已有访问 ACK 当当前业务证明；没有原墙钟时间时不杜撰。

代码：[session 行为](../../../crates/tool-runtime/src/tools/session.rs:323)、[Git 条件](../../../crates/tool-runtime/src/tools/git.rs:413)、[每轮接线](../../../crates/agent-runtime/src/actor/model.rs:2493)、[参数建议](../../../crates/agent-runtime/src/execution/state.rs:1383)、[Core 拒绝与历史取回](../../../crates/agent-core/src/kernel/mod.rs:825)。

## 验证与实际范围

- Windows 开发阶段四个受影响库完整检查通过：contracts201、Core162、Runtime492/1忽略、tool-runtime342/1忽略。后续修正重跑受影响检查；最终 Runtime 库493通过/1忽略、Core库162通过。
- Windows 实际端到端接线：task_process_isolation 全3项通过，覆盖跨任务控制拒绝、真实进程身份/退出、跨回合会话显示、防重复、显式并行授权及拒绝不形成 restart debt。task_manage_schema_feedback3项、Git恢复2项通过；后续工具重复定向3项通过。
- Linux Ubuntu 独立 /tmp 编译目标：重复3、inventory1、提示/建议3、进度与Git恢复5、Compose会话3，共15项定向行为检查通过。只使用隔离 loopback/sleep 子进程及临时源文件，无供应商调用。
- cargo check --workspace --all-targets、受影响5包 Clippy all-targets -D warnings 通过。fmt、文档和 diff 的最终结果写入[机器记录](TB79_AGENT_OPERATION_AND_REPEAT_OPTIMIZATION_20261010.json)。这不是远端 CI 或真实模型长任务验收。

保留了开发过程失败日志：可选 TaskId/enum/字节类型编译修正；最初角色 fixture 没有加载 context.manage；Git复用来源字段最初打破原分类，改为来源与本次重新确认方式分离；纯路由建议曾误放到业务失败表，过期 CAS 回归拒绝该方案，最终改为独立 advisory 并由 Actor 协议回执接线；非登录 WSL 首次缺 cargo PATH。没有把这些失败记作仓库 Agent 的真实自主修复。

原 TB79 typed JSONL 和最终 checkpoint payload 再核 SHA 与审查记录一致。原16/18、reward0、未知预约、私有 capture、Docker资源和已删除监督保持；没有重跑旧 helper 覆盖最终状态。

## 剩余限制

这次解决的是可明确证明的重复启动、缺失环境重复探测及具体工具角色回路。任意不同命令是否同一业务操作仍不由 Core 猜测；有意义的轮询、重验证和读取保持可用。两个复制命令参数不同、或运行版本/业务阶段变化的广义重复，需要更完整的阶段和验证覆盖事实。

需求到实际部署版本的验收覆盖、长回合检索策略尚未在本次切片实施。没有真实模型复测，不能宣称整体重复率、token费用或长期任务成功率已经下降。付费长窗及预算不从本地回归自动产生。
