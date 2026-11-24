# TB111 修复版原题原裁判完整付费复测

2026-10-19；状态：已真实启动，尚未评分。identity `tb111-autonomous-e2e-reliability-20261019`。本次为用户明确授权的一次新付费窗口，不恢复或重放旧身份。

## 修复与准入

采用 TB110 最终交付源码，700 份源文件及冻结 ZIP 逐 SHA 匹配。重新离线构建 agent-tui，ELF SHA256 `d032f0c99c405620f3032b97bcde02378e0614544abfae7371db2c7355d6fed2`；原题镜像内 --help ABI 检查通过。原题 40 文件、官方 commit `452bf305c6daa62fc59061d22133a7cbc7c1572e` / tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`、原环境与裁判镜像锁匹配。实际 Harbor agent/verifier 构造均通过，未调用 start。准备阶段供应商调用 0。

以 TB108 保存的实际 Harbor 配置经同一 schema 展开核对，提示、权限、模型和外层预算相同；仅身份/路径/二进制/授权有效期更新，集合默认字段排序不作为语义差异。原 gpt-6-luna / responses / max，400 决策、460 转发、16,000,000 输入、3,276,800 输出、agent 8 小时。重试控制采用本次授权修复 v5：全局流重试 60、单请求 2、连续 unknown 3、下一同规模请求 headroom 1。相较 TB108 的具体五字段差异保存在 preparation.json；不声称重试策略未变，也不增加提示词或外层额度。

TB110 本地验收及最后窄增量的阶段范围见 [修复报告](TB110_EXECUTION_RELIABILITY_REPAIR_20261019.md)；本次重跑新构建、ABI、构造与准入，并未重复全仓 CI，也未追加供应商 smoke。

## 实际启动与监督

Task Scheduler 与 systemd 托管单次运行，Restart=no。trial `live-database-cutover__LUDKDjL`。已观察到 Runtime run/model_used/tool_finished，供应商完整账本已启用；当前运行状态见 started-observation.json，不能把启动或宿主 exit0 当完成。准备阶段 0 调用与启动后真实用量分开记录。

监督 `tb111` 仅只读观察；不注入候选反馈、不探测应用、不修改源码/预算/重试、不重启或另开窗口。原裁判在 agent 退出后执行。无变化时保持安静，终态分开报告 reward/18 项、实际交付和 OperatorClosureOnly 下持久 Task 完成；普通 final/exit0/budget finalization 不算持久完成。

## 证据与对照

所有账本、捕获、源码 ZIP、ELF、快照及裁判原件从启动起均在 `experiment-evidence`，不写回 target。准备目录 `experiment-evidence/tb111-reliability-retest-20261019`；运行目录 `experiment-evidence/tb111-autonomous-e2e-reliability-20261019`；Windows 宿主 `experiment-evidence/windows-host-2b414987501c31c29ce64198`。

TB108 361 冻结原件逐 SHA 保持，82 笔 unknown 的输入 15,600,370 / 输出 2,015,232 预留保留。TB107 零调用启动失败原件保持；旧 target 已被清理，旧原轨迹不可恢复/重算。旧 TB95 四笔、TB97 一笔、TB100 十笔 unknown 和 .NET 意外 live 实际调用/token/账单 unknown 独立保留，不冲销或重放。

终态在新目录计算 TB111/TB108 完整轨迹：tool + canonical JSON 参数额外重复 sum(count-1)，仅排除 process.session action=poll，成功同 path/revision/start_line/end_line 读取重复；渲染命中仍算调用。模型决策与供应商转发重试单列，依 logical_request_index/重试链接及 admission/settlement 账本核对，不能仅用 body hash 分组。TB103 报告中的更旧聚合仅作历史对照，原轨迹缺失不能重算。不以早期计数或单窗证明因果。

最终审计后冻结原件并删除监督，不创建后继。宿主失败且副作用/用量不明时，仅报告证据缺口，不自动恢复。
