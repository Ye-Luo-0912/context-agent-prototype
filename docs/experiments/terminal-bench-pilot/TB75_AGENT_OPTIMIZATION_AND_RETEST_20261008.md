# TB75：执行反馈优化与一次独立原题复测

**2026-10-08 TB75 最终收尾审计完成，reward 0，tb75已确认PAUSED。** 原Task 3babed65-0881-4a5f-a365-416c262007dd自主跨度1h11m05.696s；37模型/39转发/109工具，最后seq882为provider_transport导致turn_failed，Native exit1；Windows/Host/Harbor exit0仅为包装层。独立无MySQL环境启动90s未健康，main.py生命周期仍调用create_mysql_engine，而候选db.py在MySQL配置缺失时拒绝；裁判启动门槛失败，18项pytest/CTRF未执行，不能填18失败。3次未知预约424599/73728保留，已知1115433 input/220776 output/cache0，仅参考USD0.8877252非Plus invoice、CPAH内部重试不完整。6封套和所有journal/checksum通过，最终同Task快照completed空/terminal_commit=false，Actor未宣称closed；private CAPTURED82文件4156831字节与源hash相同，may_restore/source_quiescence仍false。实核保留5停止容器/3挂载卷/1网络，另1新增匿名卷归属unknown保留，旧容器/卷/网络无缺失；全部514源/ELF/plan/40题/7controller/grants冻结无漂移。前36完成决策TB75重复4/失败15，TB74前缀重复0/失败6；新session/Context反馈未被调用，不声称降重复或提高成功率。已保存完整审计；不新开收费身份/预算/恢复或成功循环，原tb70/tb71/tb72/tb72-coding/tb73/tb74保持PAUSED。

**2026-10-08 05:33 TB75 因供应商传输故障停止，最终审计待收尾。** 原seq882/time1791408721281为turn_failed；37模型开始/用量、109工具开始/完成。尝试37为HTTP200流内request_timeout且缺terminal/usage，durable retry evidence及终态ledger后同body尝试38、39各HTTP503，chain2/2已用完；39有Retry-After60s但不扩重试许可。已知input1115433/output220776/cache0，未知预约424599/73728保留，费用不完整；旧未知不冲销。原session_end为provider_transport/exit1、checkpoint_saved=true、Task awaiting_operator_review/task_completed=false、runtime_actor_closed=false；Native return1/drains_complete。private状态CAPTURED82文件/4156831字节，仍may_restore=false/source_quiescence=false，完整封套及hash审计尚待完成。原grade、host退出及实际Docker保留待核，不冒称业务失败明细/通过或持久完成。Root只读记录并单次通知，无重启/恢复/换身份/候选或资源干预；tb75继续只读监督收尾，最终报告后暂停，不开后继收费。

**2026-10-08 05:08 TB75 依赖API探查同类失败反复，Runtime仍推进。** 原seq255/298/303/637/647/652为不同库属性或方法不存在的AttributeError、子进程exit1；完整参数不同，不冒称相同调用或供应商重试。不是Core拒绝、Task终态或正式成绩。当前28模型开始/27用量、81工具开始/完成、真实SSE继续，冻结及账本正常；Root仅记录并单次通知，无修参数/反馈/干预。

**2026-10-08 04:43 TB75 首次候选修改落地，尚无成绩。** 原seq358/time1791405792667为agent自主edit.patch成功，api/requirements.txt一处hunk；不等于依赖安装、迁移完成或业务通过。真实SSE仍推进，514源/原题/controller/ELF冻结无漂移，账本无损坏；Root只读，无反馈或干预。

**TB75 已真实启动，尚无正式成绩。** 首 typed focus_changed：2026-10-08T04:20:55.585000+08:00 / seq3，Runtime TaskId 3babed65-0881-4a5f-a365-416c262007dd，trial live-database-cutover__eUbv9yw。Windows TaskScheduler 和 Linux systemd 已准入，真实模型/SSE/工具事件正在推进；冻结核验无漂移。只读监督 tb75 ACTIVE，每2分钟读取真实事件并仅通知重大变化，最终报告后暂停，不开启后继收费。

用户已选定：根据 TB74 失败和执行日志落实通用优化、本地验证后进行一次新的付费原题测试，并清理不需要的可再生成缓存。旧成绩、未知费用预约、环境和冻结证据保持。

## 已实现的改进

- `process.session` 的 start/poll/stop 回执保留 Core 发出的起始调用、操作、参数摘要及 Task 标识，并提供可选的调用方意图标签。程序状态仍由真实子进程决定；标签不是验证或权限。回执区分新输出与保留的旧输出，避免把长期服务当作有限任务或把重复尾部当作进展。不回显环境变量或完整命令正文，不自动停止或重放进程。
- `context.manage` 缺失或无效 item_id 时返回 typed invalid_request，以及有界的下一步搜索参数。该回执不发出 EngineQuery 或 Context directive；下一步必须由模型显式调用。不会猜测 UUID，过长字段和续页信息不被截断为另一查询。原来的 op/字段校验与 Core 权限保持。
- `artifact.read` 收到 context:// 引用时，在读取前拒绝并建议通过公开 context.manage 接口显式取回该标识；不自行访问 Context 存储或转换成文件路径。

现有重复失败/读取窗口/验证来源反馈继续沿用。本片没有新增调度权威、隐藏裁判、自动完成或迁移业务专用提示。减少重复调用和业务成功率尚需本次真实质量窗验证。

## 本地验证

- 保存原始 RED：两个 Context 标识用例失败、两个真实进程会话的来源区分失败（1 个测试）。修复后通过。
- Windows tool-runtime 库回归：335 通过、0 失败、1 忽略；随后新引用协议用例 1 通过。真实 Actor 新用例及原读取窗口、schema 修正、recall 合计 6 通过。builtin conformance 5 通过。
- Linux tool-runtime：338 通过、0 失败、1 忽略；真实 Actor 新用例 1 通过。两个平台受影响模块严格 Clippy、格式检查和 diff 检查通过。
- 新 Debian 12 ELF 构建与原题镜像 ABI/help 通过；SHA-256 `f32d3b7a45ffac9b79187c87468c43e8c6dc3a8aa701cf826e4f5f168738dffe`。第一版辅助脚本在构建成功后出现 st_size TypeError，原日志保留；修正并重新构建/核验通过。

以上为定向本地验证，不是托管全 CI 或业务验收。

## 清理与基线保留

删除 74 个同一 Cargo 测试目标的旧构建代次及一个旧验证 incremental 缓存，保留 83 个最新测试程序、全部 agent_tui 代次、非测试程序和所有冻结 ELF。实际增加 D 盘空闲 `16,344,883,200` 字节；清理前后受保护文件哈希相同。

已在独立 baseline 中保存 513 个 Cargo/Rust 文件，全部与 TB74 source-frozen.json 匹配，并保存原 Windows 程序。原 Windows 113 目标/3286 通过/11 忽略、Linux 8 crate/48 目标/2251 通过/3 忽略及原失败日志继续保留。

记录位于 `target/tb75-postrun-optimization-20261008/`；没有清理旧付费容器、卷、网络或取证。

## 新质量窗边界

准备独立 `tb75-autonomous-e2e-optimization-20261008`：原 40 文件任务、原裁判与 7 controller，新进程/数据库/Runtime；不复用旧候选或恢复旧 Task，不将旧裁判反馈或人工题解注入被测代理。

沿用 gpt-6-luna / Responses max、869 字节 system、maintenance 0、400 决策/460 转发、16M input 含预约、3276800 output 含预约、原 8 小时及 10 grants/5 collect。合格纯推理重试及未知费用保留策略保持，不扩权或续预算。

准入、实际首个 typed TaskId 和运行状态须在真实启动后记录；本文件初稿不证明已经付费启动。运行后只读监督；普通 final、Host exit0 不代表持久完成或业务通过。结束核原 reward/CTRF、同 Task/checkpoint/journal/private capture、逐尝试预约和真实 Docker 保留情况，保存最终报告后停止该次监督，不开启后继收费循环。

## 原始结果与最终证据审计

本次独立原题测试正式 reward 为 **0**。本轮没有完成任务：供应商传输失败提前终止了 agent，随后独立裁判对已保存的候选进行冷启动，应用未能启动。两种失败分别记录，不能将供应商失败直接解释为代码所有要求失败，也不能把包装层退出 0 当作业务通过。

### 停止边界与真实 Task

- 原始 Runtime TaskId：`3babed65-0881-4a5f-a365-416c262007dd`；RunId `59512203-fcde-4173-a49e-110888cd0023` 仅为运行标识。
- 首 typed focus_changed seq3/time1791404455585，最后 typed turn_failed seq882/time1791408721281。自主跨度 **1h11m05.696s**。
- 37 model_started/model_used；36 次推理已知完成，第37次失败。39 次供应商转发；109 tool_started/tool_finished，无未配对工具。
- 原 session_end：`failed / provider_transport / exit1`，`approval_denied=false`、`round_budget=false`、`checkpoint_saved=true`、`event_drain_complete=true`、`runtime_actor_closed=false`、`task_completed=false`、`awaiting_operator_review`。cancellation_ack 为 no_active_turn，不表示 Actor join/cleanup 已完成。
- Native command-exit return1/drains_complete；Windows launcher exit0、Linux unit success/inactive/dead、host及Harbor exit0。它们只证明包装层收尾，不能替代 Task 完成。

### 原裁判实际执行

`result.json`、`reward.txt` 与 `run-result.json` 均给 reward0。独立 verifier 从2026-10-07T21:32:36.760138Z运行至21:34:40.011704Z。api.log 记录 `/app/api/main.py:29` 生命周期仍调用 `create_mysql_engine`，经 `/app/api/db.py:26` 到 `_mysql_url:16` 抛出 `RuntimeError: MySQL is only available during the explicit migration window`。候选只直接修改了 api/requirements.txt、api/config.py、api/db.py，启动生产接线尚未一起完成。

原 test.sh:122 的 agent_fail 在新无MySQL容器的 `/healthz` 90秒门槛失败时退出；pytest/CTRF驱动在126行，未到达。**18项测试未执行，无CTRF明细文件；通过/失败/忽略计数不虚构。** 因此本次不能比较 TB74 已执行的17通过/1失败，也不能把性能或数据一致性判为通过或具体失败。

### 供应商尝试、重试许可与费用

尝试1–36已知完成，已知 input **1,115,433**、output **220,776**、cached input **0**。尝试37：HTTP200真实SSE后 `error/request_timeout`，无terminal/usage，完整缓冲且forwarded_response_bytes=0。durable retry evidence在终态ledger seq75之前，之后同请求hash `40333ddd6c557e2cd26fca3821f63faec8520508ee7e09ef49115074999ee076` 准入38/seq76；38为HTTP503，durable evidence后终态seq77，才准入39/seq78。39再HTTP503并含Retry-After60s，终态seq79。额外许可2/8，同body链2/2已用完；不延长Native或请求期限，不自动再次发出。

三个未知尝试各保留 **141,533 input /24,576 output** 预约，合计 **424,599/73,728**；账本80条完整链校验通过，全部39有admitted和finished，最后closed，串行顺序有效；relay_closed=true、active0、non_retryable_unknown=true、budget_unknown=true，无预算超限或账本写失败。冻结relay入口严格检查stream、store=false、background=false默认、无previous_response_id、纯function工具；输出保持完整缓冲、失败许可须在durable终态后发出。HTTP503不是任意正文授权，第三次不再发许可。

按用户参考 input0.40/M、cache0.04/M、output2.00/M，**已知用量参考 USD0.8877252**。不是Plus invoice，不包含未知实际用量；CPAH内部重试统计不完整，不声称费用完整。旧TB74未知142549/24576与TB72未知945217/196608保留，不冲销。

### 执行质量和重复调用

| 同一统计口径 | TB74前36个完成决策 | TB75前36个完成决策及随后失败推理 | TB74完整窗 |
|---|---:|---:|---:|
| 工具调用 | 83 | 109 | 1451 |
| 重复完整参数 | 0 | 4 | 477 |
| 工具失败 | 6 | 15 | 126 |
| fs.read | 21 | 38 | 403 |
| process.session | 0 | 0 | 232 |
| context.manage | 0 | 0 | 216 |

TB75四次重复均为相同版本、body-visible-current读取：api/db.py两次，api/requirements.txt和entrypoint.sh各一次。15工具失败为4个路径不存在、11个process_exit；其中8个库属性不存在AttributeError、1个错误模块ImportError、1个PyMySQL InterfaceError、1个binlog解码OperationalError。RowsEvent._fetch_one_row在不同完整参数下重复失败（seq637/782）；不能把同类错误等同于相同参数或供应商重试。

三次直接候选修改均有成功回执：seq358 requirements一处hunk，seq401 config一处hunk，seq417 db.py写1887字节。没有成功迁移或端到端自验证事实。新process.session来源回执、Context参数修正和artifact引用反馈未被本次调用路径触发，不能据此宣称效果已验证。任务轨迹与供应商可用性不同，较短全窗总次数不证明降本或成功率提高；相同前缀的重复/失败也没有改善。

Context最终观察为110 resident items/214551bytes，search/inspect/fetch/admit使用计数均0；reread_previously_selected21、selected_descriptor3、resident_unselected4、first_read8，gc存储删除0。这些是诊断事实，不等于准确性或业务成功。

### Checkpoint、journal、私有取证与环境保留

CAPTURED共 **82文件/4,156,831字节**，全部复制文件的长度/hash/source_verified与原source一致，无manifest失败。6个v4 checkpoint封套的payload_bytes/SHA及同Task/Run身份匹配。最终headless保存封套 `checkpoint-1791408721360-e86950d4-ac4a-4a25-84c1-bd7c94e0c674.json` payload392347、SHA `2d37ef65d8b63c29b718fef5076385e98ee6c4601fe0bd47de9f438cc2cd1b23`，event_cover_seq883；TaskRecord status active、active为原Task、completed为空、OperatorClosureOnly、terminal_commit=false。完整最终checkpoint快照可得，但不是持久完成；不依据其可得性授予恢复。

journals完整行、逐帧序列/SHA通过：operations337、workspace-effects6、process-effects118、broker-reservations9、remote-effects0。Native输出前尾物理2066字节，低于总1MiB；冻结wrapper先child.wait、drain线程join、文件fsync，再command-exit marker。**这些不证明RuntimeActor已closed/join，也不证明source_quiescence**；CAPTURED仍may_restore=false/source_quiescence_proven=false。

实际Docker inspect证明本窗agent角色main/customer/redis/postgres-db/mysql-db共 **5个exited容器**、Redis/Postgres/MySQL **3挂载卷**、1网络 `live-database-cutover__eubv9yw__env_default` 保留。另1新增匿名卷未能证明归属，按要求保留。运行前旧15容器/23卷/6网络无缺失；最终20容器/27卷/7网络。独立verifier仍沿用SDK收尾，不把keep_containers配置冒称其环境保留。Root没有删除、停止、重启或执行应用probe。

514 Cargo/Rust源、rawmanifest、plan、ELF、原40题/7controller及grants全部冻结核验无漂移。原TB74 plan/source-manifest/ELF SHA重核相同。本片可再生成缓存清理仅发生在测试前，实际16344883200字节，原RED/Clippy初次失败/辅助TypeError及双平台定向验证保留，不能视为托管全CI。

### 后续建议的范围

本次授权的一次复测已经结束。后续可依据本次真实失败，优先改善通用的库API/版本证据获取与同类错误识别、基于真实启动结果的接受条件覆盖，保持现有Core/RuntimeActor/TaskAnchor边界，不猜函数、不自动重放或把计划当验证。供应商可用性单独排查；任何新收费身份、预算或恢复运行需新的明确授权。此处仅为建议，不产生自动实施或收费循环。

审计明细：[TB75_FINAL_AUDIT_20261008.json](TB75_FINAL_AUDIT_20261008.json)。原始收费证据保留在target/tb75-autonomous-e2e-optimization-20261008；derived helper不代写runner回执。
