# TB127：Fast请求档位及暂停/恢复的单次原题原裁判完整付费复测

用户已授权新身份完整复测。现已观察真实Runtime、模型返回和工具执行，尚未评分，Task仍active，不声称完成。

- identity `tb127-autonomous-e2e-fast-quota-20261021`；Task `84313da5-fac9-4b8c-9816-266bf800f47c`；run `851a9986-1f41-413f-ad65-0a788c9f6f92`；trial `live-database-cutover__ptMY99Z`。
- 原模型gpt-6-luna/Responses/max、8317→7890、原提示和权限保持。400决策/460转发/16M输入/3276800输出/8小时；v6全局60重试、每请求额外5、连续unknown6、2/4/8/16/32秒下限及headroom1不变。
- 本次新增显式 `OPENAI_SERVICE_TIER=priority`，不把1.5倍速当预算倍数。Fast选择锁进plan、Harbor环境和relay准入/账本；未知或回包default不改写。单次小验证已完整completed/input388/output28/unknown0/1gateway，但未测速度；CPA Codex回包可能仍为default，实际出网档位/供应商调度和真实加速没有独立证明。见[接线与验证](TB126_FAST_SERVICE_TIER_SUPPORT_20261021.md)。
- 既有quota暂停恢复启用、绑定只读账号source/max_resumes8；仅生产controller在同一Native内部自动等待并按原期限重试exact-body，等待计入原deadline/grant。监督只读，不手动写控制、发取消信号、清冷却、切账号/代理或追加窗口。
- 原题40文件/commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`/tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`、原裁判和缓存镜像冻结。705源ZIP、10控制器与新ELF `06d8cad1e75f79fdea9146b2b0cb9bf8bf4586e5b1cc6e7ce49fbe904106017d`逐SHA保持，真实Harbor agent/verifier构造不start及网络dry-run通过。与TB120原Harbor规范化比较只允许quota私有路径与service_tier配置差异，原grant范围/id/次数同值，新鲜窗按原规则给出到期时间。

本次运行[目录](../../../experiment-evidence/tb127-autonomous-e2e-fast-quota-20261021)与准备[目录](../../../experiment-evidence/tb127-fast-quota-retest-preparation-20261021)均在target外；包括源ZIP、ELF、原账本、Windows与冻结证据。没有恢复旧已finalize负载，没有旧补丁/数据库/裁判反馈注入。target仅可变构建cache。

免费范围：Python Windows207通过+15跳过/222、Linux222/222，provider201/201与compose56/56双平台；Linux两crate全targets Clippy/格式；最终ELF两个network=none场景验证priority下同Native quota等待/原后台PID/精确重试，以及host取消ACK/实际退出/drains/私有捕获。合成quota不是本付费窗真实quota恢复，未触发就明确未触发；不是全仓CI。初期fixture/兼容检查失败和修正证据完整保留。

终态分别记录原裁判reward/18项实际结果、业务交付/失败、OperatorClosureOnly持久Task及checkpoint；普通final/exit0/budget finalization不当完成。裁判未跑或未产18项就记缺失，不能伪填0/18。核全admission/settlement与logical_request_index/chain/链接，模型轮次、relay重试、CLI内部tries和发票分别报告；在途预留与终态unknown不混同，不补造缺失finished。

用本次analyze_comparison.py重算完整TB127/TB124/TB122/TB120/TB118/TB116/TB113/TB111/TB108轨迹，并对照TB103保留更旧聚合。tool+canonical JSON额外重复sum(count-1)，仅排除process.session action=poll，成功读按path/revision/start_line/end_line；渲染命中仍算工具，不以单次短窗证明重复下降或因果。旧target原轨迹清理缺口、.NET意外live真实调用/token/发票unknown及全部历史unknown保持。

只读tb127监督到终态冻结审计，然后删除停止，无自动付费后继；仅host确已终态才导出移除完成Windows计划任务定义，容器/网络/原件保留。宿主失败且副作用/用量不明仅报告缺口，不自动恢复。
