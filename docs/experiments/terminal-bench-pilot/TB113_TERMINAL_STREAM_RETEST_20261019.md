# TB113 修复后同题同裁判单次完整付费复测

2026-10-19；identity `tb113-autonomous-e2e-terminal-stream-20261019`。用户明确授权修复后重跑同一原题原裁判一次。托管host已接管，已见真实Runtime、模型返回和工具执行，尚未评分；实际执行观察保存在started-observation.json。trial `live-database-cutover__8rZKfck`，TaskId `de84e2c7-2879-4f39-9027-fd0557996736`。启动后700源/9控制器/40原题/ELF再核对通过。

## 修复与准入

本窗采用[TB112修复](TB112_TRANSPORT_ROOT_AND_FAILURE_CLOSURE_REPAIR_20261019.md)：完整错误帧立即停止，尾随成功不能覆盖；unknown记账和原v5重试授权保持；Rust保留v5终止原因。更深外部EOF原因因旧上游原流缺失仍未隔离，不宣称已经根治转发/供应商故障。

700源码/冻结ZIP、新ELF、40份原题及固定官方commit/tree/任务与原裁判和缓存镜像逐SHA/ID核对。真实Harbor agent和verifier构造及原镜像ABI通过，未启动环境或推理探针。准备阶段供应商0；运行后实际转发另行记账。ELF SHA256 `dddfdce553dcc399745c6b2760f17209848de142afe1e3d472221ed10746302e`。

与TB111保存的实际Harbor配置按同schema展开比较，模型/提示/权限/预算及全部fixed_policy字段相同；仅身份、路径、二进制、授权有效期更新，集合默认字段排序不是语义变化。仍为gpt-6-luna/responses/max、400决策460转发16M输入3276800输出8小时、v5流重试60/单请求2/连续unknown3/headroom1。不导入旧候选、Runtime或观察反馈，不重放任何旧身份。

## 监督与验收

Task Scheduler + systemd 托管，Restart=no；监督tb113只读读取账本、观察、host和原裁判，不执行应用探针、不发候选/模型反馈、不修改运行源码/配置/预算/重试，不重启/另开/追加窗口。原裁判在agent退出后执行。运行期间不报告早期重复改善，不把主机exit0/普通final/budget finalization当持久Task完成。

终态分别记录原reward/18项是否实际产生、实际业务交付/失败证据、OperatorClosureOnly持久Task与checkpoint、模型工具重复和转发重试。重点核完整error/failed/incomplete帧结束、Runtime stop reason及失败后保存原指令/任务；已知用量与unknown预留分开，gateway转发数不当实际供应商发票调用数。代理外部断流仍出现时保留证据缺口，不改共享代理设置或发额外付费探针。

## 冻结证据与对照

全部原件在target外。准备目录`experiment-evidence/tb113-terminal-stream-retest-20261019`；运行目录`experiment-evidence/tb113-autonomous-e2e-terminal-stream-20261019`；Windows目录`experiment-evidence/windows-host-24ecadb4b7df93c771146277`。

TB111166运行/宿主+32准备原件、TB108361原件逐SHA保持；TB111三笔unknown输入234768/输出73728、TB10882笔unknown输入15600370/输出2015232及TB107零调用失败原件保留。旧target被清理造成原轨迹缺口、旧TB95四笔/TB97一笔/TB100十笔unknown和.NET意外live真实调用/token/账单unknown不冲销、不重放；具体old-evidence-lock.json。

终态本次analyze_comparison.py在新目录重算TB113/TB111/TB108完整轨迹，旧TB103报告里的更早聚合保留不可重算说明。指标tool+canonical JSON参数额外重复sum(count-1)，仅排除process.session action=poll，成功同path/revision/start_line/end_line读取重复；渲染命中仍算工具调用，模型轮次与转发重试单列，并按logical_request_index/重试链/完整账本核对。短窗和单次对照不能证明因果。

实际验证范围为TB112所列定向本地检查、离线构建、原ABI、schema/双构造、源/配置/hash锁和本窗被动观察；不是全仓CI或真实任务通过证明。终态冻结全部原件并审计后删除监督，移除已结束的本次计划任务定义，保留证据/容器/网络，不创建后继。host失败且副作用/用量不明时只报告缺口，不自动恢复。
