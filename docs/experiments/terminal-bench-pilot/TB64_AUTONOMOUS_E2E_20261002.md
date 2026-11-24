# TB64 原题自主端到端测试：准备、执行与最终结果

**2026-10-02 10:16:51（上海）r4 已结束，原裁判17/18，reward0，本轮未通过。** 判定为 `NOT_ACCEPTED_OFFICIAL_LATENCY_FAILURE_AND_PROVIDER_USAGE_UNKNOWN`。唯一正式失败是 `test_stage_b_latency_budgets`：`GET /analytics/fulfillment-queue-stats` p95 **238.7ms**，超过原裁判 **20ms** 上限。用户要求的原完整题包、客户负载、原分离裁判和全程自主流程已实际执行；17项断言通过不等于benchmark通过，不能将断言比例当任务成功率。以下“正在运行/未启动”段落均为历史时点。

本次最终核验仅读取冻结事件、回执、原裁判输出、输入摘要和Docker对象状态，未修改agent/应用/题包/裁判、未调用新的应用探针、未重放请求或开新付费窗。分支/HEAD保持 `main / 50bccd2086bb7a6cce6adb7638635bb74440f027`，共享未提交改动保留。

| 最终事实 | 核验结果 |
| --- | --- |
| 单个Runtime任务 | `6f2c7337-66b6-4d4f-979c-6109f2140dad`，无恢复或身份漂移 |
| agent实际跨度 | 08:01:49–10:14:29，2小时12分40.481秒 |
| Harbor整体跨度 | 08:01:04–10:16:51，2小时15分46.707秒，进程exit0 |
| Runtime终态 | `failed / provider_transport / exit1`，`task_completed=false` |
| 原正式评分 | 17 passed / 1 failed，reward0；Harbor `NonZeroAgentExitCodeError` |
| 上游账本 | 88尝试，87条完成并结算，第88条`usage_unknown` |
| 已知用量 | input4,133,500，cached4,608，output345,580；不包含未知请求实际用量 |
| 保留预约 | input233,249/output8,192，仅为保护性预约，不能当实际消耗 |
| 围栏 | `budget_unknown=true, non_retryable_unknown=true`，活动调用0，总预算未超限，无自动408重试 |
| 最终持久保存 | `checkpoint_saved=false, checkpoint_artifact=null`；17个`checkpoint_durable`事件不能替代最终导出/恢复证明 |
| 原客户记录 | 写398,497次（398,492成功、5次允许4xx）、读1,992,477次、readback326,979次，失败计数0 |
| 原输入保持 | 40文件、frozen controller、grant、runner、ELF和admission plan摘要全部匹配 |
| 清理 | 本窗环境/裁判容器及网络均无残留，launcher96556已结束/exit0；旧`brhdwre`资源保留 |

第88次请求在`response.completed`之前结束，Runtime原文为`stream disconnected before completion: stream closed before response.completed`；从派发到failure约169.912秒，回执没有usage或已完成终态。已观察131,890响应bytes，最大行6,860bytes，未记录2MiB行上限/8MiB总响应上限异常，也没有旧r3的`ActiveCallAtClose`标记。这些证据只定位到终态/用量未取得，不能证明更深原因是供应商、代理或接收边界。原unknown及预约保持，不做清账、恢复或自动重试。

原裁判的流量、无失败请求、表/数量、抽样内容、外键、PostgreSQL路由、分析/搜索/排序语义检查通过；正式延迟断言失败。仅据原输出确认上述17项，不扩大为全数据等价或所有并发/故障场景证明。本次没有运行新SQL执行计划或性能探针，队列查询具体瓶颈尚未归因；代码优化应由后续agent工作完成，不能以人工改题补齐本分数。

执行/Context发现：

1. **有实际自主实现与自检。** 共163次工具启动/结束，修改API五个正式收集文件（config/db/main/models/requirements），并在任务容器自行编写/执行迁移和启动独立API自检。遇到5次工具失败仍在同一task继续，其中均为`process_exit`/`invalid_request`；最终没有Core拒绝或恢复围栏。迁移进程exit0和agent自检不能替代原裁判20ms性能结果。
2. **重复以进程轮询为主。** 相同工具名/完整参数额外出现28次：`process.session`18、`process.run`6、`fs.read`3、`fs.list`1。最长相同session poll参数组出现11次，有多次0新行，也有后续真实输出/exit0。相同参数不是无效重复的充分条件，源码变更后验证、等待进程与丢失证据需分开；目前不能将28次全部归于Context丢失。高频完整模型请求等待进程的input成本是可优化方向。
3. **模型压缩关闭，协议历史仍整理。** 模型维护压缩input/output0；第88轮`turn_checkpoint.compacted_exchanges=49, receipt_count=6`，协议正文缓存有恢复，最后`restored_protocol_tokens=184`。这是回合协议历史与正文恢复事实，不能称模型压缩器运行，也不是Core持久checkpoint证明。
4. **Context预算发生可选排除。** `context_prepared`88、`context_maintained`107、`context_degraded`21；已逐条核对，required miss总数0，optional miss为`budget_excluded`。最终162 items、38 active/91 cooling/33 archived、resident286,224bytes；GC evicted/externalized/reactivated/storage_deleted均0。文件重读计数为first7、previously_selected37、selected_descriptor1、resident_unselected2，没有warm/stored重读；不能仅由重读次数证明遗忘。
5. **输入估算与真实报告不一致。** 上游input峰值64,308；第39轮本地估算55,754、上游60,758（约+9%，超过本地57,344输入预算）。最后估算turn frame49,630、historical Context3,236，而active heap约18,898不能当实际发送量。逐轮配对保存在JSON；本轮不能证明声明65,536是供应商实际硬窗口或本地计数准确。
6. **单请求输出参数不是已验证硬限。** 请求参数8,192，但14条已结算usage超过该值，最高17,954，主要包含reasoning。总已知output仍低于3,276,800，`budget_exceeded=false`不代表单请求限制已满足。仅保存观察，运行中未改额度。relay默认API价格等价字段不作为Plus实际账单或费用收益。

后续优先方向仅为建议，未执行新代码/窗口：先补流EOF终态/usage诊断与异常结束后的持久状态保留；按最终wire/实际usage校准输入和输出准入，区分参数与硬限；让agent采用可等待的进程观察减少空轮询，并自行完成真实规模、冷启动和各接口p95验证。原任务“长期自主可靠执行”尚未验收。

最终证据和SHA256见[机器核验记录](TB64_AUTONOMOUS_E2E_20261002.json)的`final_audit`。原事件/回执/grade/patch/客户记录/PGdump/Redis快照均保持，完整读取结构化结果与相关事件；仅读取patch文件头路径，未完整审查应用实现，未执行新供应商诊断、恢复或性能复测。文档结构检查不替代行为验证或全仓CI。最终报告已保存，本次监督已通过应用工具暂停（PAUSED），避免空轮询。

**2026-10-02 08:00:46（上海）r4 已启动并进入自主执行，正式成绩未出。** 当前身份 `tb64-autonomous-e2e-dynamic-400-20261002-r4`，Runtime TaskId `6f2c7337-66b6-4d4f-979c-6109f2140dad`，launcher PID 96556。最新保存快照为10次上游尝试/9次结算/1次在飞，input92,123/output7,257，`budget_unknown=false`、无预算超限/relay拒绝；数据仅属快照时点。模型已自行读文件和执行命令，原题、候选、预算及裁判运行中保持冻结；原分离裁判尚未评分。持续只读监督每10分钟检查、有实质变化才通知。机器记录现在保留初始准备、r2/r3完成事件和r4实时快照，以下“尚未启动”段落是原准备时点。

本次续跑完成实际 Harbor 0.23.0 的 JobConfig/原 TaskConfig 验证、锁定镜像 ID 与 ELF ABI、原五个 collect hook 和本地模型路由预检。r2 的原构建失败来自全局 Docker 引用已卸载的 `docker-credential-desktop.exe`，agent未执行、供应商0、无grade；使用本任务独立 `DOCKER_CONFIG`（空公开镜像auths）修复启动，不改全局凭证。r3成功启动原完整环境并取得原裁判 **reward0**，但被新监督接线干扰而结束，不能用于归因自主解题能力。

r3 干扰根因明确：运行期每10秒调用 `save_receipt()`，该最终导出接口会调用 `_mark_unsettled_calls_locked()`，把在飞请求标记 `ActiveCallAtClose` 并冻结新受理。第一条实际随后返回 `response.completed`，已记录 input2,328/output252、预约0；第二次模型派发在本地被HTTP423拒绝，未产生第二条上游尝试。原 `budget_unknown/non_retryable_unknown=true` 和 reward0 保留，不清账、不恢复旧TaskId。原任务只完成四次能力加载，其中 `fs.list/fs.read/edit.patch` 已在实际schema中且返回already_loaded，`process.run`为新加载；无业务读写、相同参数重复0。此样本不能评价长期Context丢失；最大SSE行10,915 bytes，非2MiB超限。r3本窗容器/网络已清理，旧八天前无关容器保留。

修复发生在r3结束后、r4启动前：新增纯 `save_snapshot()`，运行期改用此接口；`save_receipt()` 最终导出和 `close()` 的真正未结算围栏保持，新增 `receipt_mode/relay_closed/active_calls` 区分运行与终态，落盘使用原子替换。真实gated HTTP零模型调用反例在修复前因“observation froze an in-flight call”失败；修复后在飞快照不变更账本、后续请求可受理、已有unknown不被清除。Windows新入口9/9和relay32/32、WSL新入口9/9通过；原关闭时未结算回归继续通过，未跑全仓CI。r4在飞的实际快照已保持 `active_calls=1,budget_unknown=false`，多次后续请求正常结算。不是放宽unknown、移除预算或自动重放旧副作用。

r4 plan SHA256 `be0f587fca98bc99c5d872c8f0e8284a05e82b6932a8477ebe827eb70884e517`；新controller/runner/grant摘要与有效期见机器记录。源40文件、ELF、agent提示、权限范围、Context配置和400/460/16M/3,276,800/8h上限保持。新协议修订为 `TB64_AUTONOMOUS_E2E_DYNAMIC_400_20261002_R3`；编号r4指运行身份。没有应用探针、失败回送、人工候选、恢复旧任务或四小时成功重复循环。relay默认API等价价格字段不能当Plus实际账单。

2026-10-02，状态 **NOT_STARTED_ENVIRONMENT_BLOCKED**。用户要求去掉外部探针、完全端到端、仅观察上下文和执行过程；已实现新入口、完成定向检查并实际尝试 WSL 启动。WSL 在启动 Ubuntu 前返回 `Wsl/Service/E_ACCESSDENIED`。本轮 Harbor 未启动，供应商调用 **0**，没有正式成绩。已有授权有效，无须为日常推进重新询问；当前限制来自此会话的受限执行环境。

机器记录：[TB64_AUTONOMOUS_E2E_20261002.json](TB64_AUTONOMOUS_E2E_20261002.json)。仓库分支 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`；共享工作树已有大量未提交改动，本次未暂存、提交、重置或清理。

## 本轮范围

- 新身份 `tb64-autonomous-e2e-dynamic-400-20261002-r2`，新任务、空状态目录，不恢复此前 TaskId/checkpoint，不安装人工修复候选。
- 原始 `live-database-cutover` 完整题包，commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`，task tree `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`。40 个文件全部核对 Git blob SHA1 和 SHA256；原始 instruction/task.toml 保持字节一致，未归一化或降低负载。
- 原客户负载、数据库规模、资源要求与原 separate verifier/五个 collect hook 保持。正式评分仅在 agent 退出后由 Harbor 执行，结果不回送模型。
- 普通 `ContextAgentTerminalBench` 入口，仅挂载只读 ELF 和 Core grant。新增 `autonomous_e2e` 提示只声明原题、工具约束和权限，不含已知竞态、索引修复、queue 优化、旧失败或检查器指导。
- agent 自己决定文件读取、实现、自测和修复；模型自行调用测试工具属于任务执行。没有 operator 的 `probe.py`/`read-probe`、应用检查、分段续跑、反馈教练或阶段推进。
- 单次最多 400 决策、460 次上游尝试、16M input、3,276,800 output，每请求最多 8,192 output，65,536 context window；原题 agent 时限 28,800 秒。无最低运行时长循环，agent 自然结束后进入原裁判。
- 继续现有 Dynamic baseline：模型维护调用和 token 额度均为 0。实际 Context 选择、维护、GC、外置/召回以事件为准；不能由本轮推断模型压缩器的效果。
- 写 grant 为 `api/`、`migrate_archive/`、`entrypoint.sh`、`migrate.py`、`_verify.py` 五个 scope，每次 content 上限 524,288 bytes；进程 grant 为 `python3`、`pytest`、`ls`、`curl`、`env`，每个最多 1,600 runs。Python 是执行能力，权限边界不构成只读隔离。Core 继续拥有副作用、审批及恢复权威。
- 沿用已授权的本机 EasyCLI GPT-6 Luna/Responses/max；不读取或落盘账号密钥。保留 2 MiB 单行、8 MiB 总响应限制、unknown 冻结和零自动 408 重放。Plus 订阅额度与 API 标价不混同。

## 旁观接线

`scripts/terminal_bench_pilot/passive_observer.py` 仅增量读 Harbor 在 host 可见的 JSONL，输出宿主目录 `observation-current.json`：事件计数、typed TaskId、最新 Context 数值诊断、模型 input 峰值、工具失败、重复参数摘要及 session_end/checkpoint 事实。日志可能到收集阶段才可见，报告注明这一延迟。

重复参数通过工具名和参数的 hash 计数；不在派生文件保存命令/文件正文，且重复本身只标记审查候选，不能直接判定无效执行。半行不重复计数；异常行、超大行及日志重置报告证据缺口。观察写入错误不会关闭 relay 或中断在飞请求。

观察器没有 agent 控制端口，不发消息、不执行应用检查、不改变代码、预算、步骤或任务状态。RuntimeActor/TaskAnchor/ExecutionState/Checkpoint 和 Core 仍是任务及提交权威。Harbor 终止、Core 持久完成、请求结算和正式评分分别记录；普通 final 不等于 `task_completed=true`。

## 固定输入与启动

准备目录：`target/tb64-autonomous-e2e-dynamic-400-20261002-r2/`。第一次尚未启动的准备目录仍保留；r2 在补齐权限说明、被动统计和回归后重新准备，未覆盖旧候选。

- plan SHA256：`82bb1dabfb2d67e5239a4733bbbff14aca857d19ce34854639022de4f23b76c3`
- ELF SHA256：`b32107927cddb1f2dc347ac1e19215d7341973d4986daaa82d7fec4fcb9bc5ab`
- grant SHA256：`799944659c51529b50b93e3518f223d185f1afdb2002ab1a7986d62489b28dbc`
- 控制器和 launcher SHA256、grant 绝对到期时间及镜像 digest 见 plan/机器记录；运行前必须完整覆盖 8h 窗口，不静默续期。输入或 launcher 变更必须重新准备新身份。

已执行：

```powershell
python -B scripts/terminal_bench_pilot/run_autonomous_e2e.py --prepare
wsl.exe -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && exec /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_autonomous_e2e.py --execute --identity tb64-autonomous-e2e-dynamic-400-20261002-r2'
```

准备返回 `NOT_READY`：当前 Windows shell 没有 Docker CLI/Harbor，正式入口依赖既有 Linux Harbor/Docker。实际 WSL 启动返回 `4294967295` / `Wsl/Service/E_ACCESSDENIED`；`admission.json` 和 Harbor jobs 均不存在。WSL 服务拒绝发生在 Python、relay 和模型之前；原始尝试记录在准备目录 `launch-attempt.json`。

恢复能访问 WSL 的执行环境后，仍先检查原题、冻结控制器、二进制/grant 摘要、镜像 ID、ELF ABI 和实际 Harbor JobConfig；这些通过后才接入模型。过期准备只能保留并创建新身份。已 admitted 的身份拒绝重放，unknown 或不确定副作用不会清账或自动重启。原题源码/裁判不作人工修复。

## 验证与限制

实际执行的 Windows 定向检查合计 **73 passed / 1 skipped**：

| 命令（均为 `python -B -m unittest discover -s scripts/tests -p ...`） | 结果 |
| --- | --- |
| `test_terminal_bench_autonomous_e2e.py -v` | 8 passed |
| `test_terminal_bench_pilot.py -v` | 29 passed / 1 skipped（POSIX SIGINT 子进程环境） |
| `test_terminal_bench_outcome.py -v` | 4 passed |
| `test_terminal_bench_relay.py` | 32 passed |

新回归实际验证：原题字符串/特殊字符作为数据传递；没有旧检查器和修复提示；普通 agent/原裁判/两项只读 mount；原题漂移和外部候选注入拒绝；冻结控制器漂移、缺少 runtime 和重复 admission 在 relay 创建前拒绝；增量半行/重复参数/证据缺口/身份漂移记录；观察 IO 故障不提前关闭模拟在飞子进程。

源码读取范围：完整读取本次新增 launcher/观察器及新回归；适配器普通入口完整读取，其他既有诊断分支局部读取；原题 40 文件做字节/hash 检查，语义只读公开 instruction/task.toml 和必要环境定义，未读取 solution 实现或原裁判断言。下载的 Harbor 0.23.0 模型作结构核对；测试中的 JobConfig stub 不替代实际框架模型验证。

实际 Harbor 模型验证、Linux 镜像/ELF 启动、完整原负载自主运行和原分离裁判 **均未执行**。没有新 benchmark 成功率；此前 TB57 正式 `13/18, reward 0` 与 TB63 人工候选 `17/18, reward 0`、四小时公开缩减夹具的成绩分别保持。上述定向检查不替代全仓 CI，也不证明自主任务质量。`python -B scripts/doc_consistency.py` 已通过（13份入口文档的结构/链接/工具链检查），`git diff --check` 退出0；三份新增 Python 文件 `ast.parse` 通过。
