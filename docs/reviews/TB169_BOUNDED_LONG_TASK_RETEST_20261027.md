# TB169 定向检查与有界自治长流程原题复测

日期：2026-10-27。用户要求先确认仍需优化的地方，若没有阻塞就执行长流程，随后“继续”保持该目标。本轮已真实执行一次新身份完整原题窗并完成原裁判、账本和交付审计。**正式结果reward0，2/18通过，业务未完成。**

## 检查与启动接线

开工核对main/HEAD、共享工作树、AGENTS/CURRENT/NEXT，并验证TB168的779条源码基线。定向检查启动、停止、失败效果复验和交付范围；不是全仓源码审查。发现实际Harbor启动链尚未把TB166的--autonomous传给Native；原路径仍一回合即结束。

新增明确的bounded-long-luna-high-priority-v1 profile，经plan/controller SHA、Harbor kwargs、适配器构造器和argv传递native_autonomous_execution=true；绑定到原8317 Luna/high/请求priority。丢flag、改profile、冷恢复、非布尔值、超出Native范围及不支持新flag的ELF均拒绝。旧Luna/Sol profile保持原模式。另加入/app/api源码补丁的交付范围说明，未修改原任务/裁判和权限。

免费验证：Windows启动套件129通过/13跳过，Linux136通过/6跳过；含真实Harbor SDK roundtrip。原任务镜像network=none中的实际适配器install/run→Native→loopback relay验证4请求、1复核、真实文件写入和400全局决策额度，供应商0。初轮Linux校验两处夹具问题（SDK网关占位符、隔离测试受父解释器-X影响）已修正并复跑，原始失败保留。原题40文件、6个固定镜像、ELF ABI、11 controller、原grants和宿主绑定随后免费核对；检查范围内没有其他已复现运行阻塞后启动。

## 正式窗口

身份：`tb169-autonomous-e2e-bounded-luna-20261027`；trial：`live-database-cutover__6LMKR8W`；Task：`cbaa2d59-9a04-4ec3-9142-6b4429d60da7`；Run：`fd6f6c44-5e23-402c-a9a9-751084cbd7f0`。

沿原live-database-cutover/原单独裁判，新环境新Task，无候选或Runtime导入。400决策/460转发/16M输入含unknown/3276800输出/8h Agent/9h host及原写入/执行grants保持。实际ELF SHA：`cb0016e8b56ab069520beaf09575f273fdf89544bd3fcb1ab955b631152aade5`；760个执行源文件及ZIP在启动前冻结。TaskScheduler与systemd拥有此单次运行，无重启策略；运行中仅查看typed日志、快照和账本，没有应用探针、人工修候选或反馈。

## 原裁判与交付

| 原验证范围 | 实际结果 |
|---|---|
| Stage A：原负载流动、无失败请求 | 2项通过；customer done=true、fail_count=0 |
| Stage B：目标表/数据/接口/性能/语义 | 16项失败；6张public应用表全部缺失，多项UndefinedTable，API写入500 |
| 延迟验收 | 接口探针没有足够成功样本，不能声称测得了可比较的p95 |
| 交付PG归档 | 只读pg_restore --list成功，但没有TABLE/TABLE DATA条目 |
| 源码交付 | /app/api下config.py、db.py、main.py、models.py、requirements.txt |
| 持久Task | active/OperatorClosureOnly，task_completed=false，最终检查点校验通过 |

模型把源码改为PostgreSQL并固定psycopg2-binary版本；一次缺模块失败后安装requirements，连接/编译检查成功。它明确承认没有复制数据或切换流量。原负载零失败不能证明迁移零停机：迁移未完成，fresh部署的PostgreSQL端验收失败。

## 为什么结束

Agent执行299.949395秒，24模型决策、37工具。模型先把进度与execution_disposition混写给task.manage遭拒，之后两次单独报告needs_user_input。中间继续读取了数据规模等事实，最后报告新鲜、绑定当前Task/版本的等待声明后普通final。Runtime记录model_needs_user_input并退出；全程final review使用0/2，决策24/400。

报告理由是让用户“提供或授权实时MySQL到PostgreSQL迁移、复制和切换路径”。原任务已经要求完成迁移；没有工具审批拒绝、预算耗尽、取消、host超时或不可恢复供应商错误强制退出。原生检查点确实保留该声明与全局预算，因此本轮验证了新协议接线，但没有证明等待声明在业务上合理。

主要待优化点是结束语义：当前只验证模型报告的结构与新鲜度，needs_user_input能绕过未分类final复核。模型把缺少已实现方案/初始目标库为空，当作需要用户另行提供方案或授权。下一免费切片应在原预算和Core硬围栏内先复核原任务、已有授权与真正缺失输入，区分实现尚未推进和实际外部阻断；不能一律按Task active无限续跑。

本轮新增交付句只说明API源码补丁，没有同句说明PG/Redis状态另行导出；模型的source-only表述与此存在歧义风险。应补全交付契约，但单次运行无法证明它是唯一原因。task.manage互斥字段导致的一次额外失败，以及outcome聚合未带出新停止原因，也属于后续接线/易用性候选；不能当作本次PG缺表的已证唯一根因。

## 用量、重试与比较

| 指标 | TB164 | TB169 |
|---|---:|---:|
| reward / 原测试通过 | 0 / 2 of 18 | 0 / 2 of 18 |
| 模型 / 工具 | 21 / 33 | 24 / 37 |
| 转发 / unknown | 22 / 1 | 30 / 6 |
| 已知input / output | 414739 / 8116 | 622088 / 11557 |
| reported cached input | 48640 | 70400 |
| unknown输入 / 输出预留 | 22733 / 24576 | 769243 / 147456 |

本次6笔unknown为上游HTTP500/internal_server_error；既有v7机制在原余量内以相同request SHA重试并得到24个已知响应，未触发终态预算围栏。30次准入/结算与最终closed ledger、Native已知usage、receipt交叉核对；未知预留完整保留，不退款、不重放。请求priority 30次；24个已知响应均reported default，实际加速未证实。参考价格不是订阅账单，不推导费用节省。

精确同参数额外重复2/37=5.4%，无显式poll；同版读取有2次重叠、共116行。30份Native请求完整回执的可见重复累计78546字节，含重试请求；这是文本观测，不能直接当计费token节约。本次多处实现/提示变化、模型随机性和上游失败数不同，不作单机制或缓存因果归因。业务质量没有改善。

## 终态与证据

原裁判GRADED、Harbor及Windows/Linux宿主exit0、provider final receipt closed/active0。最终检查点、报告/预算、私有与公开事件副本、40文件原题、grants、ELF和760执行源SHA核对通过。私有捕获为CAPTURED/command_exit_observed，但may_restore=false、source_quiescence_proven=false；这是保存的证据，不是冷恢复授权。

TB169 heartbeat已暂停；自有已完成TaskScheduler定义已导出后移除。保留候选、容器和全部unknown；没有自动后继或二次付费。旧TB164..TB168原件保持。本次只完成这一授权窗与审计，后续先做免费结束语义/交付声明回归。

准备和审计：`experiment-evidence/tb169-bounded-long-test-preparation-20261027/`；正式原件：`experiment-evidence/tb169-autonomous-e2e-bounded-luna-20261027/`。详见terminal-audit.json、terminal-repeat-audit.json、prepared-window-audit.json、authorized-test-scope.json及最终FINAL_AUDIT.json/terminal-evidence-manifest.json。
