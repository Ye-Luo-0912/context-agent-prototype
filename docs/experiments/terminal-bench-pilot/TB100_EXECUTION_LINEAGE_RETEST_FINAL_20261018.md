# TB100 执行身份链修复版原题原裁判复测最终审计

状态：FINAL_AUDITED_NO_GRADE_INFRASTRUCTURE_FAILED。付费模型阶段已结束，完整原裁判复测未完成。

本轮精确重复比例下降，但重复调用总量和同版本/范围重复读取均上升，不能宣称重复调用已减少。模型最终明确承认迁移未完成，Runtime 持久 Task 仍 active。原裁判环境在创建 Docker 网络时失败，没有 reward 或18项结果；缺失不计为0分，也不计为通过。

## 身份、时间与原配置

- identity：`tb100-autonomous-e2e-execution-lineage-20261018`；trial：`live-database-cutover__5BZsmjg`。
- TaskId：`d2fb5071-5ed6-4b8f-9380-235867897c52`；RunId：`c3074313-41a3-494e-9a83-0015356a6a87`。
- 原模型阶段：2026-10-18 06:51:41.739550 至10:30:18.401921 UTC；Harbor trial 于10:31:07.820510 UTC结束，托管宿主随后正常退出。Host/Native exit0 与业务成绩分别记录。
- 原题40文件、原裁判、controller7文件和全部原策略保持；与TB97逐字段比较，仅identity、binary_relative、binary_sha256、grant_sha256、grant_expiration_ms五项不同，grants除有效期逐项相同。
- 原预算400模型决策、460转发、16,000,000输入、3,276,800输出、agent28,800秒、host32,400秒；模型、推理参数、上下文/工具额度及重试策略保持。
- ELF SHA256：`5f62d414a2bbd558092a9dcfca8cf05fcd983deeedca5827f998d3e2f3d38dd8`；plan SHA256：`5a61bc0743e8f4795f1c0a0c5ff48887256c2c80072b876f264013071d863886`；source manifest SHA256：`75001db3c6bb3828aa327e6aec7ebfed74efd7049a3d008ba01cec4841c720b1`。

本轮使用TB98/TB99之后已验收的修复版。相对TB97共8份Rust文件有变、514份Rust/Cargo源文件保持；`prompt.rs` 文件内有有界热点正文选择算法及回归变化，不能称其文件SHA与TB97相同。已逐差异核对，该文件未增加提示指令/模板文字；TB99本身未改该文件。生产源码与运行配置在本轮准入后保持冻结。精确清单见 `source-delta-vs-tb97.json` 与 `prompt-cache-delta-vs-tb97.patch`。

## 完整重复调用对照

四轮模型决策均为400。沿用TB95口径和TB96 `analyze.py`，仅在TB100新目录生成对照文件；没有覆盖旧结果。离线分析脚本允许已关闭但无成绩的终态，原始事件、分组算法及排除口径保持；该分析不产生原裁判成绩。

| 版本 | 工具调用 | 精确参数额外重复 | 排除session poll后的额外重复 | 同版本/range成功读取额外重复 | 原reward与通过数 |
|---|---:|---:|---:|---:|---|
| TB95 | 786 | 256 / 786 = 32.5700% | 235 / 736 = 31.9293% | 202 | 1.0；18/18 |
| TB96 | 1255 | 526 / 1255 = 41.9124% | 433 / 1122 = 38.5918% | 348 | 0.0；12/18 |
| TB97 | 940 | 360 / 940 = 38.2979% | 339 / 901 = 37.6249% | 324 | 0.0；16/18 |
| TB100 | 1140 | 389 / 1140 = 34.1228% | 387 / 1126 = 34.3694% | 347 | 无成绩，裁判环境失败 |

相对TB97，总工具调用+200，精确额外重复+29、比例下降4.1751个百分点；排除poll后重复+48、比例下降3.2554个百分点；同版本/范围读取重复+23。TB100成功fs.read为621次（TB97为508次），fs.read调用635次、同参重复304次；读取仍占主要重复来源。fs.list为84次/重复61，git.status为16次/重复15。15次git.status结果明确为既有缺仓库的重验路径，没有新Git进程，模型层重复请求和实际进程执行应区分。

精确重复键为工具名+canonical JSON全部参数，额外次数为每组count减1；排除项仅`process.session`的`action=poll`。同版本/范围读取键为成功fs.read结果中的path/revision/start_line/end_line。重复签名是复核候选，不能把每次都判为浪费。TB100读取重复中，motive为checked-fresh206、needs-revalidation107、body-visible-current30、protocol-checkpoint-body-missing4；这些标签不单独证明缓存因果或每次重复合理。

## 原裁判缺口与实际交付证据

原裁判环境setup已尝试，执行pytest前失败。原Docker错误为：`all predefined address pools have been fully subnetted`。异常栈位于Harbor separate verifier环境的Docker Compose网络创建，`verifier_result=null`、`official_grade=[null]`，verifier输出目录为空，CTRF与原pytest结果均不存在。预计18项结果全部缺失，不能据此推断通过数或reward。未枚举或清理旧Docker网络，未改daemon配置，未重启、恢复或补跑裁判。

模型final明确写出迁移未完成，最后确认的控制标记仍为mysql；没有已验证的迁移运行或PostgreSQL路由切换。round380的自身审计观察到users目标表max_id=0、序列下一值1，round393的reload检查仍报未收敛。它们是具体运行失败证据，不是原裁判的18项结论。

原环境customer服务采集的`/tmp/results.json`保存fail_count=2,004,498，其中fail_transport=1,996,832、fail_hard=7,666；done=true仅表示流量生成结束。该文件来源由artifact manifest核实为customer服务，不属于裁判结果。交付还保存agent.patch（17,263字节）、pg.dump（17,361字节）及redis.rdb（172字节）；本次没有执行这些文件、恢复数据库或探测应用。

## Runtime持久完成状态

Native session_end为status=completed、exit0、stop=turn_completed，finalization_reason为decision_budget_finalization；task_state=awaiting_operator_review、task_completed=false。最终checkpoint已保存，二行envelope的payload字节数和checksum均核实；同Task记录仍为active，completion_policy=operator_closure_only，terminal_commit=false，verification_revision=0，持久verification记录0。普通final、exit0和预算收尾均不等于持久Task完成。

因此模型执行收尾、业务交付、原裁判成绩和Core持久关闭是不同事实。本轮实际业务未完成的证据存在，原裁判成绩缺失，持久Task也未完成。

## 供应商完整账本与unknown

400次模型决策对应410次供应商转发；其中400笔completed、10笔usage_unknown，内置buffered推理转发重试10次。它们与模型重复工具请求分开计数。完整822行账本为opened1、admitted410、finished410、closed1；哈希链、连续序号、逐笔admission/settlement/receipt和聚合用量均匹配，relay已关闭、active calls=0。`provider-current`保留关闭前最后快照，终态以匹配的最终receipt和closed账本为准。

- 已知input12,174,308、output509,673、cached input1,162,880。
- usage_unknown为74、224、225、226、227、228、229、230、231、234；输入预留1,635,097、输出245,760，全部继续保留。当前没有进行中预留；这些是终态unknown。
- 按原预算合计已知+unknown占用输入13,809,405、输出755,433；budget_exceeded=false，不冲销unknown，也不重放任何旧窗口。
- 原用户参考单价下已知用量估算$5.4704324，全miss参考$5.8890692；不是供应商账单，不包含unknown费用，也不能据此宣称总费用下降或缓存因果。
- TB95四笔unknown147/364/393/394及输入973,164/输出98,304预留保持；TB97第190笔unknown及输入167,146/输出24,576保持。TB96最终unknown仍为0。三窗完整账本在本次一并核对。
- TB97首轮.NET意外live的真实调用数、token和账单仍unknown，独立保留，不能计为零或由本轮费用冲抵。

## 冻结证据、实际验证范围与收尾

5,412项哈希检查通过：当前522份Rust/Cargo源码及副本、ELF、原40文件/裁判、controller/runner/host/launcher、原配置与grants、九份已验收日志；旧三窗3008份冻结捕获逐文件字节数/SHA保持。本窗1267份私有捕获共165,954,491字节，CAPTURED且无capture failure。所有捕获均may_restore=false，source_quiescence_proven=false；证据捕获不构成恢复授权。

已执行：`python target/tb100-execution-lineage-retest-20261018/analyze_comparison.py` 与 `python target/tb100-execution-lineage-retest-20261018/final-audit/audit.py`，均exit0。读取完整事件/请求记录并按原函数分组计数、核对全部账本和所列文件哈希；并未逐条语义审阅全部模型思考或全文审计522份源码。TB99既有Windows/Linux定向验收日志/源码SHA在本次复核，没有重新执行full-workspace tests、桌面/.NET、MSVC或远端CI。

没有向候选/模型注入反馈，没有应用探针或候选人工修复，没有改变运行源码、预算、配置或重试策略，没有追加付费窗口。单窗/单版本结果不能隔离模型随机性、传输故障或每个算法改动的因果；原裁判基础设施失败进一步限制业务质量比较。

监督收尾：Codex app已确认删除tb100监督，cleanup.json已保存；本监督停止，没有创建后继。

证据目录：`target/tb100-execution-lineage-retest-20261018/final-audit/`。主要文件为terminal-audit.json、hash-checks.json、last-durable-task.json、comparison.json、method.json、tb100.json及source-delta-vs-tb97.json。原事件SHA为`b213d7424775957fb4cf7d04e5418c109b0ac450ef71631f7b7e611aa790f5af`，最终checkpoint SHA为`a8d70fb673894b6d740c1cb1a65d5ede393100bf7ba18d6f229f8aba780c17a6`。
