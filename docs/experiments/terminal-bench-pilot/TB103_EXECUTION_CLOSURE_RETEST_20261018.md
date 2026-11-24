# TB103 执行闭环修复版原题原裁判完整付费复测

状态：TERMINAL_AUDITED_GRADED_FAILED。完整终态见 [TB103_EXECUTION_CLOSURE_RETEST_FINAL_20261018](TB103_EXECUTION_CLOSURE_RETEST_FINAL_20261018.md)。原reward0，13/18通过，业务和持久Task均未完成，监督已删除。identity `tb103-autonomous-e2e-repair-closure-20261018`。用户仅授权本次新窗口，无自动付费后继。

原题40文件、原裁判/独立verifier及所有镜像锁保持。与TB100逐字段比较，模型gpt-6-luna、max推理、提示、工具/上下文配置、grant权限与运行预算、供应商重试策略均相同；7处差异为身份/ELF路径及SHA、grant SHA/有效期，以及已修控制器runner/controller SHA。controller由7增到8个文件，新增资源准入模块，未更换裁判。

原预算：400模型决策、460供应商转发、16,000,000输入token、3,276,800输出token；agent 28,800秒、host 32,400秒。不导入旧候选、Runtime/checkpoint、数据库或原裁判反馈；未追加提示词。

源码冻结693份（527份Rust/Cargo及166份脚本），修复Runtime与TB102验收保持。ELF SHA `a19a4f2c05da625f752b9bb89e853dcf6a2173a73f48789fafe94705e6b5db6e`；plan SHA `68aa53a5be069c29310ac492fe9cad01621ef6781e52e38741b7b5e1b06f6229`。离线构建和原镜像ABI通过，准备supplier0。旧四窗receipt/ledger、unknown、capture manifests与.NET真实用量未知缺口已锁，不能冲销/重放。

启动前确认宿主默认Docker地址池仍满。未删除或改动旧网络；仅补充host网络准入：完整枚举Docker子网和host IPv4 routes，为每角色一次create选择非冲突RFC1918私有/28。原bridge拓扑、服务/资源/网络权限配置与预算不变，未知效果不重试。Linux四套18+12+23+5=58测试通过，Windows网络18项通过；真实inventory/route干跑仅抑制create，供应商与网络变更0。实际两个network reservation仍由托管runner在CredentialRelay构造前完成。该资源补充仅改network_reservation.py及其测试，不改Runtime或业务提示。不能把子网预留当8小时daemon/磁盘健康保证。

运行期只读监督，不向候选/模型注入反馈，不执行应用探针，不改候选/运行源码/配置/预算/重试策略。不得重启、重放或追加窗口。宿主失败且用量/副作用不明时只报告证据和缺口，不恢复。

终态使用本目录analyze_comparison.py（已核TB96 analyze函数口径，仅写新目录）比较TB103/TB100/TB97/TB96/TB95：精确参数额外重复、排除process.session poll、成功同path/revision/range读取重复。模型决策与供应商转发重试分开，渲染缓存命中仍是一次模型工具调用；完整终态前不推断改善，单窗不能隔离随机性或证明因果。

分别报告原裁判reward/18项、实际交付，以及OperatorClosureOnly下持久Task状态。普通final/exit0/budget finalization不当持久完成。核完整admission/settlement账本、终态usage_unknown与在途预留、原题/裁判/预算和693源码/副本/ELF/hash锁；保留旧unknown。

终态写入 `TB103_EXECUTION_CLOSURE_RETEST_FINAL_20261018.md/json`，最小更新CURRENT/NEXT_TASKS，最终审计后删除本次只读监督并停止，不创建后继。

准备与审计依据在 `target/tb103-execution-closure-retest-20261018/`：preparation.json、source-manifest.json、validation-gate.json、old-evidence-lock.json、host-network-dryrun.json、windows-network.json与linux-agent-build/build-receipt.json。实现基线见 [TB102](TB102_FAILURE_RECOVERY_EXECUTION_ALGORITHMS_20261018.md)。

实际已见原生Runtime和模型执行，TaskId `['c08884ce-d0da-405b-a4ee-7e70b248702e']`、RunId `29fe2e07-2f27-45d5-a65e-c53d6f106ba3`、trial `live-database-cutover__n3vjVno`；双角色网络准入已ready，控制消息与应用探针0。未评分，尚不能判断重复减少或真正完成。

启动审计：693源码/副本、40原题文件、8控制器、ELF/plan和旧关键证据再次核对保持。实际Harbor配置除身份/程序路径及network_reservation_path外一致；RetryConfig.exclude_exceptions在SDK中为set[str]，同成员的JSON顺序变化仅作typed set归一化，未改实际配置。首次本地启动调用因legacy PowerShell缺Get-FileHash在所有准入前拒绝，已记录各admission/job/provider路径均不存在，再使用已有PowerShell7完成唯一托管准入，未重放付费请求。见startup-audit.json、actual-configuration-check.json、rejected-launch-no-effects.json。
