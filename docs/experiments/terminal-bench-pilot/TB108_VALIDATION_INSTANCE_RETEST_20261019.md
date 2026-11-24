# TB108 修复版原题原裁判完整付费复测

状态：TERMINAL_AUDITED_GRADED_STARTUP_FAILED。最终结果见 [终态审计](TB108_VALIDATION_INSTANCE_RETEST_FINAL_20261019.md)：原reward0，原应用启动失败、18项明细未生成，持久Task未完成。以下为启动时记录。identity `tb108-autonomous-e2e-validation-instance-20261019`；已观察到真实Runtime、模型返回和工具执行，TaskId `['f19e4987-bdd6-48ef-a5b2-304679ff3837']`。尚未评分，也未形成重复改善或持久完成结论。

## 准入与原配置

用户明确授权使用新身份继续同一次完整付费复测；TB107的零供应商启动失败原件保留，不重放其身份。当前Rust/Cargo与TB106本地验收字节一致，ELF为已ABI验证的同一修复版字节，复制到本次独立冻结路径；Python/PowerShell变更仅接入显式证据根及校验。700份源及源码ZIP、9控制器、ELF、原题40文件已在启动后逐SHA复核。

ELF SHA `e322b6a7e0d0a81dad5d65b092c1cdb0f9470e69851b5ab3453e6eeb953c0446`；源清单SHA `e27e20d09f797fc503e88001596a0e60bba610e9f643dcf669f28295febf786a`；plan SHA `a25f21bb16bac195e24dfeb0c408ec3e2707365cccd8acb497fef0c542948685`。原题固定commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、任务树 `5821e6e3b25686e6460eaa46faa350ae7ec9dd19` 与保留历史报告一致；原agent/verifier及五个服务镜像ID均核对。原题来自同提交重新材料化，不是丢失旧付费证据的恢复。

原gpt-6-luna/responses/max、提示、权限、工具/上下文配置、重试保持。预算400模型决策、460供应商转发、16,000,000输入token、3,276,800输出token，agent28,800秒、host32,400秒；与存储改动前runner fixed_policy逐字段相等，Harbor配置除新增transport参数environment.kwargs.original_evidence_root外相等。实际Harbor配置与本次准备值再核一致（SDK exclude_exceptions按set成员归一化）。旧完整config原件已清理，历史原件无法再逐字段重算；保留报告的模型/预算/镜像字段已核。

## 存储适配与实际覆盖

TB107遗漏的适配器父目录target限定已改为显式original_evidence_root精确绑定，默认target兼容、角色/session/原源哈希/镜像/资源检查保留。本次在准入前真实调用Harbor的agent/verifier构造器，使用实际非target原题路径、40文件锁和原资源配置，两角色通过且原配置不改；未调用environment.start或执行应用探针。原镜像ELF --help检查通过。该免费检查不替代本次实际端到端运行。

修复后本地控制器Windows60项（9跳过）、Linux60项全过，原始日志在TB107准备目录并与相同当前脚本源关联；真实Windows/WSL独立宿主生命周期1项此前通过，未重复无关Rust测试或.NET。网络inventory与host IPv4 routes只读干跑通过，create被抑制；真实双角色新网络在供应商准入前由既有runner预留，未清理旧网络。

准备、700源清单/ZIP、ELF、constructor-validation、validation-gate、旧证据锁与比较脚本在 `experiment-evidence/tb108-retest-preparation-20261019/`。本次plan、ledger、provider-current/receipt、全部原始轨迹/请求捕获/私有Runtime快照、原裁判输出在 `experiment-evidence/tb108-autonomous-e2e-validation-instance-20261019/`。Windows证据在 `experiment-evidence/windows-host-468c2619fc5cac1f1439219c/`。本次实验原件从启动起全部位于target之外，不靠target软链接；缓存位于Linux home。

systemd普通用户宿主pid 1577、ppid1、Restart=no，Windows Task Scheduler维护WSL等待器。tb108只读监督每15分钟检查，有意义进展/失败/需操作/完成时通知；不注入反馈、不执行应用探针、不改候选/源码/配置/预算/重试，不重启/重放/另开/追加窗。宿主失败且副作用或用量不明时仅保留证据和缺口，不自动恢复。

## 终态验收口径

核完整admission/settlement账本、区分在途预留与终态usage_unknown，重核原题/原裁判/配置预算/700源与ZIP/ELF/控制器/hash。保留TB107零调用失败全部原件。旧target付费档案不可重核，旧报告与TB95四笔、TB97一笔、TB100十笔unknown及.NET实际调用/token/账单unknown继续保留，不冲销/重放。

analyze_comparison.py计算完整新轨迹：tool+canonical JSON参数额外重复sum(count−1)、仅排除process.session action=poll、成功同path/revision/start_line/end_line读取重复；渲染命中仍计模型工具调用。模型决策与供应商转发重试单列，重试须用receipt标记和ledger分组核实，不能只取两计数之差。旧数来自TB103保留报告中的TB103/TB100/TB97/TB96/TB95终态统计，明确旧轨迹缺失无法重算；早期计数和单窗不证明因果。

分别报告原裁判reward/18项、实际交付/失败证据，以及OperatorClosureOnly下持久Task状态；普通final/exit0/budget finalization不算持久完成。终态写TB108_VALIDATION_INSTANCE_RETEST_FINAL_20261019.md/json，最小更新CURRENT/NEXT_TASKS，完成最终审计后删除监督并停止，不创建后继。
