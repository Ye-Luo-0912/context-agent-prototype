# TB87 付费复测准备与实际阻塞（2026-10-12）

用户在完成本次优化后明确授权同Task继续或重新完成一次付费测试。原TB83/TB84/TB86共400次决策已耗尽，本次选定一次新的原题原裁判测试，独立额度沿用400决策、460转发、1600万input、3276800 output、8小时，固定gpt-6-luna Responses max/maintenance0。未追加旧账本、未冲销未知费用。新测试还没有启动，供应商调用0。

本次生产修复已实现：Core仅支持精确string/null可选类型，对齐原生process/session的Option<String>解析，不改写批准参数；schema补原执行器已有的argv单参数16384字符上限；原两行会话摘要内保留一个活动句柄和最新已观察非零退出，区分API成功、进程结果和业务验证。已通过Contracts209、Core163、Conformance16、会话投影5、两个原生schema定向检查及workspace Clippy/fmt。完整Native/Linux链仍缺少修后成功证据，详细轨迹与实现见TB86_TRAJECTORY_AGENT_OPTIMIZATION_20261012.md。

当前环境的阻塞已再次实核：wsl.exe -d Ubuntu -u ye_luo --exec /bin/true返回Wsl/E_ACCESSDENIED；已有Workspace artifact封存回归在工作区内运行1项并失败，Workspace::seal_artifact返回NTSTATUS 0xc0000008。新增Native回归同样在首个模型HTTP之前失败。因此不能把它判作模型不支持null，也不能把先前scope版本的ELF当作当前修后版本。保持原生产artifact安全实现，不改权限或用其他应用绕过当前沙箱。

已核原题40文件、原commit和SHA；生成当前生产Rust/Cargo源码snapshot、六文件实施前后SHA及独立diff，七controller SHA、原有policy和未准入draft。draft缺少当前Linux ELF及完整Native验收，不能用于launch；尚未生成plan.json/admission、实际Task/Run/trial或任何新的heartbeat。原FINAL_AUDITED和293份历史保护记录逐SHA保持。

待可用执行环境中补当前Native/Linux验收、原镜像ABI、最新ELF与现场Docker基线后，按已授权的这一窗执行原裁判并监督至最终审计。授予的测试权限已经明确，无需重新选择模型、原题或费用范围。物理数据库重建，不导入旧candidate/Runtime/checkpoint/裁判反馈，不构成旧数据库进程续跑。

原TB86仍为18项12通过/6失败、reward0，业务迁移和PG写入未通过；没有新成绩，不以低token或工具次数当成功。既有8MiB响应封套保持，2MiB只作诊断，不重新设置为本次阻碍。
