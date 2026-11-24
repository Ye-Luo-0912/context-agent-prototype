# TB73 后续核心接口根因与离线优化

2026-10-07（Asia/Shanghai）。用户选定“继续找核心问题，并优化”。本片已完成通用生产接线及离线验证；供应商调用0。原TB73 reward0／18CTRF16通过2失败、账本、冻结、保留环境及PAUSED监督保持，不改写原成绩。

## 根因与已完成实现

本次定位到的是**下一轮模型决策所见的有效约束和恢复事实不完整**，不是Runtime持久完成误提交。原2512字节用户指令仍在TaskDirective sealed artifact和回合原user message中，最终current_query也是2512字符；`TurnFrame::checkpoint`随组装保留原用户输入。Core仍将普通final留在awaiting_operator_review／terminal_commit=false。以上排除与原业务缺陷的完整因果分开记录。

| 可复现缺口 | 生产改动与边界 |
| --- | --- |
| 已用完8个搜索槽，实际请求的schema仍给出search选项 | Actor从唯一round snapshot派生当前管理工具schema，在编译不可变执行面前移除search；inspect等操作保留，新用户回合恢复，原准入拒绝仍有效。拒绝提示按具体管理工具列合法操作，避免跨工具借用fetch/load。 |
| `/op`拒绝只给type=string，字段级修复缺少enum；数值字段缺少范围 | 同一编译SchemaProfile输出有界enum／数字／字符串／pattern约束；8个短值上限、遗漏计数、2048bytes总上限。提示不包含被拒值或自由description，不调用审批、不产生effect。 |
| 大段stall／delivery说明挤掉完整恢复JSON；大量任务失败使Git缺前提提示完全不可见 | 同一2048字符总预算内，先放完整恢复事实，再分配说明文字；两个详细任务失败行保持优先，另保留最多两个紧凑可选前提工具名。纯投影不清失败、不增任务要求、不授权未知效果重放。 |
| 30秒默认进程限时未显露，原8次命令超时，其中8次未提供timeout_ms | process.run声明默认30000ms／上限120000ms，输出实际default／explicit来源；生产hint经过支持的producer字段进入Core规范化，真实tool消息可见。参数只解码一次、不改argv、不自动延期／重放，长任务仍由模型选择process.session并受原权限约束。 |

代码入口：`schema_profile.rs::repair_shape`；`actor/model.rs::restrict_exhausted_discovery_searches`（服务catalog未修改，当前请求／编译校验使用同一最终schema）；`actor/mod.rs::discovery_budget_refusal`；`execution/state.rs::recovery_advice`；`prompt.rs::progress_fixed_blocks`；`tools/process.rs::execute_invocation`。精确位置与本片前后hash见[机器记录](TB73_POSTRUN_CORE_OPTIMIZATION_20261007.json)。保持RuntimeActor／Core／TaskAnchor／Checkpoint及原crate依赖方向。

源码读取范围：完整读取了上述repair_shape／recovery_advice／progress_fixed_blocks及当前PromptAssembler组装函数；Actor准备／Core拒绝调用方、ProcessInvocation限时与输出规范化、TaskDirective与CLI所有权路径为相关段落读取。本片不是全仓源码审查。原最终checkpoint已解析并实际检查指令／focus／失败账目；四项接口缺口由执行过的离线回归复现，原业务故障的完整因果没有从这些局部读取推定。

## 实际验证

先写行为回归，生产改动前四项均在预期断言失败：字段enum缺失、已知可选前提缺失、完整恢复JSON被说明文字挤掉、耗尽搜索仍被实际请求schema提供。修复后四项均通过，不把编译或环境失败当作复现。

| 已执行范围（Windows，offline／locked） | 结果 |
| --- | --- |
| Contracts完整lib | 201通过 |
| Core完整lib | 162通过；新增真实拒绝证明修复shape未进入审批／dispatch／effect |
| Runtime完整lib | 480通过／1忽略；后续包装调整后完整目标再次通过 |
| ToolRuntime完整lib | 332通过／1忽略；producer字段调整后真实EOF-before-exit超时目标再次通过并核Core诊断后的模型消息 |
| 真实Core／Actor／SimpleContext可见性集成 | 6通过：额度派生实际schema、旁路仍拒绝、检查工具可继续、新用户回合重新开放搜索及原验证五态 |
| schema反馈、Git显式修复、可选Git与operator closure集成 | 4通过：不自动git init／补权限／重放；原失败证据和普通final语义保持 |
| 受影响4包all-targets严格Clippy | exit0 |
| fmt／diff／文档一致性 | 通过；不等于完整workspace／CI／原题质量 |

四库合计1175通过、2忽略。初次新增跨回合夹具遗漏inspect的item_id，被生产正确拒绝；修正夹具后6项通过。第一版“恢复事实固定一半预算”确实挤掉了Git完整恢复路线，旧真实集成捕获该回归；已调整为事实优先、说明文字保留小份额，原断言全部通过。Core保留namespace不能由producer写入，代码审查后将超时hint改为受支持的producer键，并通过Core take/apply规范化回归。所有中间日志保留，没有弱化审批或完成断言。

实际命令／退出码／日志位于 `target/tb73-postrun-core-20261007/` 并在机器记录关联。本次未执行Linux验证或完整workspace CI，不将Windows局部验证写成跨平台或CI通过。

## 程序与证据保留

日常Windows程序 `target/debug/agent-tui.exe` 已离线重建，`--help` exit0；SHA256 `df1b282013054062de343a4c1132303cc93177537fbf13f116a09eaf57585a12`。之前程序保存在 `target/tb73-postrun-core-20261007/previous-agent-tui.exe`，旧Linux冻结ELF仍SHA `a20a95d6b27eae5700332a6d2b4c2f54ae983b380940c4984fee8b35893dcaa5`，原plan／source-frozen manifest原件未改。

已保存本片开工的脏工作树目标文件，不reset／stage／commit或覆盖他人改动；源码hash比较仅有选定9个生产／测试文件变化。CURRENT／NEXT按本次用户选定范围更新。旧监督全部PAUSED，无新付费身份或原环境启动／清理。

原持续流量3,816 hard failure和冷恢复reviews延迟43.4>25ms的全因果未由本次接口回归建立；本片不写人工题解到候选，也不宣称原题质量已修完。模型仍可能结束未全面验收的回合，普通final继续允许如实报告不足，持久完成仍由Core／operator控制。后续真实质量需要另一次明确选定的测评，不能用本次离线接口通过替代。
