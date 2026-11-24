# TB85 根因修复与同 Task 接续（2026-10-12）

用户要求继续定位根因、优化后直接接着原 Task 执行。TB84 原成绩 reward0 和全部冻结证据保持；本次完成的是基础执行链路修复与原剩余额度接续准备，原业务是否通过仍由后续原裁判给出。

原业务失败发生在部署边界：原裁判重建 API 后以 nobody 启动，`/app/.database-control` 的 PermissionError 阻断 90 秒健康检查，pytest/CTRF 没有执行。最后一次 SSE 单行 2107895 字节越过旧 2097152 围栏是另一条基础接收故障，不能替代业务根因。工具数量更少或 token 更低都不是成功。

修复把完整缓冲 Responses 的行解析、事件证据与规范化接收接到统一的有限 8 MiB 存储预算；2 MiB 在本路径是诊断阈值。请求明确需要的续接项、公开文本及工具参数保持，不盲删字段；缺 terminal/usage、坏 JSON、真实存储溢出仍保留未知预约并阻止无许可重放。旧 strict/unbuffered 调用兼容保持。

通过受信类型通道保留进程启动宿主的平台及 Linux effective UID，投影明确 deployment_user/rematerialized_artifact 仍 unknown；观察并不产生验证 PASS、Core 权限或部署证明。真实 Actor 回归曾发现新 scope 信息挤掉行动修复建议，已改为 frontier 优先级，关键恢复/预算/session 事实先保留。外国 producer 伪造 UID0 仍被清洗，旧 checkpoint 缺字段保持 unknown。

同 Task 恢复现在还带回 agent 原先提交的 API 源码：将原 16408 字节 agent.patch 只应用于原始源码，7 文件逐 SHA 绑定同 Task/源 Run/完整 checkpoint/Runtime manifest/patch。没有人工修 API、导入旧数据库或恢复旧进程。历史公开失败事实经本次用户授权显式作为 user-level DATA 带回，供 agent 自修；本段属于有历史反馈的同 Task 接续，不是新的无反馈基线。

最终 ELF 在原镜像、network none 的真实 HTTP fixture 验收通过：公共 Core 恢复 Task `21d32b0e-9afc-43ea-a0e3-9af4d1412299`；2129947 字节 opaque fixture 经 relay + Native 后，在下一次实际 HTTP 请求逐字节同 SHA，最大 SSE 行 2130380、完整响应 4260898 字节，2 次 loopback 请求、0 供应商、0 工具副作用。Task 仍 active，保存完整 checkpoint；本地通过不是业务通过。

Windows/Linux Contracts 各205通过，Runtime 分别502/504通过、各1忽略；各4 compose 通道和各4真实 Native 回归通过，Python86运行/1既有 opt-in 跳过、OK；workspace all-targets Clippy `-D warnings`、格式检查通过。初始夹具/构建失败以及修正原因保存在 JSON；未宣称远端 CI。新 ELF75122400字节/SHA `dd09294aec899f8ca2d9ecba28d62a3e906abb7dab96b9f6feab9a24ca2c89b9`，520 Rust/锁文件源码SHA `f024732e8bac62fa828e1df36dd420f85476cc79d08d75edd71b4ecb5bcf3805`，8项预期Rust变动，无旧冻结文件覆盖。

原总400决策/460转发/16M input/3276800 output/8小时仍保持。扣除 TB83+TB84 后，本段仅剩67决策、127转发、5086300 input、2597085 output、15812 active秒。TB84未知489745 input/49152 output和更旧未知全部保留，不冲销、不自动重放。运行段 `tb85-autonomous-e2e-envelope-source-resume-20261012` 准备完成，正式启动与真实 typed 新Run身份写入 [接续报告](TB85_ENVELOPE_SOURCE_CONTINUATION_20261012.md)。原40文件/7controller/10grants/5collect/原裁判保持；完成原裁判及最终审计后删除本段监督，不自动新总预算或成功循环。
