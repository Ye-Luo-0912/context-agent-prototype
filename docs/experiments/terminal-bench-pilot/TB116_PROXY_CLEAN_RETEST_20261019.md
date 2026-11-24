# TB116 清理失效代理环境后原题原裁判单次完整复测

2026-10-19，identity `tb116-autonomous-e2e-proxy-clean-20261019`，已真实启动，尚未评分。trial `live-database-cutover__GoxQ3cY`，TaskId `13d180a6-3d4c-45ae-88d6-970ce434d392`，RunId `a62b51c8-ae88-4f65-b9c4-67a76863e0e6`。独立TaskScheduler/systemd宿主接管，Restart=no；已见Runtime、模型返回和工具完成事件。

## 入口与清理

用户澄清本机8317是反向API中转层，7890是其出站代理。本次继续原入口：Agent→本次专用relay→本机8317→现有7890出站；未切换eval.env远端入口或更换凭据。宿主清理HTTP_PROXY/HTTPS_PROXY/ALL_PROXY中的loopback10808残留，用户/系统注册表原本无该值，7890及NO_PROXY保持；[TB115清理报告](TB115_LEGACY_PROXY_ENVIRONMENT_CLEANUP_20261019.md)。当前长时间运行的Codex父进程内存副本仍需用户正常退出重开，不能用子进程修改父环境；本次通过显式clean_proxy_context子命令启动，不受该旧副本影响。

通过只读/proc与docker top元数据核对：本次实际systemd host和容器内agent-tui模型进程proxy环境均为空，10808为0，未执行候选命令/应用探针。Windows新子环境无10808，WSL新子环境保留7890，模型列表非推理GET200；Windows provider195和真实checkpoint2回归通过。连接、免费测试和进程环境不当业务验收，清理也不证明旧上游EOF已解决。

## 原题、预算、源码锁

700源码/ZIP与TB113逐SHA匹配，生产源码0改动；复用相同ELF `dddfdce553dcc399745c6b2760f17209848de142afe1e3d472221ed10746302e`，没有虚报新构建。旧ELF已有TB112双平台定向验收，本次重新核原镜像内ABI、真实Harbor agent/verifier构造、40原题、固定commit/tree和全部缓存镜像。源码/9控制器/40原题/ELF启动后再核通过。

实际Harbor配置按同schema展开与TB113保存原配置匹配，fixed_policy无差异。原gpt-6-luna/responses/max、提示、权限、400决策460转发16M输入3276800输出8小时及v5全局流重试60/每请求2/连续unknown3/headroom1保持。准备供应商0，启动后转发单列在started-observation/provider账本；没有额外付费smoke。

## 监督、证据与终态范围

监督tb116只读跟进，不注入候选/模型反馈、不执行应用探针，不修改源码/配置/预算/重试，不重启/重放/另开/追加付费窗。无变化保持安静，原裁判在agent退出后执行。终态分开核reward/18项是否产生、业务交付/失败、OperatorClosureOnly持久Task/checkpoint、模型工具重复和传输重试。普通final/exit0/budget finalization不算持久完成。

终态本次analyze_comparison.py重算TB116/TB113/TB111/TB108完整轨迹，TB103报告更旧聚合注明原轨迹缺失不可重算；tool+canonical JSON额外重复sum(count-1)，仅排除process.session action=poll，成功同path/revision/start_line/end_line读重复。渲染命中仍算工具调用，转发按logical_request_index/重试链/完整admission-settlement账本核对，不仅按bodyhash，短窗/单次对照不证明因果。gateway转发计数不是发票真实调用数。

所有本窗准备/账本/捕获/快照/裁判原件从启动起在experiment-evidence：准备tb116-proxy-clean-retest-20261019，运行tb116-autonomous-e2e-proxy-clean-20261019，Windows windows-host-b33f35a8a44c77bcd2b884f3。不写回target。旧TB113180运行+34准备/4unknown输入585649输出98304、TB111166+32/3unknown输入234768输出73728、TB108361/82unknown输入15600370输出2015232、TB107零调用失败原件及更早TB95/TB97/TB100 unknown和.NET实际调用/token/账单unknown保留；旧target原轨迹缺口不冒充恢复，不退预留或重放。

实际验证为源0变化的定向环境清理检查、已锁定旧ELF的ABI/schema/双构造/hash及本次被动观察，不是重跑全仓CI或预先证明任务质量。终态冻结运行/Windows/准备原件并审计后删除监督，移除已完成本次计划任务定义，保留原件/容器/网络，无自动后继。host失败且副作用/用量不明只报告证据缺口，不自动恢复。
