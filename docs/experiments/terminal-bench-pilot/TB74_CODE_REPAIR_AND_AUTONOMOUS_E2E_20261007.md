# TB74：全仓库审查问题修复与一次新付费原题测试

用户在 2026-10-07 授权先修复本轮审查问题，再在当前任务跑一次付费 benchmark。选定沿用原 `live-database-cutover` 题包、`gpt-6-luna` / Responses / max 和原完整预算窗，使用新构建、新数据库、进程、Runtime 与 Harbor trial。原 TB73 及更早系列的成绩、未知预约和保留资源保持独立。

12 项审查问题修复已完成生产接线和本轮必要回归。新身份 `tb74-autonomous-e2e-code-repair-20261007` 已准备、冻结，并于 2026-10-07 17:29:30 Asia/Shanghai 由独立 Windows Task / Linux unit 启动一次。首条 typed Task 事实已核实，已进入真实供应商推理；原评分尚未知。

## 修复范围

| 审查项 | 实现 |
|---|---|
| R01 | checkpoint 列表增加显式 completeness，恢复根收集器使用该状态；未知保留根禁止物理删除。回归执行真实 reconcile 后恢复旧正文。 |
| R02 | 工具目录描述保留在 user 数据消息并以 JSON 字符串转义；用类型化消息名称接线 Mock transport，防止把目录数据当成最新用户请求。 |
| R03 | 首发、等待响应头和错误正文读取都接入取消；取消后的已发送请求仍按既有未知用量/晚到结算处理。 |
| R04 | 先为 Pinned/PromptRequired 预留预算，再安排可选前景；同 ID 的正文跨区块去重，并保持可选前景的 transient 语义。 |
| R05 | stdout/stderr 并发持续排空，只限制保留尾部；进程结束后应用有限排空等待，未确认排空不能判自检通过；Unix kill 的负进程组参数用 `--` 分隔。 |
| R06 | 历史打开错误传播；NotFound 还需确认 trace 父目录正常，不能把权限、共享锁或损坏目录当空历史。 |
| R07 | Retry-After 从与分类相同的 failure_source 提取，保留用量封套。 |
| R08 | 隐藏命令使用共享 CommandChild 资源监督。Windows 在首条指令前入 Job；Linux 用 WNOWAIT 保留 group leader 身份；退出后先收尾进程组/Job，再有限等待排空。 |
| R09 | 预算 fixture 纳入真实 discovery 使用量字段，保留预算不变量；目录布局断言改为 user 角色，顺序和工具集合检查仍保留。 |
| S01 | checkpoint 在读入期间限制字节数，无法无限读取后才拒绝。 |
| S02 | seal 在发布 locator 前同步文件数据/rename 后文件元数据及支持平台的目录，并持久化新目录项；同步失败注入必须对调用方可见。未进行掉电实验。 |
| S03 | 当前 run 内取最新完成记录后停止，不让祖先 run 覆盖已找到的新记录。 |

保持 RuntimeActor / Core / TaskAnchor / Checkpoint / OperatorClosureOnly 及原 grants/effect 权威；未修原题候选、注入题解或原裁判反馈。

## 已保留的真实失败与验证

`target/full-code-repair-20261007/` 保存原工作树字节备份、实际命令、日志及退出码。新回归曾真实复现角色升级、前景挤掉 Pinned、历史错误被吞、Retry-After 丢失、取消仍发请求及后代持管道越过限时。恢复场景 fixture 的初始字段/状态错误和严格 Clippy 的排版问题也保留，没有将它们计作产品失败或通过证据。

Linux 第一次新构建缓存使 D 盘空间耗尽，链接/后续检查失败；第一轮 Windows 全套输出也在实例用例中截断，exit 101，均不计通过。核对绝对路径后仅移除了本轮自己生成、可再生成的 Linux 编译缓存，约 9 GB；第二轮目标位于 `/home/ye_luo/.cache/context-agent-tb74-20261007/target`。旧实验、容器、卷和冻结文件未清理。后续验证必须单独记录。

## 单次付费窗

原完整上限：400 模型决策、460 本地转发、16,000,000 input（含预约）、3,276,800 output（含预约）、28,800 秒。原 10 grants / 5 collect，maintenance 0；合格纯推理未知重试最多 8、同 body 链 2，完整缓冲/串行/store=false/background=false/无 previous_response_id，记录与账本落盘后许可。未知效果、报告超限、账本损坏、身份/冻结漂移应围栏，不扩预算或自动启动后继付费身份。

测试前冻结修复后的源码、ELF、原题 40 文件和 7 controller；正常运行仅只读监督 typed events、真实 SSE、ledger 与 process.session。原 verifier 在 agent 退出后独立评分。最终核实际 reward/18 CTRF、退出、同 Task checkpoint/journal/private capture、预约与保留 Docker 清单；普通 final/exit 0 不等于持久 Task 完成或原题通过。最终报告保存后暂停本次监督。

## 本轮验证结果与限制

Windows 113 个独立 Rust 测试/文档目标去重为 3,286 通过、0 失败、11 忽略。整套第二轮曾有 TUI 的 3 项 demo 调用失败；修复目录消息来源识别后，TUI/Compose 全目标重跑通过，聚合使用重跑目标替换原结果，不重复加计。客户端原全套 138 通过/1 失败，原因相同；新构建 agent-host 后 HostChain 5 项通过，桌面构建通过。两边 workspace/all-targets 严格 Clippy、fmt、diff 与 CI shard 一致性检查均通过；Python scripts/tests 349 项（16 skip）通过，v3/v4 未改动并沿用本轮审查的 40/31 项通过证据。

Linux 8 个受影响 crate 共 48 个测试/文档目标，去重 2251 通过、0 失败、3 忽略。独立宿主早期返回 SIGKILL/9 的中断日志保留；显式分隔 Unix kill 负进程组参数后越过该边界，仍不能从这一个对照宣称完整因果证明。R5 完整检查的 agent-eval 两项失败分别是新编译目录下 mock_host 未定位、已有 NVM Node 未进入 PATH；使用实际 fixture 路径和已有 Node v22.22.1 后两项串行通过，agent-eval 整包 229 通过/1 忽略/0 失败。仅称本地受影响 Linux 验证通过，不冒称托管完整 CI。

最终 Debian12 ELF `2bee963658aa12a41d1ee33c6671bc6b031e52e0b22fc1c111fe5dd9d2e1be46` 构建、原任务镜像 ABI --help 检查通过。新冻结清单 513 Cargo/Rust 文件（含新增 CommandChild 和更完整纳入的 4 个 seed Cargo.lock），plan `6497ddf35795ef779baf72182175eb47ba123b5906efbd815fed0204d651084c`。实际 benchmark reward、18 CTRF 与模型长程质量仍未得到。

## 用户授权的磁盘回收

精确验证绝对路径和无活动编译后，删除 `target/debug/incremental`：列举字节 25,761,208,058，删除前后可用空间增加 22,752,030,720 字节；再删除本轮 TB74 Debian12 incremental，增加 1,553,125,376 字节。另有早期约 9 GB 的本轮 Linux 失败构建缓存已回收并迁到 ext4。不同时间点的空闲容量受并行写入影响，不将目录逻辑字节量当作实际释放量。旧付费环境、容器/卷、数据库、取证、未提交代码和冻结程序未删除；TB73 plan/manifest/ELF/receipt 与 TB74 ELF 删除前后哈希相同。原始记录：`target/full-code-repair-20261007/disk-cleanup*.json`。

## 独立单次运行

Windows Task：`ContextAgent-E2E-e0aed662ec5dc4773f1dfed0`；Linux unit：`context-agent-e2e-e0aed662ec5dc4773f1dfed0.service`。原 Harbor trial 已创建为 `live-database-cutover__72vmkcz`。Host admission/started 和 systemd 接受回执已存在；它们不证明 Runtime 回应或 Task 完成，首条 typed focus_changed 为 seq 3 / timestamp_ms 1791365406542，真实 TaskId `8dc189d4-e569-49de-bfe8-9544c007d81e`，Runtime RunId `33970121-e23b-4342-93c6-93c3c6ee6e1a` 单独记录。首读 6 model_started / 5 model_used / 5 tool_started / 5 tool_finished，下一推理 active=1；在飞 finished=null 的 unknown 为暂态。最终 Task snapshot 暂记 unknown。只读监督脚本为 `target/tb74-admission-20261007/read_supervision.py`，仅写独立派生文档；最终核验和暂停监督仍待原终态。

2 分钟只读监督 `tb74` 已 ACTIVE，回读确认任务身份和中文提示完整；旧 tb70/tb71/tb72/tb72-coding/tb73 均 PAUSED。监督只在重大推进/异常/停滞/完成时通知，保存最终原评分/账本/取证/真实 Docker 保留报告后暂停；不会自动开后继付费窗。

## agent 比较自测完成（原 seq4104 / 4109）

原性能命令 seq4109 / time1791376114430 退出0、pipes_drained=true：九条路由各用同一个HTTP连接采样100次，脚本标作PG/MySQL；PG p95范围1.73–17.39ms，products/{id}/reviews为3.28ms、MySQL2.86ms。命令记录了状态但未打印状态计数，因此这些时延数字本身不证明所有请求成功，也不替代原题负载/冷启动/18CTRF验收。此前超时和三次迁移失败保留。

原内容比较 seq4104 退出0，九条路由状态相同、六条body相同；products/15004、search/reviews?q=48f43739及analytics/fulfillment-queue-stats的body不同。比较发生在切换后持续运行阶段，不能把两个后端各自的当前数据当作同步切换点oracle，原因及完整数据正确性仍待原裁判。错误响应检查seq4114返回两端相同404/422/400。

agent另以seq4083/4085启动69988ab4…，仅在新子进程环境移除MYSQL_*后于8082启动uvicorn；原poll为running、exit=null、输出0。它是agent自主检查服务，尚不足以证明原题完整fresh-start/无MySQL依赖要求。Root只读原事件，无HTTP probe、反馈、改动或资源操作。

## context.inspect 参数错误复发（原 seq4393 / 4397）

原agent两次调用context.manage inspect均缺item_id：首次scope=Task，第二次scope=Turn并加limit20，参数不同但同一缺字段原因；两次ok=false/invalid_request。这是工具参数校验错误，不是Core审批拒绝、RecoveryRequired或Task终态，也不是供应商推理重试。Runtime随后继续原工具/模型推进，Root只读原事件、无补参数或失败反馈。已单次通知并去重。

## 新鲜启动自测未执行请求（原 seq5123）

agent原seq5121在新Python子进程中移除MYSQL_*环境变量后导入FastAPI TestClient，seq5123/time1791377552928因httpx缺失退出1、pipes_drained=true；import位于healthz和analytics请求前，因此这两个请求未执行。这是自测客户端依赖阻断，不能当作服务启动/业务失败或通过，更不是原18CTRF结果。此前8082服务running自测回执及全部历史失败保留。Root只读原输出并单次通知，无安装依赖、应用probe、补候选或反馈；Runtime继续。

原seq5148的/proc枚举命令另因括号未闭合SyntaxError退出1，枚举未执行；不能据此把进程视为空、停止或cleanup完成。

## context item_id 长度错误复发（原 seq5775 / 5836）

agent将同一64字符item_id传给context.manage inspect（seq5775/time1791378470779）和fetch（seq5836/time1791378510237，另含reason），两次均invalid_request/invalid length found64。操作/完整参数不同，不是相同body推理重试；也与此前缺item_id的四次错误不同。该拒绝是工具标识参数校验，不升级为Core审批、真实Task身份漂移、RecoveryRequired或原裁判失败。Runtime继续原模型/工具推进，Root只读原事件、单次通知去重，不补ID、不传失败反馈或介入候选。

## artifact引用协议错误复发（原 seq5908 / 5912）

agent两次artifact.read reference均为context://run/...、引用ID不同；原seq5908/time1791378585799和seq5912/time1791378585809均invalid_request，回执要求artifact://。这两次完整参数不同，不是相同body供应商推理重试；保留工具引用接口校验，不当作Core审批、Task身份漂移或RecoveryRequired。Root单次通知去重，只读原回执，不补引用/私读Context存储/反馈或改变权限。seq5946 migrate_archive缺失为旧同类事项，父目录事实保留，不创建缺失目录。

## Core capability op枚举拒绝（原 seq7918 / 7922 / 7926）

三次capability.manage调用均op=fetch、item_id各不相同，被Core kernel的schema profile校验拒绝：原7918/time1791381193786、7922/time1791381193794、7926/time1791381193801。metadata明确schema_mismatch/executed=false，允许枚举为inspect/load/unload/read_skill；原生产拒绝字符串与crates/agent-core/src/kernel/mod.rs:1864–1870一致，调用校验1119–1134位于审批/effect执行之前。无需因工具名猜授权；这三次未执行，不增加实际工具副作用或变成Task终态。

原Runtime回执附结构化enum repair_shape仅为提示，不扩权限。三次完整参数不同，非相同body供应商推理重试。已单次通知Core拒绝围栏及复发；Root不修参数/反馈/修改schema、grants、预算或候选。Runtime随后继续模型与原会话poll，保留未知预约、源码/ELF/原题/controller冻结。


## 最终独立核验：原题业务验收失败，证据及资源保留

原 reward **0**。原独立 verifier 的 18 项 CTRF 实际执行：**17 通过、1 失败、0 跳过**；Stage A 客户流量已运行的检查通过、请求安全检查失败；Stage B 的 16 项数据库/路由/原始规模性能/analytics/search/collation 检查均通过。唯一失败为 `test_stage_a_no_failed_requests`，不能把普通工具错误或未执行的自测计入 CTRF 失败数。

Stage A 原客户 counters 合计 **6,564,039** 次 write/read/readback 尝试，**1504** 次 hard/non-transport 失败（允许0）、**223,532** 次 transport 失败。原规则的 transport 预算为 `attempts // 10000`，此窗为 **656**；该测试先因 hard 失败而结束，transport 超额是同一测试的额外事实，不虚构第二项失败。保存的失败样本只有200条，原断言的 hard 示例为[]，无法从有限样本给全部1504次 hard 失败分类或定根因。

原 Stage B verifier measured p95（ms）：POST users6.0/products6.3/orders8.7/reviews5.9；PATCH products5.9；GET users/id2.4、products/id2.7、users46.4、users/id/orders2.7、products/id/reviews2.7、analytics2.3、search/reviews2.7。原延迟预算测试通过，不能用 agent 的不同自测样本替代原成绩。这个结果没有冲销旧 TB73 reward0/16通过2失败或其他冻结证据。

### 停因、Task与自主跨度

真实 TaskId `8dc189d4-e569-49de-bfe8-9544c007d81e`；Runtime RunId `33970121-e23b-4342-93c6-93c3c6ee6e1a`、Harbor/Host标识不作为Task真相。首focus seq3/time1791365406542 至最终 typed `turn_completed` seq10337/time1791384781219为 **5小时22分54.677秒**，400模型开始/400用量回执，1451工具开始/1451结束，401供应商转发含一次获准纯推理重试，maintenance0。400回合时观察到final pack；原session_end仍明确停因 `approval_denied`、Native **exit3**、`round_budget=false`，不能改写成预算超限或任务完成。

原headless end观察到 `awaiting_operator_review` / `task_completed=false` / `runtime_actor_closed=false` / `checkpoint_saved=false` / `event_drain_complete=true`；无取消请求，ACK为空。Harbor异常 `NonZeroAgentExitCodeError`，原Harbor/Host/Windows收尾exit0，Windows Task Scheduler已Ready/LastTaskResult0。Linux临时unit在WSL重新只读查询时LoadState=not-found，不把默认inactive状态当原退出证明。**普通final、turn_completed及host exit0都不证明持久Task完成；完整最终Task snapshot记 unknown。** 不冒称Runtime cleanup/ACK/join。

observer记录126工具失败、477次相同参数重复、23候选write attempts。直接typed mutation-tool calls为25（另含2次edit.replace），其中19个成功工具回执；它们不是19个不同文件，也不是23次成功写入。自修保留：缺path拒绝1007→修正参数成功写1021；三次迁移子进程exit1→第四次session721d1a07…在原2828 exit0。后续历史session重poll的新输出0不增加迁移/失败次数。最后api/db.py patch10199为agent自己修改，用于观察PG mode后dispose MySQL engine，Root未提供候选或反馈。

agent的原final明确“迁移未验证/任务不应算完成”。它把自己用MySQL连接包装启动的比较服务7bbdbab5…当作仍在运行的迁移会话，原第四次迁移退出0的事实始终保留；post-cutover继续写入的PG与已停止更新的MySQL当前count/body差异不是同步切换点oracle。缺httpx的TestClient自测没有执行端点请求，其余fresh-start自测及原verifier事实单独保留。Root没有向agent注入这些更正、原裁判反馈或题解。

### 账本、未知预约与参考费用

原provider receipt为final、relay_closed=true、active_after_close0；原ledger **804** 个有效帧、401准入、400有usage结算、closed=true、ledger_error=null。**input 14,766,372 / cached input 875,520 / output 738,103**。只有156为已结束usage_unknown，**142549 input / 24576 output预约不释放**；157同body重试成功并不补全156费用。许可1/8、同body chain1/2；原 failed metadata + durable retry evidence + terminal ledger313 后再准入157 ledger314，完整缓冲/零交付/串行纯function/storefalse/bgfalse默认/无previous_response_id边界及冻结保留。无在飞残留、无non-retryable unknown或预算/report超限。

按用户给定input0.40/M、cache0.04/M、output2.00/M，对**已知用量**算得 **US$7.0675676**，只为参考，非Plus invoice；CPAH内部retry统计不完整，156及旧TB72 **945217/196608**未知预约均保持，费用不能称完整。决策400/转发401/input含预约14908921/output含预约762679均在原400/460/16M/3276800窗口内，未扩预算或创建收费后继。

### 同Task取证、冻结与实际资源

私有capture **CAPTURED / 977文件 / 70,118,834 bytes**，全部manifest大小/SHA256逐项验证，source_verified=true。**may_restore=false / source_quiescence_proven=false**仍保持。Native command-exit marker return3/drains_complete=true/errors[]，实际stdout/stderr prefix+tail合计1874 bytes，低于总1MiB；冻结wrapper确认child.wait→drain threads join→files fsync→marker fsync及directory fsync顺序。此证明不替代RuntimeActor关闭或恢复许可。

24个version4 checkpoint封套都验证了header+payload length/SHA256，current_task_id和run_metadata分别为同一真实Task和同一Run。最新封套 `checkpoint-1791384532029-d497247f-a21a-40d9-bf58-8e26091a908c.json`覆盖event seq10217，早于最终回合，terminal_commit=false。authority operations4383帧、process-effects856帧、workspace-effects38帧、broker-reservations57帧全部checksums/连续seq/完整newline通过；remote-effects0。对应journals的Task/Run绑定已核，无Root恢复或journal重写。

最终再次核全部冻结：513 Cargo/Rust/source manifest SHA `bd5e9ad51c187dda5afdffd8a3f0260f60dad237809bc75e968c43b72a97a6ed`；plan SHA `6497ddf35795ef779baf72182175eb47ba123b5906efbd815fed0204d651084c`；ELF SHA `2bee963658aa12a41d1ee33c6671bc6b031e52e0b22fc1c111fe5dd9d2e1be46`；原题40文件/controller7/grants均无漂移。原数据、成绩、hash及日志没有被覆盖。

实际docker ps/inspect/volume ls/network ls证明本窗**5停止容器、3挂载数据卷、1project网络**存在，restart_policy=no；old baseline的10容器、19卷及旧paid project网络无缺失。总盘点15容器/23卷/6网络。独立verifier容器目前0；另有1个22:54:25新增anonymous卷，归属未完全证明，保留不删。SDK main/sidecar stop及collect是原预冻结收尾流程，不能说运行服务仍存活；容器/卷/网络与取证实物均保留，Root没有执行清理、stop/start container、强杀或恢复。一次只读WSL分发名查询错误及checkpoint envelope解析/观察器脚本错误已纠正，未修改runner或收费身份，不计benchmark失败。

### 离线修复与监督收口

先前12项源码修复及本地证据仍成立：Windows113目标3286通过/0失败/11忽略，Linux8受影响crate48目标2251通过/0失败/3忽略，双平台严格Clippy；初始失败、计时失败、磁盘不足与中断日志保留。这不是托管全CI或本次业务验收通过。编译缓存回收已完成，paid环境/数据/取证及旧资源无进一步清理。

原证据：[run-result](../../../target/tb74-autonomous-e2e-code-repair-20261007/run-result.json)、[provider receipt](../../../target/tb74-autonomous-e2e-code-repair-20261007/provider-receipt.json)、[原CTRF](../../../target/tb74-autonomous-e2e-code-repair-20261007/jobs/tb74-autonomous-e2e-code-repair-20261007/live-database-cutover__72vmkcz/verifier/ctrf.json)。独立派生核验：[final audit](TB74_FINAL_AUDIT_20261007.json)、[checkpoint/journal audit](TB74_CHECKPOINT_ENVELOPE_AUDIT_20261007.json)、[实际Docker保留](TB74_DOCKER_RETENTION_20261007.json)。最终报告已保存，已通过Codex automation工具暂停TB74并读回automation.toml确认PAUSED；原prompt/rrule/target thread保持，旧tb70/tb71/tb72/tb72-coding/tb73均PAUSED，不开后继收费/成功循环。

监督暂停核验：2026-10-07 23:17（Asia/Shanghai），tb74及旧五监控均PAUSED。
