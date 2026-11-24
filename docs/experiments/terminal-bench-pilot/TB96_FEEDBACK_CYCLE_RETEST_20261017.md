# TB96 修复版原题原裁判完整付费复测

用户于 2026-10-17 明确授权一次完整付费复测。当前状态为 `RUNTIME_STARTED_UNGRADED`，尚无原裁判成绩；启动不代表任务完成。

- Identity：`tb96-autonomous-e2e-feedback-cycle-20261017`。
- 新 ELF SHA256：`0c6c720e7864129bbd33f96b672556f81427bdb4cf2c53da8b926a643b296bad`。520 份源码/Cargo 文件独立冻结，13 个修复文件与本地验收记录核对。
- 与上一轮计划仅 identity、binary_relative、binary_sha256、grant_sha256、grant_expiration_ms 五项不同，其余配置相同。原题 40 文件、7 个 controller 及任务/裁判镜像锁保持。
- 原预算：400 次模型决策、460 次转发、16,000,000 输入 token、3,276,800 输出 token、Agent 8 小时。沿用既有供应商路由与原重试策略，unknown 用量不冲销。
- Windows Task Scheduler：`ContextAgent-E2E-8c64bb6a85788297c4575712`；systemd：`context-agent-e2e-8c64bb6a85788297c4575712.service`，`accepted=true`、`systemd_run_exit=0`。Harbor trial `live-database-cutover__L7vrwDa` 已实际运行，typed TaskId `5a4e6c3f-c2d5-4918-a315-e0865ed051fd`；被动事件已观察到 2 次 model_used、3 次工具完成及第 3 次模型请求。此早期快照供应商已提交输入 8,996、输出 143 token，第 3 次请求在飞。
- 原始环境独立运行，不导入旧候选、Runtime 状态或历史反馈，不进行人工候选修复。监督仅被动读取，自动监督 `tb96` 每 15 分钟检查一次；终态审计后删除，不创建后继付费窗口。

准备凭据为 `target/tb96-feedback-cycle-retest-20261017/preparation.json`、`source-manifest.json`、`linux-agent-build/build-receipt.json`；运行原件位于 `target/tb96-autonomous-e2e-feedback-cycle-20261017/`。准备脚本供应商调用为 0；运行调用数以实时账本及最终 receipt 为准。

最终必须分别报告原裁判成绩、重复调用同口径对照、供应商账本和 unknown 预留，以及 OperatorClosureOnly 下 Runtime 的持久完成状态。当前尚不能判断修复后的真实重复率或业务质量。
