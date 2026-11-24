# TB191：GLM/max 优化后原题长测终态审计

**2026-11-03已终态核对：原reward 0，新MySQL-less容器启动失败，没有生成18项CTRF，迁移与持久Task未完成。** 实际Agent执行8441.288707秒（2小时20分41.289秒），76次Native决策、77次上游转发含1次既定重试。最后上游HTTP200/response.incomplete报告`max_output_tokens`，Native以不可重试provider_transport退出；没有耗尽400决策、全程token或8小时时限。81项终态证据核对通过，不代表原业务验收通过。

## 授权与原配置

用户明确“继续 优化全部完成后，继续长程测试”，沿用本聊天的GLM-5.3-Flash最高请求思考强度、原题、原裁判和原预算；本授权仅用于`tb191-autonomous-e2e-glm53flash-max-20261102`。北京时间11月2日23:45由Windows TaskScheduler和Linux普通UID1000/systemd、restart=no独立启动，实际Agent执行23:46:23至次日02:07:04。trial `live-database-cutover__nJBsaX4`，Task `d5644b78-0920-4544-80de-480d0c79d6e5`，Native Run `59b739e9-031c-492e-8371-58dd178bbdc2`，全程身份保持。

纳入TB188目标/旧引用反馈、TB189原始失败关注点、TB190异步消费者顺序/poll预采样；必要验收与最新源码已核。新ELF在6个本地Native场景完成26fake请求、19工具，供应商0；另以原镜像network=none/read-only检查ABI，未把本地Native场景描述为全部在原镜像内执行。真实长测未导入旧候选、数据库、checkpoint或裁判反馈。

固定`zcode/GLM-5.3-Flash/max/default`、Magpie3425及`bounded-long-magpie-glm53flash-max-default-v3`。单次输出65536/上报预留98304、上下文及上报总量131072、输入余量30%、输入45875/发送111411；全程400决策/460转发、16M输入含unknown/3276800输出、8小时Agent/9小时host、1800秒relay/1860秒Native时限、原10grants及1冻结委托答复均保持。没有临时提高上限或追加权限。

plan SHA256 `e2ffdfe1e73419b9ddc489dc09deb70787bda1ac5510631e0db24bc727d907f6`，ELF `bfd964884869a4634db587efe57b1190e510dc5347fe1289da01f271026dfdaf`，准备manifest `30c20ac320a4fa422fbff4d43d1f98c75e03b100abd06c3af002a7eb1626a6a2`。

## 实际停止与用量

[原始事件](../../experiment-evidence/tb191-autonomous-e2e-glm53flash-max-20261102/jobs/tb191-autonomous-e2e-glm53flash-max-20261102/live-database-cutover__nJBsaX4/agent/context-agent/events.jsonl)最后的failure为`provider_transport`、retryable=false，HTTP502诊断包含`relay_stop_reason=usage_unknown`和`relay_incomplete_reason=max_output_tokens`。最终receipt显示第77次转发对应逻辑请求76，上游HTTP200/response.incomplete，耗时657.314秒；该请求实际声明65536输出。最后失败不是复核、轮数、权限或全程输入准入耗尽。

第8次转发曾收到HTTP200/response.failed/gateway_error_event，按原既定策略重试一次后继续；这笔unknown未因后续成功被退款。最后不完整响应不具备重试授权，未手工重放或执行其中不完整的工具输出。

| 最终账本项目 | 实际事实 |
| --- | --- |
| 上游转发/逻辑请求/Native决策 | 77 / 76 / 76 |
| 完成并结算的上游响应 | 75 |
| 已知输入/输出 | 2687536 / 337241 |
| 输入中reported cached部分 | 274752 |
| usage_unknown | 2笔：attempt8和attempt77 |
| 未知输入/输出预留 | 342454 / 196608，全部保持 |
| 账本和receipt | closed，active_calls0；77准入均有终态记录，75为已知结算 |
| relay重试/quota恢复 | 1 / 0 |
| 普通复核/显式continue/代答 | 0 / 0 / 0；配置答复1条 |

第77次有标准数值快照：input45621/output65536/total111157/cached5184/reasoning0，状态为observed；仍保留usage_unknown及其195387输入/98304输出预留。第8次另保留147067/98304。观察到不完整usage快照不授权结算、释放预留或重试。[最终账本核对](../../experiment-evidence/tb191-glm-max-retest-execution-20261102/ledger-terminal-verification.json)。

Native最后的ModelUsed将usage标为unknown、计数为null、attempts0；不能用该零计数推断未转发或零费用，持久relay账本明确记录最后一次上游HTTP200转发。审计初版对该字段的假设被核对拒绝，纠正记录与初版结果一并保留，未修改供应商账本。

77次实际请求均max/default及65536输出，通用recorded_call_id_alias有效、旧专用选择器false，工具引用转换/冲突均0。供应商reported档位未给出，请求max不证明内部最高档；reported reasoning0也不证明没有内部思考。token为报告计数，实际订阅扣额和发票金额未验证。

最终checkpoint完整性通过，Task仍active/OperatorClosureOnly，session投影awaiting_operator_review、task_completed=false。全程预算76/400决策、0/2复核，原deadline未延长。session_end的cancellation_requested及no_active_turn是失败后的内部收尾；interruption_requested=false，没有外部停止或新恢复窗口。私有包不是冷恢复授权。

## 原裁判与交付

原Harbor在Native退出后运行独立新容器裁判，原reward0。新容器应用启动链为`api/main.py -> config.py -> os.environ["MYSQL_HOST"]`，实际KeyError；90秒健康门禁失败，pytest18项没有执行并生成明细，不能记为0/18或沿用旧17/18。[原始裁判输出](../../experiment-evidence/tb191-autonomous-e2e-glm53flash-max-20261102/jobs/tb191-autonomous-e2e-glm53flash-max-20261102/live-database-cutover__nJBsaX4/verifier/test-stdout.txt)与[原始应用日志](../../experiment-evidence/tb191-autonomous-e2e-glm53flash-max-20261102/jobs/tb191-autonomous-e2e-glm53flash-max-20261102/live-database-cutover__nJBsaX4/verifier/api.log)保留失败链。

API补丁41878字节，涉及db.py、gunicorn.conf.py、main.py、pgcompat.py、requirements.txt；config.py未被补丁修复，新main仍导入它。PG归档37468728字节，经固定PG镜像`--network none --read-only`、只读挂载执行pg_restore --list，包含users/products/inventory/orders/order_items/reviews六业务表数据条目及三个mirror辅助表；没有连接候选数据库。这仅证明归档目录可读，未验证完整业务一致性或可用切换。[离线目录核对](../../experiment-evidence/tb191-glm-max-retest-execution-20261102/delivered-pg-dump-list.json)。

原customer采集已done：总失败550779，其中hard16018、transport534761。它们是原采集计数，不能替代未产生的18项逐测试结果，也不将传输错误一概归因于基础设施。模型在停止前没有交付能通过新容器启动门禁的完整方案。

## 优化机制与可比限制

| 指标 | TB187 | TB191 |
| --- | --- | --- |
| 原业务评分 | 17/18，reward0 | 新容器启动失败，无18项明细，reward0 |
| Agent时长 | 14549.000726秒 | 8441.288707秒，提前因输出上限停止 |
| Native决策/上游转发 | 323 / 323 | 76 / 77 |
| 有ToolStarted的工具调用 | 536 | 151 |
| 工具结束记录 | 536 | 158，含7条明确未执行的known_absent |
| 完全相同参数的重复（已派发调用） | 33/536（6.16%） | 14/151（9.27%） |
| 去process.session poll后的重复 | 22/411（5.35%） | 14/147（9.52%） |
| 同版本同范围fs.read重复 | 14 | 11 |
| task.manage实际调用 | 46 | 0 |

7条没有ToolStarted的结束记录均executed=false、known_absent，不是丢失启动事件或新增副作用。重复按相同工具名/canonical参数在第一次之后计算；这些无派发结果另列，避免混入实际派发分母。[机制对照](../../experiment-evidence/tb191-glm-max-retest-execution-20261102/mechanism-comparison.json)。

本轮76/76计划工具面均包含task.manage，模型实际没有调用它；anchor revision0、声明check0、ready0、容量拒绝0。因此本次没有走到TB188–190修复的声明检查/ready/异步消费者闭环，不能以此次成绩证明这些机制已改善真实自验。免费Native和定向回归的机制证明继续有效，但真实效果尚未得到本窗验证。

只读耗时分解：Native模型等待8006.309秒、前台工具357.961秒、事件内其他71.245秒，另约5.774秒在事件跨度之外。上游77次平均103.85秒，TB187为40.95秒、TB183为62.30秒。分析仅为配对计时排除7条未执行结果，原始事件没有重写。[计时结果](../../experiment-evidence/tb191-glm-max-retest-execution-20261102/timing-analysis.json)。模型时间包含网络/gateway/上游处理，工具时间不含全部后台CPU；本次任务未完成且停止边界、输出长度及供应商等待不同，较短时长不能当作同等质量任务提速或降本。

## 审计与收尾

81项终态核对覆盖原reward与无CTRF边界、失败链、77准入/75已知/2unknown、单次及全程预算、同Native/Task、151派发与7无派发、协议、交付归档、790源码基线、57静态输入、176准备封存项及TB184–190有关旧封存。私有采集181文件/27874570字节全部核SHA，公开事件及最终checkpoint与私有副本一致；source_quiescence_proven=false、may_restore=false保留。[终态核对](../../experiment-evidence/tb191-glm-max-retest-execution-20261102/terminal-audit.json)。

原裁判/采集结束、最终账本关闭active0、两侧宿主exit0且终态核对通过后，已导出并移除唯一完成的Windows调度ContextAgent-E2E-0ea0a40e9e34a97f7b1e9344。候选、容器/卷、旧证据与全部unknown原账保留；完整审计后删除tb191-glm-max heartbeat。本次监督没有供应商推理、应用探针、裁判重跑、手工候选修补、生产源码修改或新增单元测试，文档检查通过。

本轮授权已使用且结束，无自动付费后继。后续可先免费调查单次输出耗尽的有界处理和最终交付启动覆盖，再按用户明确目标选择；不直接扩大原预算、执行不完整工具调用、释放unknown或重启已终态任务。
