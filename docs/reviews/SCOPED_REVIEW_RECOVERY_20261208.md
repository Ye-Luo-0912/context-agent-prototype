# 子 Agent 的复核证据跨回合恢复

2026-12-08 · 基线 `7c2a8327` · 实现 `b84c1d47`

子 Agent 曾在 `policy.txt` 找到第 12 天仍有效的例外，父模型收到引文并交付。结束进程后，规则改为第 10 天到期。基线在仅子模型读过文件时重新交付了旧结论。相同条件下，父模型直接读过文件就能拦截旧结论。

## 生产路径

Runtime 在父模型成功返回、原请求的消费回执落定后，保存该请求实际携带的复核内容。任务检查点保存调用标识、可见的引用范围和版本、复核意见及未核实事项。受预算裁剪的内容保留省略标记，只有子模型生成报告的情形缺少父侧交接记录。沿用每项任务现有的四条复核历史上限。[父请求接收与归档](../../crates/agent-runtime/src/actor/evidence_review.rs)

重开后，明确追问文件或按调用回顾现状时，Runtime 用已保存的来源身份参与答复检查。来源在进轮时通过已有的有界文件复验核对。文件变化、缺失或状态未确认时，首份模型请求会带上相关提示。最后交付前仍会核对实际来源。模型得到当前文件的完整对应范围后可以交付新判断。历史追问使用当时收到的意见和限制，按调用、回合或已有回执选择。[文件复验](../../crates/agent-runtime/src/actor/revalidation.rs) · [答复依据](../../crates/agent-runtime/src/actor/model/reply_evidence.rs)

历史记录里的复核引用保留原观察范围，正文覆盖保持为未证明。原生文件读取、观察到的缺失和完整性检查各自沿用现有契约。旧检查点只包含旧版实际保存的来源。版本迁移验证从旧检查点重开后，一次原生读取仍可取得并交付新规则。

## 双平台原生对照

Windows 和 Ubuntu 复跑原审查的同一夹具。仅子 Agent 读过文件时，改源后从错误放行变为拦截，追问原复核时也能找回未核实事项。两个平台分别通过 18 个新增原生场景和一次旧版检查点兼容检查。

| 冷恢复场景 | 观察 |
| --- | --- |
| 只有子 Agent 的引用，来源已变 | 首包标出来源变化，旧答复未交付 |
| 无文件名追问、按复核调用追问现状 | 同样保留原来源的失效判断 |
| 先滚窗再改源，或直接删除文件 | 拦截旧结论，原始委派调用可以退出模型窗口 |
| 只重读了旧引文范围之外的行 | 旧引用仍需复验，答复未交付 |
| 来源稳定 | 冷恢复一次请求完成，新增文件读取为零 |
| 来源变化后补读所需范围 | 两次请求和一次读取，交付第 10 天的新规则 |
| 首包发出后才改变来源 | 最终检查拦截旧结论 |
| 中英文历史追问和文件复核追问 | 一次请求找回原引文、版本、行范围和未核实事项 |
| 两个目录下有同名文件 | 对明确选中的路径作答，另一个路径的变化不妨碍交付 |
| 子模型生成报告后来源变化，父模型只收到暂缓提示 | 历史中没有出现未交接的报告 |

Runtime 和 Compose 库在 Windows 通过 908 项、Ubuntu 通过 911 项，各忽略 3 项。Runtime 回合集成测试各通过 225 项、忽略 1 项，其中包括千轮对话、清理和冷恢复。Windows 严格 Clippy 通过。双平台也复跑了原有答复依据、紧预算父子交接、写后搜索和跨任务召回。真实 CLI 请求使用本地模型端点。[逐项验收](scoped-review-recovery-20261208/evidence.json)

## 验收入口

~~~text
cargo test --offline --locked -p agent-runtime -p agent-compose --lib
cargo test --offline --locked -p agent-runtime --test turn
python -B scripts/review_recovery_native.py --binary AGENT_SESSION --work NEW_DIRECTORY
python -B scripts/review_recovery_native.py --binary AGENT_SESSION --prior-binary OLD_AGENT_SESSION --case changed --work NEW_DIRECTORY
python -B scripts/context_evidence_native.py --pressure --binary AGENT_SESSION --work NEW_DIRECTORY
python -B scripts/reply_evidence_native.py --binary AGENT_SESSION --work NEW_DIRECTORY
python -B scripts/search_refresh_native.py --binary AGENT_SESSION --work NEW_DIRECTORY
python -B scripts/open_task_native.py --binary AGENT_SESSION --work NEW_DIRECTORY
~~~

原生试验由本地脚本模型执行固定行为，覆盖实际出包、持久任务、运行时允许交付的结果以及重开的工具调用。实际供应商账单、端到端延迟和供应商缓存命中需要真实模型对照。本轮供应商请求为零。新的复核恢复场景已接入原有 Windows 和 Ubuntu 原生 CI 工作流。
