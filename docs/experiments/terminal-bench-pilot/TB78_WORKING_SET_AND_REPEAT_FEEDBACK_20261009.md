# TB78 当前工作范围、诊断生命周期与重复反馈优化

2026-10-09。用户明确指出失效的早期诊断应退出、未解决问题不能删除，当前执行工作集应优先，并要求优化重复行为。本切片修订此前仅按最近度处理的不足；当前main共享树HEAD50bccd2086bb7a6cce6adb7638635bb74440f027已有大量改动，未提交/暂存/重置。

## 诊断生命周期和重点

既有typed matcher在相同资源的缺失前置被实际观察/已知写入消除、同资源旧revision被确认变化、或匹配的可信成功回执到来时，清理对应活动失败及义务；不是依靠年龄、另一个命令exit0或模型声明。新增回归明确核到src/current.rs实际出现后，其旧missing-file条件退出，而src/other.rs和未解决process probe仍保留。

新增单一BeforeModel snapshot按当前指令及任务锚的current_interpretation/next_action/open_loops中明确引用的资源排列恢复建议和义务。只用类型化ResourcePath/EditTarget/ProjectMarker的exact scope，不能从任意argv或外部正文猜依赖，也不把next_action升格为完成阻塞项。相关失败先展示，再按已有最近度/重复度选择；范围变化只影响展示，不能改变失败有效性、未解决数或Core权限。

failed_commands是32条有界热投影；移出提示或热表不等于删除未解决证据。原持久tool-result/obligation events仍保留，overflow保守债务仍阻止无依据完成。确切身份被省略时保持unknown，不通过相关性或后来成功猜测冲销。新增源码注释明确这一边界。未新增并行任务真相、Context私有存储读写或自动重试。

## 重复读取

旧版反馈只展示“此前正文可见”；同文件写入/版本变化后，旧提示仍可能在协议尾部出现。本次反向检查保留协议中后发生的事件：Known mutation仅撤下相同资源旧提示，Unknown mutation保守撤下此前提示；后续成功读取不同revision、或失败读取同路径时，旧提示不再适用。失败观察本身并非恢复证明，它的原结果和未解决状态仍保存。

提示现在对exact path/revision/inclusive line range的重复可见读计数，并建议使用已有证据、仅获取缺失范围；版本变化或明确复核仍允许正常读取。新范围/部分重叠/初次阅读/描述符/待重验证不冒充重复。所有提示仍为低权限user JSON、2行/1024字符、可在输入预算紧张时先于必需正文省略；工具正文和Core调用未改写、未拦截，current_request_body_guaranteed仍false。

## 验证和范围

- Windows `cargo test -p agent-runtime --lib`：490通过、0失败、1忽略。
- Windows五个受影响integration targets：9通过；包含真实builtin fs.read与Core fs.write后旧版本提示退出、新版本可读，工作集饱和后Core拒绝仍送到模型，输入预算/范围边界和Git条件回归。
- Linux `/tmp/tb78-feedback-audit-20261009`独立构建：Runtime库和相同9个integration通过。
- `cargo clippy -p agent-runtime --lib --test fs_read_exposure_feedback --test failure_working_set_feedback -- -D warnings`、受影响文件rustfmt通过；文档和diff检查另记录收口结果。
- Snapshot工作范围排序的算法回归证明视图纯读取，不擦除非当前失败；初始测试使用不存在的TaskAnchor::new构造而编译失败，已改为合法Default字段构造后通过。

读取了相关生产函数、直接调用方及契约，未宣称全仓源码审查或CI。transport为离线脚本模型，进程替身不执行真实应用；证据证明接线和边界，不能证明真实LLM会减少重复或原业务失败已修。TB78冻结候选、原日志、原裁判与checkpoint/所有未知预约保持；未启动新付费复测、恢复或自动成功循环。

代码：[状态和诊断投影](../../../crates/agent-runtime/src/execution/state.rs)、[单轮接线](../../../crates/agent-runtime/src/execution/snapshot.rs)、[重复提示](../../../crates/agent-runtime/src/prompt.rs)、[算法回归](../../../crates/agent-runtime/src/execution/tests.rs)、[真实读写回归](../../../crates/agent-runtime/tests/fs_read_exposure_feedback.rs)。[机器证据](TB78_WORKING_SET_AND_REPEAT_FEEDBACK_20261009.json)。
