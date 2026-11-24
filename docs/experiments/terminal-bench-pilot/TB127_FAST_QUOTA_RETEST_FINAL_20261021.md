# TB127：Fast档位及暂停/恢复原题原裁判完整付费复测终态

本次终态 **原reward0，业务交付失败，持久Task未完成**。原裁判的新MySQL-less容器启动API失败，未生成18项逐项结果或CTRF；不能填0/18。Native与host退出、账本闭合和证据捕获分别通过，不能替代业务成功。

identity `tb127-autonomous-e2e-fast-quota-20261021`；Task `84313da5-fac9-4b8c-9816-266bf800f47c`；run `851a9986-1f41-413f-ad65-0a788c9f6f92`；trial `live-database-cutover__ptMY99Z`。所有本次账本、ELF、源ZIP、运行/Windows捕获与冻结原件均在target外的experiment-evidence。

## 原裁判与实际业务交付

原result.json/verifier.reward.txt均reward0。`api.log`显示API lifespan在main.py第35行查询 `api_migration_state`，恢复后的PG不存在该表，抛出 `sqlalchemy.exc.ProgrammingError / psycopg.errors.UndefinedTable`，Gunicorn worker启动失败；原裁判90秒健康等待失败，18项测试没有进入逐项输出。没有额外应用探针、数据库查询、候选修补或裁判反馈注入。

官方收集的agent.patch为48,663字节，涉及_baseline.json/config.py/db.py/main.py/migrate.py/requirements.txt；pg.dump1,275字节、redis.rdb172字节、results.json29,986字节。文件存在不证明迁移完整，未另行执行pg_restore/候选应用检查。

原负载记录done=true、fail_count7598、fail_transport7598、fail_hard0；write_fail1285、read_fail6057、readback_fail256。计数与其失败记录均原样保留，不能以部分成功请求或程序退出消除原失败。这与新容器缺表启动失败分别记录。

## 模型、传输重试和用量

95模型决策、163工具调用；122次gateway转发=95初始请求+27次relay重试，按logical_request_index、chain、前后链接、请求SHA及durable重试记录逐笔验证，不仅按bodyhash分组。最后逻辑95的117–122号共6次请求均HTTP200后SSE error，hint=request_timeout/message_class=stream_incomplete；按额外重试5停止，最终retry_request_limit，连续unknown也达到6。实际等待满足2/4/8/16/32秒下限。总轮次/token/全局重试预算没有耗尽。

122 admitted/122 finished/1 opened/1 closed，active0、账本SHA链和终态行完整；其中94为已知成功、28为终态usage_unknown，**账本闭合不表示usage完整**。已知输入2,672,699（其中cached701,056）、输出142,398；未知预留输入5,734,892、输出688,128全部保留，未冲销/重放。gateway与CLI内部尝试、供应商真实调用/发票不同，不能用这些数字声称真实费用或降本。

曾有约17分钟和16分钟的无完成请求，原controller随后同body重试恢复；本次3分钟候选超时未热生效。最后6次错误分别约10–29秒就收到上游error，缩短无数据阈值本身不能消除这些主动错误，不证明EOF根因已解决。

## Fast与入口连续性限制

plan、Harbor环境、opened required_service_tier及全部receipt request_shape均为priority；94个完成响应报告default，28个无报告tier。Codex回包default/auto不能单独判断Fast关闭，见[维护者说明](https://github.com/router-for-me/CLIProxyAPI/issues/6460)。没有独立验证供应商调度、真实1.5倍速或价格。

终态发现外部gateway漂移：EXE磁盘SHA从32f0b9c9a4372e63853063b08b4f25a4f41134f514382a44dab15ae1445610ef变为86dbf8656bf8532dc4bfc33b4475d5a4bbaa78f148d0b66a7a039d65075784ec；GUI config.toml SHA从08312d378015044fd6760ceee5dc4a4d2dbf6672924abf34b5afeb08267039bb变为b0ba0fa9df75caf256ff8206009428e05e56e79e556ecbd96ba87c5cb51c05e6。当前gateway进程创建于北京时间13:42:19，晚于本窗13:38启动；版本字符串仍8.0.34。core config.yaml SHA保持，7890/无10808、request_retry3及可见bootstrap/log参数保持。无法证明gateway实现连续，也没有故障时底层socket/供应商原日志，不能将断流归因于某个代理或Fast开关。

普通post-run expected_policy因固定quota metadata config SHA漂移而拒绝。审计保留这一失败，另立明确记录外部漂移的终态审计；没有修改gateway、账号、代理或回滚文件来让检查通过。两次直接只读管理配置核查和终态审计中的一次GET均不调用推理，不导出凭据或其他client正文。本次不能当作仅改变Fast参数的干净因果对照。

## 执行闭环、checkpoint与持久Task

实际command-exit token与start匹配、return_code1、双路drains_complete、无forced_stop/host stop_requested或cancel-signal；私有捕获CAPTURED，186份捕获文件逐SHA通过。session_end stop=provider_transport、event_drain_complete、最终checkpoint已保存；结束时cancel请求得到no_active_turn，不冒充实际取消中活动回合。

20个checkpoint checksum有效，最终`checkpoint-1792566499367-b0a9cf27-a9fe-4b6f-b53c-fb0ae558b211.json`，SHA `cdec2c476790bc825dc830e5ba97f4d48ea278635f66d104609b800cf8e4207c`。Core持久Task仍active，OperatorClosureOnly，terminal_commit为空；session摘要awaiting_operator_review。Native/host/Windows退出0或1不改变这个事实。capture may_restore=false/source_quiescence_proven=false；捕获不产生Core恢复授权。

未触发真实quota等待或quota_retry_authorization。暂停恢复开关与固定source/max_resumes8已接线，但不能称本窗真实quota恢复验证通过。原5服务容器均已由Harbor停止，资源和网络保留；没有人工重启/恢复。

## 完整轨迹重复统计

本次用冻结analyze_comparison.py重算完整可得TB127/TB124/TB122/TB120/TB118/TB116/TB113/TB111/TB108原轨迹；更旧TB103/TB100/TB97/TB96/TB95来自保留报告，旧target原轨迹缺失，无法重算。精确指标为tool+canonical JSON参数的额外重复sum(count-1)，只排除process.session action=poll；成功读按path/revision/start_line/end_line分组，渲染命中仍算工具。

| 窗口 | 模型轮 | 工具调用 | 精确额外重复 | 排除poll重复/调用 | 同版本范围读重复 |
|---|---:|---:|---:|---:|---:|
| TB127 | 95 | 163 | 42 (25.77%) | 42/162 | 36 |
| TB124 | 49 | 70 | 12 (17.14%) | 12/70 | 6 |
| TB122 | 40 | 59 | 5 (8.47%) | 5/59 | 5 |
| TB120 | 209 | 437 | 136 (31.12%) | 131/424 | 114 |
| TB118 | 5 | 17 | 0 (0.00%) | 0/17 | 0 |
| TB116 | 8 | 17 | 0 (0.00%) | 0/17 | 0 |
| TB113 | 8 | 15 | 0 (0.00%) | 0/15 | 0 |
| TB111 | 6 | 16 | 0 (0.00%) | 0/16 | 0 |
| TB108 | 15 | 25 | 1 (4.00%) | 1/25 | 1 |
| TB103 | 400 | 716 | 212 (29.61%) | 197/675 | 183 |
| TB100 | 400 | 1140 | 389 (34.12%) | 387/1126 | 347 |
| TB97 | 400 | 940 | 360 (38.30%) | 339/901 | 324 |
| TB96 | 400 | 1255 | 526 (41.91%) | 433/1122 | 348 |
| TB95 | 400 | 786 | 256 (32.57%) | 235/736 | 202 |

TB127精确42/163=25.77%；排除1次poll后42/162=25.93%；成功读同版本范围额外重复36。比例高于TB124的17.14%、低于TB120的31.12%，但截断长度、业务进度、单窗样本与外部gateway漂移均不同，**不证明重复调用已稳定减少，也不证明Fast造成改善**。

## 锁、历史证据与验证范围

原40题文件、commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`/tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`、原裁判及缓存镜像保持。705生产源/ZIP、10控制器副本、新ELF `06d8cad1e75f79fdea9146b2b0cb9bf8bf4586e5b1cc6e7ce49fbe904106017d`、plan/grants/host及原配置预算哈希在投产TB128前核对通过；运行源码0变更。外部gateway漂移独立标明，未伪称全部入口hash不变。已完成Windows计划任务定义仅在host确0退出后导出移除，原件/容器/网络保留。

免费范围：TB126 Windows Python207+15跳过/222、Linux222，provider201/compose56双平台、Linux两crate alltargets Clippy/格式、2个最终Native network=none场景；非全仓CI，不替代真实供应商/业务结果。Windows长诊断路径read_text失败而WSL成功，另有审计helper字段名错误修正，均记录为观察问题，不当候选/Runtime失败。

所有历史unknown与旧target原轨迹缺口、.NET意外live实际调用/token/账单unknown独立保留，详情见本准备old-evidence-lock.json。包括TB12419笔3665800/466944、TB1223笔605275/73728（42号无finished）、TB12022笔3942745/540672、TB1183笔477666/73728、TB1163笔264813/73728、TB1134笔585649/98304、TB1113笔234768/73728、TB10882笔15600370/2015232，以及TB95四笔/TB97一笔/TB100十笔；不冲销/重放。TB121旧CURRENT/NEXT用原TB122副本核SHA，本次入口更新前也保存了prior-live-documents，其余冻结条目只读。

原终态审计冻结后再接入用户授权TB128三分钟idle候选，仅影响后续新运行，另记投产证据。不会因此重放本身份、恢复已finalize负载、追加预算或自动创建付费后继。完成本窗审计和免费修复投产后删除tb127监督停止。
