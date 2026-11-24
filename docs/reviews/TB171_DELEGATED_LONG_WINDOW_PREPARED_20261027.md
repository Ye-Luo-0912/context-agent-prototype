# TB171 带委托代答的长流程准入准备

日期：2026-10-27。用户在TB170完成免费代答续行后说“继续”。本次推进到具体、可审阅的新窗口免费准入，生产改动0、供应商推理0、未启动宿主。

此前的完整长流程TB169已经原裁判2/18/reward0并退出，不能把答复补进旧Native。TB170实现的用户委托代答已免费验证：普通用户消息、同Native/Task、既有全程预算和Core权限、后台session连续。此次不再改该机制，785源码基线全部核对后直接准备应用它的新窗口。

## 准备内容

新身份：`tb171-autonomous-e2e-delegated-luna-20261027`。原live-database-cutover、原40文件、原裁判及6个固定镜像均核对；Luna/high/请求priority，原400决策/460转发/16M输入含unknown/3276800输出/8小时Agent/9小时host，原5写入scope及5可执行前缀。

复用已验证Native ELF：`caf61b84eeec8182c0dc32aa56105f519938a2009ee8b86e29b4559fd624b2df`。原镜像内--help验证--autonomous、--user-replies=、state-dir和service-tier能力。真实Harbor JobConfig通过序列化，kwargs包含native模式及答复文件，挂载只读。

只配置1条本聊天用户委托的答复，内容为原任务已要求完整迁移、按现有权限自行设计并完成方案、检查已有副作用、继续验收；不编造凭据、不增加Core权限。答复原件与TB170完全一致，其SHA和数量进入plan。测试中如投递，普通用户输入及来源/计数将保留，性质是显式用户模拟输入。

Linux同一路由models只读查询HTTP200并提供gpt-6-luna；没有发送推理请求。Harbor0.23.0/systemd、40个原文件、6镜像、宿主执行绑定及原grants的完整覆盖均通过，controller11文件hash一致。当前60个旧cutover容器均exited；无host-admission/admission/jobs/network-reservation/run-result。

原件：delegated-window-prepare-command.json、route-and-image-readiness.json、prepared-window-audit.json、harbor-config-pre-admission.json、image-abi-pre-admission.json、existing-cutover-state.json及launch-proposal.json。

## 激活边界

这是一份新的真实用量窗口方案，尚未消费模型预算。记忆中的稳定规则要求不能只因“继续”新开付费benchmark；本轮已经完成所有可免费完成的具体工作，最后只需用户明确同意启动这一个窗口。任务范围内的重复授权由已委托答复处理，不再交回用户。

获启动指令后复核当前grant仍覆盖完整8小时、source/ELF/controller/答复SHA、未有admission且镜像/路由可用，然后调用已接线TaskScheduler/systemd宿主。若等待导致准备过期，不能覆写旧grant或重放旧身份；在同一已批准预算/范围内准备新的fresh身份。启动后一窗无自动后继，只读监督到原裁判、账本、交付、持久Task与终态封存。

旧TB169的2/18及6笔unknown预留、TB170与更早冻结证据保持。本次不声称新的原题成绩、业务改善或实际priority倍速。
