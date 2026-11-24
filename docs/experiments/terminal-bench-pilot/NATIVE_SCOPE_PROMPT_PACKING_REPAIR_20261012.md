# 恢复长任务 scope 投影修复（2026-10-12）

TB86原18项12通过/6失败、reward0已最终审计并停止监督，原完整报告SHA保持。本切片仅修复模型请求中漏掉当前受信进程scope的问题，无付费供应商调用、新预算/任务窗口或人工应用代码修复。

全部67原实际请求有TASK PROGRESS与VERIFICATION STATE，却没有VALIDATION OBSERVATIONS/launch_context；最终受信观察表4行Linux UID0保持。原把较大的两行scope说明作为整块PRIO_FRONTIER可选内容，饱和2048字符进度预算下整块消失。修复将最近一条完整关键scope放入有界进度头，保留call/tool/ok、观测时间、world与basis_current、launcher；deployment_user/running_version/rematerialized_artifact/continuous_coverage仍unknown，invocation不等于部署PASS。压缩重复说明而不扩预算，旧观察继续在typed state/checkpoint，旧投影省略计数明确；异常长展示引用明确省略，不截断JSON或伪造缩短身份。原verification状态行格式保持。

同一原TB86完整checkpoint、原镜像、networknone实际对照：旧冻结ELF两份真实HTTP请求均无scope，修复ELF均有scope/launcher/unknown，执行一次无害本地process后原行动修复建议仍在。最近源Task `21d32b0e-9afc-43ea-a0e3-9af4d1412299`、源Run `88ba50bb-7b61-4328-a117-7fe03f8db2f2`均经公共Core恢复，新Run属于本地隔离fixture；1159原状态文件before/after逐SHA保持。最终v2追加tool/ok保留后复核仍通过。没有恢复旧生产DB/进程、没有应用修候选，也不是整体业务质量证明。

Windows Runtime504通过/1忽略，Linux506通过/1忽略；两平台真实Native各5通过，含6次实际失败积累完整checkpoint再恢复同Task并核真实HTTP；Linux Core+broker外国权限/UID伪造通道4通过。16活动session+scope+预算+完整修复JSON共享原2048字符的两平台回归通过；未知旧字段/超长展示引用不伪造scope回归通过。workspace all-targets Clippy -D warnings、fmt与diff检查通过。初始2个显示断言失败及修正保留，不把本地通过当远端CI。新ELF `target/tb86-native-scope-repair-v2-20261012/bin/agent-tui`，75120672字节/SHA `f12c98ca9727835805a16d5f7890ff2f43dc611a50a51b614a8976c283b3e41d`，旧冻结ELF不覆写。

改动仅 [prompt.rs](../../../crates/agent-runtime/src/prompt.rs)、进程/session投影回归及真实Native恢复回归，Core权限、effect、恢复权威及OperatorClosureOnly完成政策保持。原业务问题仍是数据迁移不完整和物化PG写入500，修后版本未另开完整付费窗；原400决策已用完，不自动循环。

修复期间一次脚本搜索误扫copied私有请求目录，工具输出包含正文片段，违反不打印正文要求；已独立记录 [事故](TB86_POST_AUDIT_PRIVATE_SEARCH_INCIDENT_20261012.json)，后续只做限定源码搜索/本地metadata与SHA提取，未解密hidden reasoning。已返回的工具输出无法撤回，不能宣称整段聊天从未打印私有正文；原FINAL_AUDITED文件不覆写。本地复核fixture正文未打印。

监督已停止；80容器74卷19网络的原资源在本地fixture后全部保持，当前实测80/74/19，不清理unknown资源。所有历史未知费用不冲销、不重放。
