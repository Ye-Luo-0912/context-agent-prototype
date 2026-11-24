# TB72 保存候选后的独立续做段

## 最终结果：正式评分失败，原任务尚未全面完成

本段 r3 已全部退出并完成结算取证。原 Harbor reward 为 **0**，18 条原 CTRF 中 **17 通过、1 失败**，没有 skipped/pending；唯一失败是 `test_stage_a_no_failed_requests`。客户流量共 3,462,108 次请求，传输失败 157,550 次，超过 99.99% 可用性规则允许的 346 次；hard failure 为 0。Stage B 的全部 16 条检查通过，但完整零停机要求失败，不能称本次测评通过。此结果与原 TB72 的 13/18、reward0 分开记录，不构成同环境 A/B 因果证明。

停止来源是 `decision_budget_finalization`：本段使用 158 次逻辑决策后进入最后收尾。Native 普通 final/`turn_completed` 正常退出0，`round_budget=false`，并不取消这个预算收尾原因。158 次 model_started/used、162 次本地转发（含4次额外重试）全部结束，原 SDK/Harbor/宿主 exit0，Windows任务 Ready/LastTaskResult0，Linux unit inactive/dead/MainPID0。真实自主 typed 跨度为 **2小时49分56.268秒**，Harbor agent_execution 为 10208.556975秒；没有重启或追加付费身份。

真实 Runtime Task 为 `9b5f9694-7597-4eb6-942c-c2ad71c8c1d9`。末 session_end 与 checkpoint 均显示 `awaiting_operator_review` / `task_completed=false`；checkpoint Task仍active、completed空、`terminal_commit=false`，沿用 OperatorClosureOnly。末条 final 承认持续流量切换、完整 MySQL 基线一致性/p95 对照与真正新容器启动仍未验证，且没有成功完成切换顺序修改及 graceful worker reload。计划勾选或普通 final 都没有被当成持久完成。

## 重试机制的真实结果与费用边界

两条上游过载链分别为 **97→98→99** 与 **114→115→116**：先遇到 HTTP200 SSE `server_is_overloaded` /缺 response.completed，再遇到 HTTP503；failed metadata、retry evidence 和 terminal ledger 持久化后重试。Native 实际记录 5秒、55秒退避，两条均以 `Recovered`（3次尝试、2次重试）结束，随后继续执行。失败响应的 forwarded_response_bytes 为0，没有重放已交付工具效果。同body链上限2和本段6额外上限保持；实际用了4次额外重试。账本326帧关闭、162尝试均终结，无损坏、并发准入、非获准unknown或报告超限。

本段158次报告用量：input **5,586,617**（cached **128,000**）、output **463,290**；已知用户参考费用 **USD3.11514680**。97/98/114/115四条终态获准未知成本仍预约 **567,530 input / 98,304 output**，未清账。加上原 TB72 和错误准备r2，全部本系列已知参考费用 **USD7.47698648**，未知预约合计 **945,217 input / 196,608 output**。参考单价 input0.40/M、cache0.04/M、output2.00/M；这不是Plus invoice，CPAH内部重试也不被本地转发统计完全覆盖，实际总费用不完整。旧 TB64/65/66/67/TB69、旧鹈鹕及 TB68/TB70/TB71证据均未改写。

## 取证、源码与环境保留限制

40条原任务源、7条冻结controller、508项Cargo/Rust映射、plan `23beea…`、ELF `b870e3…`、原9文件恢复manifest `15435b…` 与 SDK初始上传回执全部匹配；原5 collect保持。303个私有文件共22,228,518bytes，inventory/大小/SHA全部匹配；Native stdout/stderr前尾计2462bytes，低于原1MiB流捕获界，command-exit确认child exit与drains_complete。11个checkpoint保存，末payload 2,027,082bytes/checksum `8cc0b66b…` 校验正确；Core journal `3c3eea94-e69b-4a20-bcc2-c87ab4e5c4d9` 1480帧、process 422帧（211 spawned/211 exited）、workspace16帧（8 prepared/8 committed）和broker24帧（8 reserved/dispatched/acknowledged）逐帧checksum/连续seq均正确，身份与末checkpoint一致。`CAPTURED` 仍为 `may_restore=false/source_quiescence_proven=false`，没有被转换成恢复授权或全应用清理证明。

**环境保留预期没有实现，我此前把 environment.delete=false 当成保留容器的判断有误。** 已查本机实际 Harbor0.23 `DockerEnvironment.stop`：未设置 keep_containers 时，delete=false仍执行 `docker compose down`，移除容器和网络；只有不带 `--volumes`。两个宿主用户的 default Docker清单均没有本段容器/网络，原现场不可原样续接。仍有4个新匿名卷（3个在14:55:28创建，1个在17:46:46创建），标签不能证明角色/归属；没有挂载、恢复、删除或冒用它们，也没有执行Root清理。具体清单保存在[保留资源核验](TB72_CANDIDATE_CONTINUATION_20261005_RETENTION.json)。此监督没有修改生产保留代码，未来保留流程必须核实SDK的 keep_containers 行为并验实际资源，不能再只凭delete=false承诺。

为保留最终代码证据，已从冻结初始9文件和原8次Core已提交 edit.patch，在独立副本中确定性还原字节；逐次before/after SHA、最终9个checkpoint正文digest及5个原 collected Git新blob全部匹配。导出位于 `target/tb72-continuation-admission-20261005/final-agent-source-evidence/manifest.json`。没有运行应用、修改原候选、补写题解或把离线副本当agent新成绩；该副本不恢复进程/数据库/Task。原 collected API patch、PG dump、Redis RDB、客户结果及原grade全部保留。

工具发现局部额度曾两次拒绝查询：每用户回合最多8次搜索，seq3268/3269在dispatch前拒绝，解释489个tool_finished相对487个tool_started；所有已start工具都有终态。36个工具失败和86个重复args签名保留为轨迹事实；重复签名只是候选，未一概计作浪费，未因GC/外置/必要重验证或模型维护压缩calls0杜撰优化缺陷。

最终JSON包含18条CTRF、每个provider尝试及许可/未知预约、账本/journal/checkpoint/capture和资源保留核验。监督在最终报告保存后暂停；原tb70/tb71/tb72-coding保持PAUSED，不自动下一付费段。以下内容是准备与监督期间的历史记录，当前状态以本节和[最终JSON](TB72_CANDIDATE_CONTINUATION_20261005.json)为准。

2026-10-05，用户要求从断点继续。只读核验发现原TB72运行环境已被Harbor收尾删除，实时MySQL/binlog和完整workspace不在保存产物中；17个完整Runtime checkpoint与私有取证不能还原该现场。现存Docker容器/卷全部属于更早实验，没有冒用旧资源。用户明确选择“从保存的候选代码重建环境续做”，因此采用新环境、新Runtime Task的独立后续段；原Task/成绩/unknown保留，未把CAPTURED提升为Core恢复授权。

恢复原agent写出的9个文件：API7个文件从原collected patch恢复；migrate.py由原seq4626/4814完整同版本读取合并，22948bytes/SHA d3bb2ef60ddbead98f6bf5a1b5d2f9f737d1aab6dc06dff93f6d3ccd42a40328；entrypoint.sh原seq4855完整读取，494bytes/SHA d0ae8e8af7869e76f0d7a1602ee1fef978b4bdc906357ff94bb2ea56dfd92854。没有补写代码或把裁判失败反馈送给agent。数据库从原镜像/种子重建，未混入旧PG dump或旧binlog位置；原题40源/5collect和独立裁判保持。

## 中间错误与真实费用

r1仅准备失败，直接CLI缺package import path，未准入/供应商0，部分准备与invalidated记录保留。

r2确实启动新Task47cbedaf-8f79-4711-bb63-a73cd4c74473，6次转发、3次报告用量，4个逻辑model_started和12次只读工具。第4转发过载，自动重试2次，但后两次网关503要求Retry-After60/59秒，旧relay未转发，Native过早用尽链2后保存checkpoint/exit1。新增235593 input/73728 output未知预约保留，未清账。

另发现我方候选恢复准备错误：Git在仓库的ignored子目录中返回0但跳过patch，API5个修改文件仍为基线；r2不能算有效候选续做成绩。修复采用仓库外的临时目录、no-index/core.autocrlf=false/core.eol=lf应用原补丁；5个文件逐一核对原patch的new Git blob。原文件、r2记录未改写，所有已知/未知消耗扣入r3预算。

已补cooldown-aware机制：HTTP Retry-After数字/日期只从头提取、最大60秒，明确过载没有头时5秒退避；delay写入retry evidence和terminal ledger，durable后才发授权及等待头。Native已有60秒有界Retry-After调度，真实fake过载验证正常等待后同body重试成功。认证/额度/任意unknown、已交付或状态化效果仍不放行；未增加全局原额度或链2限制。

本片Windows64项续做/runner/adapter/inference检查全部通过，2项按原配置skip（62通过）；真实Native cooldown fake供应商0、exit0/checkpoint保存通过。新SDK提供的9文件在模型启动前逐文件验证bytes/SHA，未导入Runtime/Core/grants/裁判数据，未重启正在服务的原镜像进程。初次错误与修复过程均保留于准备目录，不把中间费用说成零。

## 当前r3实跑

唯一当前窗口 `tb72-autonomous-e2e-candidate-continuation-r3-20261005`，trial `live-database-cutover__yLxypej`。首typed focus_changed seq3/time1791183353954核Runtime TaskId **9b5f9694-7597-4eb6-942c-c2ad71c8c1d9**；不是旧98a6Task，也不以Harbor/宿主hash替代Task。Windows TaskScheduler `ContextAgent-E2E-0cf32d022123301c6801e8e7`，Linux unit `context-agent-e2e-0cf32d022123301c6801e8e7.service`，restart=no。

| 当前冻结项 | 值 |
| --- | --- |
| 模型/API | gpt-6-luna Responses max |
| 剩余决策/转发 | 158 / 216 |
| 剩余input/output，含预约 | 7095910 / 2664979 |
| agent执行上限 | 14293秒，无minimum/成功循环；旧两段已执行时间均扣除 |
| 额外重试/同body链 | 6 / 2，完整缓冲/纯function/串行/durable许可 |
| 时限 | idle1500 / absolute1800 / Native1860，未延长 |
| 默认system/模型维护压缩 | 741 UTF-8 bytes / calls0，Context/GC不冻结 |
| plan SHA | 23beea365d3ae5a2a7252476d9be3a2e76efbb56522ab6a63c9f5c448cfaff7d |
| ELF SHA | b870e30df3d7d7a4efbe4dc1ca2dd5c944ab7d3ee8ad12d5cbb7bbf31e4cbe24 |
| 恢复manifest SHA | 15435b0581d544b65938618f24d1f46d8a1b9767a7feb357f0c537027d5c08b1 |

原TB72未知142094/24576，r2新增235593/73728继续留存，合计377687 input/98304 output未知；并已从总额度扣除。原窗口13/18/reward0不改，r2不算有效候选质量续做。当前r3未评分，普通final/host exit0不能当持久完成或正式通过。

新ELF使用缓存Debian12 builder locked/offline/network-none构建，508Cargo/Rust输入冻结前后匹配，原ELF未覆盖；原镜像help/ABI与真实Harbor config通过。当前初始只读观察13准入/12报告/1在飞、13model_started/12used、32工具配对，SSE有活动，ledger无错误、无budget/non-retryable围栏，尚无session_end或grade。以[派生JSON](TB72_CANDIDATE_CONTINUATION_20261005.json)新快照为准，不把active>0的unknown暂态当terminal unknown。

automation `tb72` 每2分钟只读监督，旧tb72-coding/tb70/tb71保持PAUSED。记录独立typed/账本/SSE/model/tool/进程推进及退出；5分钟无业务响应或停止路径超界按原围栏通知。运行中不改源/候选/预算，不Root application probe或指导；结束核原grade、同Task/checkpoint/journal/private capture、每尝试许可/未知费用及冻结完整性。**此段environment.delete=false，保留现场供继续，不自动清理容器/卷或新开付费身份。** 费用使用用户参考非Plus invoice，unknown不说完整费用。

## Read-only milestone at 2026-10-05 15:06 CST

Original typed records identify seq299 as `python3 migrate.py`; seq385 at 15:04:25.893 CST reports that same process session exited with code 0 after snapshot and binlog replay output. The agent subsequently started an API process at seq397 and continued model/tool activity. Snapshot 1791184013299 has 24 admissions, 23 reported settlements, 1 active inference, 50 paired tools and recent real SSE activity. No terminal grade, native exit or host exit is available. This child exit does not establish benchmark pass or durable Task completion.

## Real overload retry observed at 2026-10-05 16:37 CST

Attempts 97 and 98 for the same request body failed with a recognized `server_is_overloaded` SSE error (HTTP 200 without response.completed) and HTTP 503 `internal_server_error`. Retry evidence and terminal ledger report durable authorization. Native retry.jsonl records 5000 ms and 55000 ms cooldowns; admission intervals after the preceding terminal ledger timestamps were 5019 ms and 55018 ms. Attempt 99, same-body chain index 2, has HTTP 200 and real SSE activity and is still in flight at snapshot 1791189470270. The configured retry boundary remains buffered pure function inference; no prior tool effect was replayed.

The two terminal unknown attempts retain 284756 input / 49152 output reservations. The active third attempt separately reserves 142378 / 24576. This is evidence that the new cooldown mechanism executes in the paid run; it does not yet establish retry success, complete billing or benchmark pass. No ledger error, non-retryable unknown or frozen input drift was observed.

## Retry recovery verified at 2026-10-05 16:39 CST

Attempt 99 completed at 16:39:00.673 CST with response.completed and reported 36459 input / 4731 output tokens. Terminal ledger sequence 199 is valid, SHA aa2b7afccb6f313816c1320f99b7a0c4998c3e77008b2818b4c3329944768210. Native retry stage call_seq96 records Recovered with 3 attempts / 2 transport retries. Runtime seq2211 accepted the usage and later seq2225 started the next logical model call, local forward 100. This verifies real cooldown-aware retry recovery and continued execution. The 284756 / 49152 unknown reservations for attempts 97/98 remain held; recovery does not establish complete fees or benchmark pass. No final grade or host/native exit is available.

## Second overload chain recovered at 2026-10-05 17:00 CST

Attempts 114/115 again failed with the recognized overload SSE error and HTTP 503, and durably qualified for buffered pure-inference retry. Native call_seq111 records 5000/55000 ms delays and Recovered (3 attempts, 2 transport retries). Actual admission delays were 5016/55020 ms. Attempt 116 completed at 17:00:54.859 CST with response.completed, reported 39945 input / 641 output and valid terminal ledger sequence 233, SHA 36429f2a98fb1d27b146b786e8c9a07eaf8f01f3a68f0291a7cd39f217da6140. Subsequent model_started seq2641/local forward 117 confirms execution continued.

This adds 282774 input / 49152 output unknown reservations. The continuation now retains 567530 / 98304 from attempts 97/98/114/115, separately from any in-flight reservation and all earlier-window costs. Extra retries used are 4 of this continuation limit 6. Original evidence, budget and timeout bounds remain intact; fees remain incomplete and there is still no final grade.

## Local discovery admission limit observed at 2026-10-05 17:31 CST

Original events seq3268/3269 at 17:30:16.123/124 CST reject two capability.manage discovery searches with per-turn query budget exhausted. The frozen production contract allows 8 discovery searches per user turn (agent-contracts/src/discovery.rs:28); RuntimeActor admission refuses before dispatch (agent-runtime/src/actor/tools.rs:288-299). Therefore two ToolFinished outputs have no ToolStarted, explaining aggregate counts 434 finished / 432 started; no started tool remains pending. This does not establish Core authorization rejection or provider budget overrun. Provider budget_exceeded remains false; model round 141/local forward 145 is in flight with real SSE activity. Root retained the local limit and recorded the notification baseline; it did not change source, grants or budgets. Task and grade remain unfinished/unknown.
