# TB120 原8317中转与v6重试原题原裁判完整付费复测

用户于2026-10-20明确授权新的单次完整付费复测，identity `tb120-autonomous-e2e-original-route-v6-20261020`。独立宿主实际启动北京时间2026-10-20T01:56:35.474000+08:00，首模型事件2026-10-20T01:57:11.124000+08:00；trial `live-database-cutover__mK5ywAE`、TaskId `d0449f26-e462-47b8-b714-bda9356e84d2`、RunId `948574db-266c-42f7-8cc4-3367c0b0d5fe`。已直接只读观察到Runtime、成功模型返回与工具执行，尚无原裁判成绩，未声称业务/持久Task完成或重复改善。

原题40文件commit452bf305c6daa62fc59061d22133a7cbc7c1572e/tree5821e6e3b25686e6460eaa46faa350ae7ec9dd19、原裁判与缓存镜像锁通过。Native与upstream均gpt-6-luna，Responses/max；专用relay→127.0.0.1:8317/v1 CLIProxyAPI8.0.34→现有7890，无Magpie model前缀。中转当前版本不同于更早8.0.32调查，本轮未升级或改动其配置/账户/代理。700源/ZIP与TB119逐SHA相同，Rust0变更，精确ELF `dddfdce553dcc399745c6b2760f17209848de142afe1e3d472221ed10746302e` 复用；9控制器/plan/grants/host/实际Harbor配置均锁定并在启动后复核。

与TB116原Harbor提示、权限及原配置逐字段归一化一致，grants只更新时间；400决策、460转发、16M输入、3276800输出、8小时保持。唯一授权策略差异为TB119已验证v6：整窗仍60次重试，每请求额外5次、连续unknown6、base2、等待下限2/4/8/16/32秒、下一同规模请求headroom1。实际ledger opened已核对5/6/base2/460，不只依据预览配置。普通legacy receipt不含映射model字段时，按锁定plan/Native原请求/profile核实，不伪造字段。

首次免费准入比较发现debug_model_requests默认false与TB116原观测设置true不同，付费前门已拒绝，没有admission/provider调用。保留原prepared plan/preview/preflight，在尚未准入时对齐该既有私有捕获开关，再核配置完全一致。源码/提示/权限/预算未因此变更，未重放旧身份；记录见pre-admission-observation-alignment.json及rejected-free-preparation。

免费验证采用同SHA源码TB119结果：Windows167通过1跳过/168，Linux168/168；真实ELF+当前relay本地模拟验证三次失败后恢复、六次失败止损、等待中取消，均supplier0。硬超时按既有契约只核回合前checkpoint，初始探针错误预期保留，不当最终保存。真实Harbor agent/verifier非target构造未start、原镜像networknone只读ABI --help和Docker网络inventory/dry-run通过。本轮未重跑不变源码的整套测试，以上不是新全仓CI。实际host/agent-tui代理变量快照均空，无10808，未强制重启Codex父软件。

所有本窗账本/私有捕获/状态/原裁判原件在experiment-evidence/tb120-autonomous-e2e-original-route-v6-20261020，准备源锁与验收在experiment-evidence/tb120-original-route-v6-retest-20261020，Windows证据windows-host-e47352e05eb8d5fd602337c3。旧TB118172+48、TB119120、TB11733、TB116176+35、TB113180+34、TB111166+32、TB108361、TB1159及TB107/保留历史报告逐SHA保持；旧target清理缺口和所有真实unknown（含.NET意外live）保留，不冲销或重放。Native模拟unknown不并入真实账单。原件/容器/网络不清理。

tb120监督仅被动读取，不向候选/模型注入反馈、运行应用探针、手修候选或改变源码/配置/预算/重试，不重启、重放、追加或开后继。初始聚合observer快照存在滞后，启动确认使用完整原events/ledger行和只读进程metadata，不写回运行文件。终态原裁判reward/18项、实际交付、重复指标和OperatorClosureOnly持久Task/checkpoint分开报告；普通final/exit0/budget finalization不当完成。调用总数、逻辑模型轮次、relay重试与中转内部尝试/发票分别核实，不只按bodyhash，也不以短窗计数证明改善。

终态用本次analyze_comparison.py重算完整TB120/TB118/TB116/TB113/TB111/TB108，旧TB103及更早仅保留报告聚合不能重算。方法为tool+canonical JSON额外sum(count-1)，仅排除process.session action=poll，成功同path/revision/start_line/end_line读重复，渲染命中仍算工具。最终写TB120_ORIGINAL_ROUTE_V6_RETEST_FINAL_20261020.md/json并冻结运行/Windows/准备原件验SHA；审计后删除监督并停止，仅确认host终态后移除本次已完成计划任务定义，无自动后继。宿主失败且副作用/用量不明只报告缺口，不自动恢复。
