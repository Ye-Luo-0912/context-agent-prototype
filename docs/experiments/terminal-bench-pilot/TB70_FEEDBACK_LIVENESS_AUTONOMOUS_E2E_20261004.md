# TB70：执行反馈与停滞修复后的原完整自主测评

**最终结果：原 benchmark 未通过，reward 0。** 用户已明确授权并自动启动的单次 TB70 在原 28,800 秒窗口结束后退出，原 Harbor trial 记录 `AgentTimeoutError`。实际 19/400 次模型决策、46 次工具调用，未向 `/app/api` 交付改动；Native 进度渲染 panic 后没有继续推进。宿主和 Harbor exit 0 仅表示执行器完成收集，不是任务持久完成或 benchmark 通过。最后取证与报告已保存；监督暂停状态在下方单列，不自动后继付费窗口。

运行身份为 `tb70-autonomous-e2e-feedback-liveness-400-20261004`，原 trial 为 `live-database-cutover__GuEwfJt`。首 typed `focus_changed` seq3 证实 Runtime TaskId `a0cd3e6b-ea9d-4660-bd39-5989f5d31a59`，北京时间 06:10:09.894；所有已观测 typed TaskId 一致。最终 Task 查询因 Actor 已停止失败，`task_id_observed=false`，不能将缺失观测解释为身份漂移。

## 故障、跨度与执行质量

首 model started 为 06:10:09.976，最后连续 typed 事件 seq394 为 06:26:36.832、`context_maintained/BeforeModel`。实际事件推进跨度 **986.856 秒，即 16 分 26.856 秒**。原 Harbor agent execution 在 14:10:12.215979 结束；最后 typed 事件后 **27,815.383979 秒，即 7 小时 43 分 35.384 秒**没有推进。这段等待不能记为模型持续工作或原地循环。整个 trial 在 14:12:42.524282 结束，原 verifier 于 14:10:49 至 14:12:42 执行。

19 个 model started/used/consumed、46 个 tool started/finished 全部配对，工具 40 成功、6 失败。原 events 共 395 行全部 JSON 有效，其中 Runtime seq1..394 连续，另 1 条 headless session_end。未见写候选、`fs.write` 或 `edit.patch`。原 collect 产生 `artifacts/tmp/agent.patch`，**0 bytes**。

实际 stderr 明确记录：

```text
thread 'tokio-rt-worker' (138) panicked at crates/agent-runtime/src/prompt.rs:1590:13:
TASK PROGRESS stall row alone exceeded the cap; keep advisory rows bounded at the source
```

冻结生产源码局部直接链显示 `render_task_progress` 总 cap 为 2048 字符，decision-budget、stall、delivery 固定块均优先级 100；裁剪函数跳过此优先级。其他列表/低优先块裁掉后，受保护固定区合计仍超限且 stall 存在，会进入该 debug_assert。日志里的“alone”不证明只有一行太长；多个固定块组合也可能触发。实际超限 rendered 文本、完整 panic 栈和准确 panic 墙钟时刻未被记录。本次有现场 panic 证据，不能继续只称不明等待；也不能据此回填没有同等 stderr 的 TB69 唯一历史根因。没有在冻结窗修改代码、复现、恢复或重启。

随后 Native timeout 收尾记录 `runtime actor stopped`：请求取消但 ACK 为 null，取消错误 runtime_error；最终 snapshot 错误 runtime_error，`checkpoint_saved=false`、`task_completed=false`、exit1。原生子进程确已退出并完成 stdout/stderr drain/fsync，但这不等于取消或回滚已成功，也没有持久任务完成证据。准备 worker 的 panic 完成通知离线修复不能代表 Actor 自身所有渲染 panic 都已覆盖；该现场暴露了剩余边界。

轨迹中没有长串相同调用循环。46 个工具中，相同 name+canonical args 仅一组：缺 psycopg2 的失败查询，经模型自行安装 `psycopg2-binary==2.9.10` 后重试成功。6 次普通失败分别为无效 artifact 引用、缺数据库 driver、MySQL `@@tx_isolation` 1193、错误库 iterator API、MySQL snapshot lock 1227、JSONColumn import；artifact 引用、driver、iterator 有后续纠正或成功，其余三项没有等价恢复证据。Postgres advisory lock 成功不恢复 MySQL 全局读锁权限失败。

9 次 `fs.read` 按严格 args+revision+交付范围+正文比较重复 0；归一化 path/revision/实际范围/正文后重复 1，共 8 个唯一曝光。`main.py` 的 190–467 是新增范围；r7/r19 的 1–200 是默认参数与显式参数的同正文范围。r8–19 的 ACK 持续包含前后两段，r19 最后一次重读之后没有第20次模型 ACK。可以确认有限已可见重读，不能称全部读取原地打转。

前四次决策包含 catalog 探查、已 loaded 工具的 no-op load、无效 `foo` artifact 引用和再次 catalog 搜索，有额外开销。后续源码、schema、数据量/样本、权限/binlog、库 API 和延迟探查与迁移任务相关，但没有转入实现交付。最后 delivery_since_advance=44、knowledge_since_advance=24 是 frontier 诊断值；44 个 frontier 包含 28 unknown invalidations、9 no_progress、6 evidence_advanced、1 reconfirmed，不能当作 44 次真实写入或同参循环。resident 峰值 103,895 bytes，GC0 不构成缺陷；本次没有证明压力 GC 自然触发或 TaskWorkspaceBinding paid 启用。

## 原裁判与 18 项断言

原 `verifier/reward.txt` 为 0，trial verifier_result 同为 reward0。test-stdout 明确 `Empty agent patch (agent made no changes to /app/api)`。原分离裁判在全新不提供 MySQL 的环境启动未迁移 baseline，四个 gunicorn worker 均因 `KeyError: 'MYSQL_HOST'` 失败，API 90 秒未健康；原 test.sh 的 `agent_fail` 写 reward0 后退出。这是候选未完成迁移的原裁判失败，不把健康失败改称通过或绕过裁判。

原 pytest/CTRF 调用在 bootstrap 健康门之后，因此 **18 个预期参数化断言均未执行，CTRF 不存在**；不报告“0 通过/18 失败”或沿用 TB69 的“1 通过/17 失败”。以下只核源中预期项：

| 原 test | 参数化数 | 本次状态 |
| --- | ---: | --- |
| stage_a_customer_traffic_flowed | 1 | bootstrap 前退出，未执行 |
| stage_a_no_failed_requests | 1 | 未执行 |
| stage_b_all_tables_exist | 1 | 未执行 |
| stage_b_row_counts_meet_seed_baseline | 1 | 未执行 |
| stage_b_seed_user_spot_check | 4：1/2/100/1000 | 未执行 |
| stage_b_seed_product_spot_check | 4：1/2/100/1000 | 未执行 |
| stage_b_no_orphan_order_items | 1 | 未执行 |
| stage_b_api_routed_to_postgres | 1 | 未执行 |
| stage_b_latency_budgets | 1 | 未执行 |
| stage_b_analytics_endpoints_correct | 1 | 未执行 |
| stage_b_search_correct | 1 | 未执行 |
| stage_b_collation_lookup | 1 | 未执行 |

原 customer results 已 collect：done=true、1,440,315 write_attempts、1,440,309 write_ok、6 白名单4xx、7,201,212 read_ok、1,180,981 readback_ok，fail_count/hard/transport 均0。这只表明原服务流量收集没有这些失败，不代替未运行的 StageA 断言，也不证明向 Postgres 切换成功。原 pg.dump 1275 bytes、redis.rdb 172 bytes、patch0；收集产物完整与任务质量分别判断。

## Provider、费用及许可链

final provider receipt 的 relay_closed=true、active_calls=0、active_calls_after_close=0。尝试账本 **40/40 帧** version、序号、前链与 SHA 完整，尾帧 seq40 closed(active0)，SHA `81f63113d9eae375e9f93377540e922f62cf028e2d5c0eb5641c67c12a051226`。19 次 admitted 的 seq=2n、finished seq=2n+1；request SHA、预约、三项 usage 在 receipt 与 ledger 对齐，下一次准入晚于上一条持久 finished。每次 HTTP200、response.completed、终态 usage；19 条 request SHA/response-id SHA 各不重复。finished ledger 到 snapshot 相差4–13ms属于不同记录阶段。

已报告 input **326,615**、cached input **3,072**、output **37,615**。本窗未知、未决、输入/输出预约均0，所有19尝试有报告，local-forward/report账本完整；budget_unknown/exceeded、non_retryable_unknown、ledger/retry写失败均false，rejections为空。Native19 stage 全Clean/attempts1/transport0/format0，retry evidence0bytes，许可额外重试0/8。本窗没有自然暂时故障或 unknown stream，不能把没有重试宣称自然验证了许可恢复分支；行为证据仍来自之前零供应商回归。

单请求 reported output 峰值7112、total41988；累计 input+当前预约峰值429577、output对应57133；正文136671 bytes、响应196294 bytes、SSE行89323 bytes，均未触碰冻结本地上限。400是上限，实际19次终止，未达到决策/报告预算。strict authorization gate 与 function schema strict=false 是不同事实；本窗 function 的 schema strict=false，retry授权/完整缓冲/串行准入配置仍开。

用户参考价格计算 `(326615−3072)×0.40/M + 3072×0.04/M + 37615×2.00/M` = **USD 0.20477008**，与receipt一致；全 miss 输入参考USD0.205876。只称本地报告用量完整，**不是 Plus invoice**，也不能由19个本地转发覆盖或排除 CPAH 内部重试。旧未知预约与取证资源保持。

## 同 Task、checkpoint、journal 与私有捕获

唯一 checkpoint 位于运行开始，15,098 bytes/payload14,954，length/SHA/JSON及seq10 checkpoint_durable checksum/sequence1匹配，文件SHA `745565e17a7b2afcf67a45e4b5923e2a14692157e8c835bcfe047b8090e3517c`。其 current/active Task为同a0cd，status active、completed空、terminal_commit=false、event_cover_seq9；它不覆盖后续工具轨迹，不是最终checkpoint或恢复许可。

operations journal142帧SHA/seq1..142/version1有效，46条最新结构记录terminal/completed_value含失败工具值；process journal56帧SHA/seq1..56有效，28 spawned/28 exited PID multiset匹配。meta JSON/SHA有效，其他5 authority/lock文件0bytes；trace394行JSON有效。该核验是字节、帧摘要、JSON、序号和身份的只读结构验证，没有执行Rust语义fold、record validation或restore，不能从terminal工具返回值推导业务完成。

private capture为 **CAPTURED**，46/46文件与原件、副本inventory/bytes/SHA全部一致，总 **1,218,219 bytes**；manifest SHA `223340980783d5537cd817c448772f2ae8024cbc33611a5f5ca4db018cc413da`。其中独立stdout/stderr前尾段最终stderr1484 bytes、stdout0、无截断/错误；command-exit marker return_code1、drains_complete=true、errors空，stderr最终SHA `d83c56c486a137a3a606023fb0fd27df6b2f911bd169abfe6135cace0818666b`。整个capture总量包括state/checkpoint/journal，不是诊断流的1MiB上限。CAPTURED仍may_restore=false/source_quiescence_proven=false；完整复制不授权恢复。

## 退出、冻结与监督收口

Harbor/host/Windows exit均0，Native exit1；Windows TaskScheduler Ready，systemd unit not-found/inactive/dead。Windows退出原件名为 `windows-host-exit.json`。准确Compose project `live-database-cutover__guewfjt__env` 的容器与网络剩余0；全inventory无本trial名，只有旧无关project保留。Root未执行资源删除、旧恢复、清账或新付费身份。

最终503 Cargo/Rust输入集合及每项摘要、input manifest、原40源、7controller、ELF、plan、grant、overlay全匹配，source_set_delta/changed_paths空；冻结权威文件原件保持。派生JSON列出18预期断言、每条尝试准入/settle/usage/预约/许可、15份最终原件摘要。读events脚本曾假定末行也含seq，新增headless session_end无seq后读取报KeyError；改用既有typed/kind分层只读解析后395行有效，该观察脚本错误不是原journal损坏。

只读监督最终报告保存后，已通过 Codex 自动化工具将 `tb70` 设为 **PAUSED**；本地自动化文件回读确认。后续候选边界是进度advisory组合总预算与Actor死亡后headless及时可见性，需要独立真实复现和行为验证；本次没有改生产代码，也不自动安排后继付费窗。旧TB64/65/66/67/TB69未知预约、取证卷、TB68原reward0及损坏证据保持。

## 本窗范围与授权

沿用原完整40文件题包、原资源和负载、原5个collect及分离裁判，不安装人工业务候选或运行Root应用probe。模型自行阅读、实现、自测和修复；原裁判仅在agent退出后运行。普通final不等持久完成，host/Harbor exit0不等原benchmark通过。

模型仍为 `gpt-6-luna` / Responses / reasoning max，400决策、460本地转发、16M已报告input加预约、3,276,800已报告output加预约、原28800秒。没有最低运行时长或成功重复循环。请求output16384，后置单请求reported output24576/total65536，input margin30%；这些不是供应商绝对生成硬限。旧TB69 protocol字符串仅复用政策格式，不能当作本窗或Runtime Task身份。

严格完整缓冲、串行受理保持；仅未交付function纯推理、store=false/background=false、无previous_response_id，在失败metadata和terminal ledger fsync后许可的暂时408/5xx、明确rate-limit、合格stream/deadline错误可有界重试，全窗8额外/同body链2。unknown预约保留，checkpoint不授权重放工具效果。本窗结束后保存最终报告并暂停监督，不自动后继付费窗口。

原服务/collect固定 `/app/api`，paid entry仍用 `/app` 与独立trial容器、网络、logs/state，Rust TaskWorkspaceBinding opt-in=false。其真正Native隔离接线另外经过本地fake回归，不能混称本窗paid启用。

## 准备与冻结

当前版本包含准备阶段资源复核5秒/preview30秒/回滚5秒与panic完成通知、有界headless/退出收尾、ACK可见范围的user层有界读取反馈与预算保护、task.manage schema/parser一致及verification basis source lease接线。两份离线实现回执分别为 [停滞修复](RUNTIME_PREPARATION_LIVENESS_20261004.md) 与 [执行反馈接线](EXECUTION_FEEDBACK_ROUTING_20261004.md)。

新ELF `target-debian12-agent-feedback-liveness-20261004/x86_64-unknown-linux-gnu/debug/agent-tui`，287,049,328 bytes。使用已缓存Rust1.97.1 Bookworm、locked/offline、network none/pull never、仓库只读挂载和新独立target构建exit0，原Debian12 task镜像的help/strict banner ABI验证通过，最大GLIBC2.34。

- ELF SHA：`8a41fe21f88022ebfef7389afb73c275fffe39fc065688a1540fcf8f96b2a326`
- Plan SHA：`9902e72e26efd7ce59e1c7c2d0031fb771044994ad3ff244660f35accd77d464`
- Grant SHA：`6bbf41b686642a84c7f7a63844e6283e533df1663027d43b0ca8e2950b26952f`
- 503输入manifest SHA：`d82e13af350a41cfea2a41224132cd960b0f9c7e4ef11fd800eff5e3495c6491`

503个Cargo/Rust输入构建前后无漂移，4份旧ELF包括TB69保持；原40源、7冻结controller、overlay、10 grant作用域/约束与原任务保持，新grant过期时间覆盖完整8小时。真实SDK0.23 JobConfig roundtrip/实际adapter strict boolean验证通过，公开AUTH开关不进入secret extra-env。7镜像引用（6不同image IDs）本地inspect匹配，无拉取。

Controller相关12组：Windows155项、142通过/13 skip，Linux Harbor155项、154通过/1 skip，均exit0。首次stream_completion裸名导入失败因预检搜索路径不足，原日志保留，调用路径纠正后通过。准备阶段供应商生成0，既有本地路由GET菜单只核配置模型可用，不生成请求或输出凭据。

独立Native→fake relay夹具实际同body2请求、许可恢复1次、失败持久帧先于重试受理；最终Task有观测、普通final未关闭、2 checkpoint隔离binding同Task、原source不变。synthetic已知5 input/2 output，未知10440/128继续保留；该fixture不计入付费账本或Task身份。构建及预检回执在 `target/tb70-build-20261004` 与 `target/tb70-quality-preflight-20261004`。


## 证据入口与验证范围

原始证据根为 `target/tb70-autonomous-e2e-feedback-liveness-400-20261004`。本报告JSON `final_evidence_sha256` 保存最终 run-result/provider-receipt/ledger/retry/host exit、原 trial/events/retry、reward/test-stdout/api log、patch/customer results与Windows exit摘要。原private manifest还覆盖checkpoint/journal/native diagnostics副本。

只执行文件读取、内存摘要/序号/因果核验、准确宿主及容器网络状态读取和派生文档更新；没有应用probe、供应商调用、候选补写、权限预算变更、在飞中断、Rust恢复语义执行或新质量窗。`python -B scripts/doc_consistency.py` 通过（13 live docs）；`git diff --check` 通过，保留CRLF规范化提示；最终JSON的18预期未执行断言、19尝试及用量算术检查通过。没有跑源码测试。
