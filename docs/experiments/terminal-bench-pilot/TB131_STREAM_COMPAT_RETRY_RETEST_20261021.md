# TB131：流式兼容与增强重试的单次完整付费复测

用户授权修复后再次完整测试。真实Runtime、模型返回和工具执行已观察，原裁判尚未评分，持久Task尚未完成。

- identity `tb131-autonomous-e2e-stream-compat-retry-20261021`，Task `43e25a9a-8eaa-492f-b2cf-eef0abd33f7a`，run `a7a2728b-5e0d-47da-935b-2cf55565531a`，trial `live-database-cutover__wDdZiQc`。
- 原题40文件、commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`、原裁判和缓存镜像保持。原gpt-6-luna/Responses/max、8317→7890、priority及暂停恢复开关、原提示/权限保持；不是恢复旧已结束trial。
- 整窗400决策/460转发/16M输入/3276800输出/8小时、全局60重试保持。TB130授权变化为每请求额外5→10、连续unknown6→11、退避2/4/8/16/32/60秒封顶；idle180/total1800/Native1860保持。每个unknown继续预留，exact-body持久授权、下一请求headroom和期限保持；暂停等待不延长grant。
- 707源ZIP/10控制器/plan/grants/host锁通过；Rust未改，精确复用TB126 ELF `06d8cad1e75f79fdea9146b2b0cb9bf8bf4586e5b1cc6e7ce49fbe904106017d`。免费双平台232项（Windows217+15跳过、Linux232）及最终7项兼容回归通过；实际Native七失败后第八次恢复、等待中取消通过。复用同源TB126 provider201/compose56/Clippy与quota隔离验证，非全仓CI、非真实quota恢复或业务成功。
- 已接入SSE event类型回退、明确completed的response.done规范化及歧义/冲突拒绝。新增诊断只含中转边界、耗时和受限版本，不包含正文/密钥。没有替换共享8317定制EXE或改账号/代理；其内部物理断流原因仍未确认。本窗锁定实际8.0.37 HTTP头及EXE/config，旧core-version.txt不是版本权威，终态复核外部漂移。首次旧8.0.36假设准入拒绝的原件保留，修正以HTTP头/安装记录/EXE交叉锁当前8.0.37，拒绝阶段真实模型0。

封存后只有只读监督辅助脚本的phase字段读取发生哈希偏差，启动前检查未阻止启动；原件与偏差记录保留，707生产源/10运行控制器/ELF/config预算复核保持。初次非root observer读取Native环境为unknown，后续root只读复核；这些不是Runtime或候选故障。

本次[运行账本](../../../experiment-evidence/tb131-autonomous-e2e-stream-compat-retry-20261021)及[准备证据](../../../experiment-evidence/tb131-stream-compat-retry-retest-20261021)全部target外。历史unknown、原成绩、冻结原件和旧target清理缺口独立保持，不冲销或重放。本窗无外部应用探针、候选修补或裁判反馈注入。

终态分别报告原reward/18项实际结果、业务交付/失败、OperatorClosureOnly持久Task/checkpoint；普通final/exit0不是完成。原裁判缺失就记录缺失。按相同口径对比完整TB131/TB127/TB124/TB122/TB120/TB118/TB116/TB113/TB111/TB108轨迹；tool+canonical JSON额外重复sum(count-1)，仅排除process.session poll，同版本范围读，模型决策/relay重试/CLI内部尝试/发票分列。单次混合长度不能证明因果。

只读监督至真实终态审计冻结并清理本次完成Windows任务定义后停止，无自动付费后继。若未触发quota，则不声称真实quota恢复验证；宿主失败且副作用/用量未知时仅报告缺口，不自动恢复。
