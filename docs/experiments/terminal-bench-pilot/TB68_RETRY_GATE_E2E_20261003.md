# TB68 持久重试许可与正常错误恢复测评

2026-10-03，**R2_ENDED_REWARD_ZERO_COLLECTION_INTEGRITY_FAILED，原 reward 0，未通过**。本轮原完整自主测评已结束，400 次本地转发全部收到用量；Native 普通 final/exit 0，未报告持久任务关闭。原 reward 文件及 Harbor 汇总有效；损坏 CTRF 的未改 name/status 字段可辨认 17 passed、1 failed。SDK 将公开 AUTH 开关值 1 当秘密全局替换，损坏最终 JSON、checkpoint 和 WAL，最终恢复状态无法按原件验收。结束后已修后续接线并零供应商验证，未回写损坏原件、人工修题或改成绩。机器事实见[JSON报告](TB68_RETRY_GATE_E2E_20261003.json)及末节。以下实现、首窗和启动资料属于此前时点，不能替代最终结果。

## 故障、修复与边界

旧代码在真实短时连续HTTP200 SSE超过客户端deadline后仍保有旧在飞请求，却再转发第二条同body请求，Windows/WSL反例均provider_calls2≠1；不同body也重复受理、迟到用量未结算。这是TB67中第18条比第17条持久失败记录早10.393秒的实际边界缩时复现，不是只修改timeout数值。

新显式严格模式 `require_retry_authorization=True` 仅可信无凭证HTTP loopback Responses、function-only/store=false/background=false/无previous_response_id与持久记录配置可开启，默认旧接口不变。relay完整缓冲最多8MiB，原2MiB单行边界保持；输入shape不安全在转发前拒绝。相同lock中已有在飞call则423/request_in_flight，无新admission或供应商转发；成功先持久结算后交付，caller断开也继续收取迟到usage，delivery_failed不消除已知费用。任何输出不以半条function交付给Runtime。

合格暂时故障（408/5xx、明确rate_limit_exceeded、截止/连接失败、干净EOF缺终态或允许的显式stream error）在全响应未交付/无远端工具副作用边界内，先fsync失败元数据和terminal账本、保留未知预约，再返回503及精确 `X-Relay-Retry-Authorized: buffered_function_inference_v1`。格式/非法wire、认证/配额、unsafe shape或记录失败不会得到许可。Native显式 `OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION=1` 只认可实际配置URL返回的单个精确许可头和允许状态；本地send/read/idle/total失败不能自行授权重发，不凭provider正文猜许可或Auto fallback。普通provider默认正常408/临时429/5xx有界恢复，明确永久quota/account的结构429不重试；格式再生必须本次有完整usage，独立预算仍保持。模型/日志不是Core授权，工具失败交回同Task上下文，不自动重放潜在副作用。

新候选relay idle1500秒、absolute1800秒、Native外层total/idle1860秒，保持60秒交接余量；reqwest total和socket idle不再混称同一种时间。relay拥有socket wall-deadline watchdog，覆盖连续SSE、连续未完header和有界错误body读取。时限是按TB67约16.77tokens/s量级校准，非供应商吞吐保证，扩大时间不能替代许可/串行门，也不延长原28800秒总任务时限。

## 实现与已执行验证

- provider-openai与agent-compose生产strict flag、profile行为摘要、许可状态/头、unknown格式停点/known格式有界再生、永久/临时429区分；默认历史profile摘要保持。Native Windows provider180/compose48、all-targets Clippy warnings denied通过；Linux新构建provider180/compose48/真实Runtime schema反馈及GC保留1，共229通过。共享contracts没有改接口。
- 新 `test_terminal_bench_retry_gate.py` 10项Windows/WSL各通过：在飞门、caller RST迟到结算、function不交付、deadline、未知预约、retry journal与terminal WAL失败和4unsafe shape。`test_terminal_bench_retry_http.py` 6项Windows/WSL各通过，含5类408/5xx、明确rate-limit vsquota/auth、干净EOF、非法wire、不明确429形状、连续header absolute deadline。失败日志/账本fsync真实路径没有被mock成许可；只故障注入必要写失败及HTTP生命周期观察屏障。
- 原Python relay32、inference retry9、流终态7、ledger7、autonomous15、pilot29/1平台跳过、host3/2平台跳过定向通过。新整流已发现并修正content-length EOF后closed socket再arm，以及不明确429 JSON非object的异常处理；这些没有被计作真实模型失败。未执行全workspace CI。
- 新原Linux ELF `target-debian12-agent-retry-gate/x86_64-unknown-linux-gnu/debug/agent-tui`，280,491,712bytes，SHA `266ae53142420249144c9ae0578470241d80071b4dbd594e4fe85af8a9a24146`；缓存Rust1.97、无网络`--locked --offline`构建，485Cargo/Rust源摘要前后相同，原task镜像中无网络 `--help`/ELF检查通过。旧adc437…与70fc66…两ELF保持。
- 实际新ELF→生产strict relay→本地假provider桥接PASS：首次允许stream error持久记录后，Native同body第2次成功，fakeUpstreamCalls2、Nativeexit0/checkpoint保存/task仍open，known5input/2output、未知预约10346/128保持，relay额外许可计数1。没有工具执行或供应商调用；证明接线恢复，不代表真任务质量。

原题40文件、七controller、新10条同权限grant、公开缓存原镜像/只读overlay和真实Harbor0.23.0 JobConfig验证通过。prepare plan SHA `bec0379408fe0ac5b540df4fe5c35a4bd29089082c78705696140e92df48ae62`，grant SHA `af17146aa55c0ccb7238ddb372daf83521a9cf01154df8b1fa7fb8baea64647a`。strict env已在Harbor allowlist实际放行，execute不能更换已冻结binary/预算/协议/控制器。

读取覆盖：Native provider/retry/compose相关生产路径与直接回归完整/局部核对，relay准入/SSE/结算/失败许可/关闭完整读取，独立严格分支与测试静态审查；原缓存环境hook和宿主沿前次已执行验证。没有全仓完整审查声明。诊断参考openai-api-troubleshooting技能的暂时性/认证/额度区分，没有创建/轮换key或因技能再索取既有授权。

## 单次完整原题边界与监督

身份 `tb68-autonomous-e2e-retry-gate-400-20261003`，仍是一次原完整任务，无人工候选/外部probe/失败反馈/旧Task恢复/最低时长或成功循环。上限400决策、460本地HTTP转发、16M已报告input加预约、3,276,800output加预约、原agent28800秒。请求output16384、本地已报告output24576/total65536是后置受理边界，不能追溯阻止已发生生成。合格额外纯推理重试全窗8、同body链2；Native正常transport3/format1总4仍受relay资格及总本地forward/预约上限共同约束。

账户沿既有Plus路径，参考USD input0.40/M/cache0.04/M/output2.00/M仅本地参考，非Plus invoice。CPAH内部request-retry3未改，local-forward计数不覆盖所有内部供应商尝试。旧TB67第17未知94353/24576及所有旧窗账保持；真正unknown/非retryable、账本失败、Core拒绝、RecoveryRequired、身份漂移或预算停止报告并围栏，不打断在飞请求、清账或自动后继收费窗。

准备及零供应商验证之后才受理；运行期冻结原题/源码/候选/配置/grants/预算，只读snapshot/账本/typed事件，不调用save_receipt或替runner写current/final。首个typed TaskId是唯一Runtime身份；普通final/host或Harborexit0不是持久完成或正式评分。结束后核原reward/断言、实际自主跨度/重复/Context/自修、所有预约和checkpoint及本窗精准清理，最终报告后停止定时监督。该启动时点尚无正式grade；最终结果见末节。

## 首窗启动故障与精确修复

首窗02:42受理、trial `live-database-cutover__3opECe2`，Native在产生RuntimeTaskId/JSONL/供应商请求前报 `OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION: must be 0 or 1`。receipt干净关闭、用量/预约/生成0，原Harbor reward0属于未改API/fresh启动失败，不是重试功能实跑成绩。初始归因未将它当推理失败；最终查明不是bool转换，而是Harbor `AgentConfig.env` serializer按AUTHORIZATION名字判作敏感数据，默认dump写`****`进可执行job JSON，CLI重新读取字面星号。

首窗结束后最小修复 `executable_config_json()`：仍采用SDK正常脱敏序列化，只重建该已知非秘密、固定public policy bit='1'，不全局取消env脱敏，不unredact任何凭证/任意变量。真实Harbor默认redacted→可执行JSON→JobConfig读取回归证明literal1，其他synthetic secret仍红化；Windowsautonomous16通过/1SDK平台跳过、WSL17/17通过。Native三Rust/新ELF没有为这次脚本接线重编译或改动，旧计划/回执保持。随后新 `tb68-autonomous-e2e-retry-gate-400-20261003-r2`重新固定来源和同预算再受理，不复用旧受理身份或任何未知副作用。

真实SDK Job派生Trial及AgentFactory resolve_env_vars完整内存链亦确认runtime值1；保存用job/trial artifact仍红化为****不影响live配置，后续不能凭显示字面再判开关失效。

## R2实际启动（历史时点）

r2于上海02:58:31启动，首次typed Runtime TaskId `0ed21d56-588d-4823-82a8-09637d2cc59d`，外层trial `live-database-cutover__f6ygHRX`不是Runtime身份。plan SHA `336ccb827a7c337df2dce417995da1500d2d487a4384e93c3223072d3fc953ab`，grant SHA `a68963fd750be4f4909697021484bc3659879c52b02a02bbc0d01d9ca1781a35`，ELF266ae…保持；源码/config/预算已冻结。Windows任务 `ContextAgent-E2E-9da0e2d12e4b9678907139b8`与systemd同hash service实际托管，Native已成功启动，strict host标志true/absolute1800。

早期只读快照7次转发均已结算、input90,432/output8,271、unknown false、账本失败false，agent自行读取和运行命令、无身份漂移。一个resource_path execution_obligation源于migrate_archive缺路径，不是Core审批拒绝；旁观没有注入修复。后续数字以机器最新快照/终态为准，该启动时点没有原grade。

既有监督tb68已更新到r2并验证ACTIVE/10分钟，仅实质变化通知，运行中不调整程序/期限/候选/授权、不应用probe、不打断在飞、不自动重放旧任务。最终原score/详细断言、真实自修/Context/重复、全部尝试与未知预约、同TaskId/checkpoint及本窗资源清理尚待收取。

## R2 最终结果与边界

Native 跨度为 **6 小时 36 分 51.243 秒**；运行期原始观察确认同一 Runtime TaskId `0ed21d56-588d-4823-82a8-09637d2cc59d`。普通 assistant_message/turn_completed/session_end 报告 exit 0、task_completed=false、awaiting_operator_review，不能据此关闭持久任务或宣布 benchmark 通过。末端数字来自下述受限内存派生读取，最终权威文件完整性不通过。

| 独立事实 | 结果 |
|---|---|
| 原 reward.txt / Harbor job 汇总 | 两处均为 **0** |
| CTRF | 原件 JSON 损坏；未改 name/status 字符串可辨认 18 项，17 passed / 1 failed |
| 唯一可辨认失败 | `test_stage_a_no_failed_requests` |
| 详细断言值 | 字符串转义也损坏，没有反推或伪作完整结构报告 |
| Harbor / 宿主退出 | Harbor 0；Host / Windows waiter 1 |
| run-result.json | 残留 running / grade null；是收取 JSONDecodeError 中断后的旧状态，实际已结束 |
| Root 介入 | 0 外部应用探针、0 提示或失败反馈；无人工候选、旧恢复或后继收费窗 |

原题 Stage A 零失败请求未满足。其他命令 exit 0 不证明同一数据库认证检查恢复；17 个可辨认 passed 状态也不等于完整验收。

## 独立账本与费用边界

未损坏的 final receipt 与 append-only 账本一致：**400 unique admissions / 400 completed，802 条连续 hash-chain**（opened + 400 admitted + 400 finished + closed）。relay closed、active 0、未知预约 input/output 0/0；unknown、non_retryable_unknown、ledger/retry-record 写失败及已报告预算超限均 false。额外合格重试使用 0、retry journal 0；本窗没有真实触发该分支，其恢复行为证据仍是此前真实 Native→本地假服务和有界回归。

已报告 input **14,853,333**，其中 cached **542,720**；output **873,493**。用户给定参考价计算 **USD 7.49294**，全 miss 参考 7.6883192；不是 Plus invoice，不覆盖 CPAH 内部所有尝试，不作供应商降本因果证明。

结束后、修改未来代码之前，plan/两份 admission、ELF、7 controller、原 40 文件、overlay、runner/host/launcher/grants 均匹配。原 400/460/16M/3,276,800/28800 秒、额外 8/同链 2、旧未知保持；没有清账、重放、最低时长或成功重复循环。

## 收取损坏与可读证据

Harbor 0.23.0 `trial.py::_scrub_jobs_dir` 从敏感名称 env 收值，对整个 trial 文本目录做 literal replacement。公开 `OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION=1` 被判为秘密，数字 1 全局变为 [REDACTED]。另有一个真实敏感值，所以没有全局反替换 marker。

最终 events 9359 行中 9358 行不能按原 JSON 解析；trial result 有 413 个 marker，CTRF 有 143 个。30 份 checkpoint 原件均失败：17 个 header JSON 非法，13 个 format/length/digest 不匹配。Core WAL 3539 行、process WAL 1033 行均不可解析。最终原件 `checkpoint-1790991359344-3a17dd8c-e07a-475f-be41-d21ba0a5e2bc.json` 为 5,809,631 bytes，SHA `32f72dd852e26a00018b33265f958ddf6e1066eb4c3359846408b4f6fa8bf14e`。**没有恢复、改写或用损坏原件重放**；容器已结束，没有可取未脱敏副本。

运行期 checkpoint 13、16、19、22 曾在 scrub 前逐次核验长度、payload SHA、sequence、TaskId；只证明各时点，不能外推最终 30 份或最终 ack debts 为零。最终 observer 的 redacted TaskId/identity_drift=true、多出的 session_end 是文本重写伪象，不是实际身份漂移证据。

统计读取先确认其他秘密值不可能出现于 JSON 无引号数字语法，然后**仅在内存修数字 token 的公开 1 marker**；字符串 marker 全部保持 tainted，没有回填身份、正文或权威状态。以下聚合为 DERIVED，非完整原始轨迹。CTRF 的字符串转义仍不能完整解析，reward 0 由未损坏文件独立支持。

## 执行、重复与 Context

受限派生统计：400 model started/used，1164 real tool_started / 1169 finished，差额是 5 个未执行 discovery guard，未见重复 finished call_id。失败 150：invalid_request64、process_exit37、path_not_found18、timeout12、schema_mismatch9、no_exact_match4、discovery.query_budget5、其他1。安全异常类有 SyntaxError9、OperationalError11、ModuleNotFoundError4；没有同一认证检查明确恢复的证据。

成功写入 21（19 changed patch + 2 fs.write），涉及 migrate/main/db/config/requirements/models/entrypoint。反向读范围后成功分块、patch 失败后改变候选、TaskAnchor 失败后接受 revision1→2→3，证明有实际自纠正；计划勾选或不对应的 exit0 不能证明验证完成。

运行期未脱敏审查确证：api/db.py1–155（seq2650/2784/2872/3637/4150/4479）、api/main.py1–75（3624/4169）、entrypoint.sh（1994/4045）的参数、revision、返回 SHA 均相同。旁观保留 201 repeated argument 派生计数；重复可为验证、召回或无效探索，不能单凭计数归因 Context 丢失。已知非 repo 和超过 400 行读取确有复发，是后续反馈/决策优化样本。

required miss/omitted0，optional4643全为 budget_excluded，模型维护 input/output0。resident 峰值 2,862,248 bytes；回合结束 GC evicted1132/externalized64/storage_deleted0/IO_errors0，末 resident46,909、pending812项/1,979,345 bytes。工作集退出、可逆外置和删除仍分开；先前 GC0 和这些阶段计数均不证明 GC 缺陷或降本，过度压缩根因没有被证明。

## 结束后的 collector 生产修复

只在本窗退出、账本关闭后修改未来接线；旧 controller、原题/裁判、ELF、损坏 JSON/WAL/checkpoint 与成绩不改写：

- 公开位走 `strict_retry_gate=True` bool kwarg。SDK env/extra_env 无 AUTH=1，宿主同名 env 不透传，旧 AUTH extra_env 拒绝；只向实际命令 env 注入 Native flag1，真正凭证仍按 SDK 脱敏。
- `private_runtime_evidence_dir` 保存 job/trial scrub 树外的新证据目录：2048文件/4096条目/16层/64MiB单文件/256MiB总量；拒绝 symlink/junction/重叠/jobs内/现有目录。原字节、大小/SHA/fsync/源变更检查，失败保留部分与明确 manifest。复制不证明全部效果静止，不是新任务真相，不授予恢复权限。
- 收取异常明确 `ended_with_collection_error`，不再新留下 running 假象，不从损坏 JSON 猜 grade 或改原件。

[adapter](../../../scripts/terminal_bench_pilot/harbor_agent.py)、[runner](../../../scripts/terminal_bench_pilot/run_autonomous_e2e.py)、[捕获回归](../../../scripts/tests/test_terminal_bench_artifact_capture.py)、[收取回归](../../../scripts/tests/test_terminal_bench_autonomous_e2e.py)已接线。Windows **57通过/4平台跳过**，WSL 实际 SDK **61/61**；AST/diff通过，未跑全 workspace CI。此前实际 Native ELF 生成的 7210-byte checkpoint 经 SDK 短秘密值 scrub 公共副本后，独立副本字节/SHA仍相同、原源文件保持。证明为 `target/tb68-collector-repair-20261003/real-native-state-proof.json`。新增供应商 0，没有重跑本题、修应用或改 reward。

## 清理与后续范围

agent 项目容器/网络已无残留。已删除 verifier 的精确项目名因日志损坏无法可靠恢复，没有补猜 UUID 或冒称独立完整核验。无可用容器原始副本。旧 TB66 三取证卷、brhdwre 五个旧 stopped 容器及网络保留；无标签旧卷未删除。

最终报告已保存，tb68 监督已通过 app API 移除（2026-10-03 03:01:11 UTC），回执在机器报告收口。没有新收费窗、旧未知恢复或人工解题。长期自主质量及最终恢复证据未验收；下一方向需根据实际 Stage A、重复反馈和 Context 召回证据另行选定，旧提案不自动扩成新 GC/决策改造。
