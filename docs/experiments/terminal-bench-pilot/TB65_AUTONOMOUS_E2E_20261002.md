# TB65 自主原题：可靠性修复与续测

2026-10-02，当前 **FINISHED_FAILED，原裁判 reward0，未通过**。新身份 `tb65-autonomous-e2e-dynamic-400-20261002` 的 agent 自主执行上海13:31:44.938至13:56:33.811，共24分48.873秒；原分离裁判13:57:20.482至13:59:31.635给出reward0。Runtime TaskId始终为 `9429c171-07cd-4481-bbf4-edd3ae6daea3`。22次本地proxy转发中21次结算，第22条真实unknown及129,004 input/24,576 output预约保留；最终relay关闭、活动0。Harbor与launcher exit0只是框架收尾，agent exit1、task未持久完成。完整机器记录见[TB65_AUTONOMOUS_E2E_20261002.json](TB65_AUTONOMOUS_E2E_20261002.json)。

本轮修agent及其接线，不人工修题目应用。原TB64 r4的17/18、reward0、第88条unknown及233,249/8,192预约保持，不恢复旧任务、不重放未知调用。源码工作树仍为`main / 50bccd2086bb7a6cce6adb7638635bb74440f027`，既有未提交改动保留，未提交/推送。

## 本窗最终结果

- **传输故障已缩小到上游错误事件。** 第22条HTTP200、`text/event-stream`，完整派发16个SSE事件，最后类型为`error`，随后EOF；没有`response.completed`或usage。自受理到结束60.141秒，收到56,131字节、最大单行7,537字节，均未触及2MiB/8MiB边界，也没有EOF半行或待派发事件。错误码只能记录为`other_or_absent`；仍不能确定是本地proxy还是其远端生成该error，更不能称供应商根因已修复。
- **新未知用量拒绝重试政策在真实失败中生效。** Native发出typed `provider_transport`、`retryable=false`、TurnFailed；第22条后没有第23次本地转发。最终已知input411,564、output74,842、cached0；unknown不是零用量，未结算预约不清账。已报告请求的峰值input33,148、output11,986、总token43,865，未触发本窗已报告用量限额；未知请求不能据此推定实际额度。
- **失败终态留存得到实际文件证明。** 三个checkpoint保留于Host收集的`agent/context-agent/state/checkpoints`；封套长度及payload SHA-256全部一致，最终文件为`checkpoint-1790920593733-77f89d2c-90a7-4f68-a58b-c5ec3fa0e5da.json`，payload SHA-256为`462c9343485ce5d1e1d6761931309565b5c8a020304dd3360ed984101edde761`。同TaskId、任务active、未决ack debt0、Core authority marker存在；完整公开原指令留在Context current_query/UserMessage。Harbor移除原canary HTML注释，因此不以包含该注释的原始文件字节要求输入文本逐字相等。只读解析/摘要验证，不执行恢复或重放，也不把文件存在当恢复授权。
- **本窗原评分失败与旧17/18分开。** 原collect得到0字节`agent.patch`，裁判明确记录Empty agent patch、requirements未改、fresh MySQL-less环境启动时`MYSQL_HOST`缺失、90秒healthz不成功，`reward.txt=0`。没有产生18项pytest/CTRF断言结果，不能报为0/18或沿用旧17/18。Agent在实现迁移前被传输失败截断；本窗不足以验收应用实现质量。
- **客户基线流量仍在，迁移未达成。** 原采集write74,853（OK74,852、允许4xx1）、read374,255、readback61,356，客户失败0。无失败的原MySQL基线流量不代表已完成PostgreSQL迁移或fresh启动。
- **重复与Context未呈现循环。** 22次Context准备、26次维护；45次工具包括process.run29、fs.read8、fs.list4、capability.manage4。仅fs.list有1次完全相同参数重复，另7个工具失败为路径不存在、模块导入和Python属性访问错误。22份工具面均ready、必需blocked0、omitted0、Context降级0；最后估算input31,080/预算34,406。末态43项（active12/cooling28/archived3），GC/外置/删除/模型维护压缩均0；不能将这次传输失败归因上下文压缩。未调用process.session，可取消poll等待的本窗收益没有实测。
- **冻结与清理完成。** 原40文件、plan、grant、新ELF、runner与五个controller摘要匹配；旧TB64 r4记录的10个冻结证据摘要全部匹配。本窗容器与网络均不存在，只保留先前旧trial的五个容器/网络。初次Windows目录枚举未显示checkpoint文件，WSL直接只读枚举并核对实际挂载文件后确认三个文件存在，未把不完整枚举当空集。

本次结束后仅更新既有报告与入口文档，没有更改agent/原题/裁判/候选/预算、注入反馈或启动后继付费窗口。下一步建议优先取得上游`error`的有界诊断与链路归属，再观察agent从探查到可验证实现的推进；建议不自动成为此次heartbeat的实施任务。安全停止与留存已验证，持续自主任务完成仍未验收。

## 已确认与修复

- **最终保存遗漏。** headless原路径仅在正常final/轮数耗尽时导出最后checkpoint，跳过provider失败。真实二进制+本地不完整Responses流重现`checkpoint_saved=false`；现在仅在typed TurnFailed完成Runtime清理且无commit/recovery/cancel/timeout/事件缺失时，经原RuntimeCheckpointPlane与CheckpointStore保存。失败状态保持exit1/task未完成，保存错误另记`checkpoint_retention_error`；不把diagnostic Failure或取消请求当安全点。状态放在`/logs/agent/context-agent/state`，离开应用workspace且可被Host收集。
- **终态/用量被混同。** 原relay可将进度事件携带的usage结算，还未完整检查事件空行及EOF尾部。真实HTTP反例由红转绿：只有完整事件边界下的`response.completed`可结算Responses；半行、缺分隔符、缺终态保持unknown，保存固定分类/时间/字节计数及hash，不保存正文、密钥或自由格式错误。多行data支持、终态output中的typed函数名还原及改写后8MiB限制均接线。有效终态出现后停止等待上游socket关闭，防止把已完成请求一直保留为在飞。
- **无可见输出不代表远端未执行。** 首次Linux离线任务镜像实测，HTTP200/in_progress但终态缺失时旧客户端自动请求3次。新增显式`OPENAI_RETRY_REQUIRE_USAGE=1`策略，只有该次input/output用量完整已知才允许原有有界重试；live/barrier及buffer规则保留。旧默认兼容性不改，本窗口启用。修复后同镜像仅1次本地请求，失败后同TaskId与完整指令保存、没有自动重放。
- **进程等待。** `process.session poll`新增`wait_ms`0..30000，等待新输出/终止，保留既有排空边界；等待期间不持registry/session锁，可取消等待并允许并发stop。默认0保留立即poll；等待取消不等于子进程终止。延迟输出、取消、同session并发停止和旧25项生命周期检查通过。任务已通过原TaskToolRequirement声明`process.run/process.session`所需schema，Core grant不变。
- **预算声明与实际报告。** 已测本地input估算偏低、原输出8,192参数未被链路当硬限。新增显式输入估算余量与identity：本窗口nominal65536、余量30%、capabilities预算窗口50790、估算input34406。请求输出16384与本地已报告用量上限24576分开；按24576预约，已报告output或input+output65536超限后拒绝下一次上游受理，超限flag只增不清。不能倒退阻止供应商生成或证明实际token硬限。

缺分隔符的EOF不能伪造完整SSE事件，该规则按[HTML/SSE解析规范](https://html.spec.whatwg.org/multipage/server-sent-events.html#event-stream-interpretation)保留。旧第88条更深原因仍未证明：旧proxy文件日志关闭，原字段没有完整末事件诊断；新诊断和安全保存不能冒充供应商永不掉流。

## 验证事实

实际执行的定向检查：provider-openai lib173、agent-compose lib47、process.session25、headless cli24、真实transport_checkpoint1；Python新stream_completion7、relay32、autonomous_e2e10、pilot29/1跳过。各命令和范围见JSON；这些是在编辑过程中执行的检查，不替代全仓CI或新正式成绩。affected clippy（含provider、compose、tool、TUI）及workspace fmt/diff检查通过。

新ELF在`rust:1.97-bookworm`内构建，SHA256 `0d5177d9d7c516065913a94333ede188845231d768491ebd534051cdc895767d`，旧ELF未覆盖。实际原任务镜像里的零供应商离线证明验证ABI、初始必须schema、34406输入预算、失败终态checkpoint与原指令/TaskId保留，以及1次请求后停止；假服务不发完成标记或实际业务工具。随后实际Harbor0.23.0 JobConfig/原TaskConfig、两镜像digest、原五collect及本地模型路由预检均通过。

本次完整读取新增/修改的相关辅助方法与回归，局部读取直接调用方/恢复与预算契约；旧应用patch未安装到新窗，未逐文件完整审查题目实现或手工修队列查询。不能把缺省不启用的政策称所有客户端默认启用；本窗口已配置/离线证明启用。

## 正式窗口

固定原commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、40文件/完整数据/客户负载、原独立裁判。普通agent自行读改与自验；只提供通用“覆盖原题各项要求、实际规模、性能和fresh启动”推进指导，不提供旧失败/SQL修复/人工候选。无外部probe、失败回送、成功最低时长循环或旧状态恢复。

冻结上限400决策、460本地proxy HTTP转发、16M已报告input、3,276,800已报告output、原题28800秒；maintenance0。上述输出请求/用量限额与余量字段另列于plan。原Core写/进程scope及次数保持，新grant只用于新身份，完整覆盖窗口；已知使用本机CLIProxy服务内部retry3，因此本地HTTP计数不是全链路vendor调用/实际账单审计。账户额度属于既有Plus授权，不打印/复制OAuth秘密。

本窗只读监督已收取原裁判、最终结算状态、源输入、留存及清理证据；最终报告保存后已通过app工具将监督状态改为PAUSED，并核对保存状态。控制消息与外部应用probe均0；第22条unknown及旧第88条未知预约保持，不自动重启或另开窗口。原benchmark与长期自主目标均未通过验收。
