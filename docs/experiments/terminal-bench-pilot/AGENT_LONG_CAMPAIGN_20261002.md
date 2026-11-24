# 一次启动的超长期多步骤任务

**最终状态：本次固定4小时多步骤campaign验收通过。** 实际监督跨度14,555.368秒
（4小时2分35秒），102个独立验证段，361/361供应商请求全部结算；最终同版本五步
全部通过，检查点保存、无Core拒绝、清理完成。模型自行修Redis错误报告缺口，操作者
运行中没有调整计划、预算或检查器。长期自主目标不由此全部关闭，详见末尾证据边界。

用户于2026-10-02要求一次性执行超长期多步骤任务，不再逐片停止调整。本窗按该要求
固定整套检查、总预算与自动反馈次序，再启动一个独立持续进程；运行中不人工改检查器、
候选或阶段计划。任务与回合仍由既有RuntimeActor/TaskAnchor/Checkpoint统辖，外部阶段
索引只是operator验证次序，不是新任务真相或Core完成权威。

## 固定总范围与预算

来源 `agent-online-tb56-replay-live-20261001` 已停止、10/10结算，无unknown/预约、开放
checkpoint和旧证据一致。仍为TaskId `51020c70-3428-4553-8dc8-46048c68ead6`，保留93决策
及全部旧回执。模型初始候选 `700932052cefc923716ca1268eebf2441871a15f8ee6176098e3e007a54f3e45`。

一次性目标：在至少4小时监督跨度内完成并反复验证固定五步，最长6小时；480个模型决策、
600次上游尝试、24M input、3,932,160 output、每请求8192、最多192个有界段及192次模型
固定probe执行。保留Plus账户实际额度；本地限额不能保证账号侧额度或供应商可用性。
这不是无界运行，unknown/活动未结算/Core拒绝/身份变化/缺checkpoint/检查器基础设施
故障即停止；不会自动重放不确定副作用或清除旧unknown。

仅migration.py<=128KiB可写，固定probe可执行，其他应用/验证/依赖只读。SSE单行2MiB、
总8MiB、408自动重试0保持。总预算不随阶段、普通final或冷恢复重置。

## 固定自动推进

1. 真实提交混合binlog事务三次重放、旧键与晚期FK失败回滚。
2. 100k订单/200k明细、三个生产router客户的连续删除/重挂/主键变化、完整内容和seed指纹。
3. 实际MySQL TCP连接中断，当前点为初始source读取/快照连接；停止旧worker、报告失败、
   保持MySQL且释放draining/leader，确认旧worker静止及锁已回收后才能重新完整迁移。
4. 实际Redis CLIENT PAUSE造成协调不可用，router必须503，迁移必须报告错误、维持安全
   状态；待故障结束、锁和worker可确认后恢复迁移并验证完整数据。
5. 生产router客户持续更新/插入和在线切换。

PASS自动前进、失败停在该步骤并回送模型自行修复；新候选SHA变化使先前全部PASS失效，
要求在新版本重新通过。五步完成后继续循环直到达到4小时且当前候选全部通过，随后停在
awaiting_operator，不持久关闭任务。每段间隔至少120秒；该跨度包括真实probe、模型、
持久恢复和等待，不声称模型或客户连续不停工作4小时，也不是单一Actor进程常驻。

`ContextAgentLongCampaign` 沿用原headless/Runtime入口，核对同TaskId、累计决策、正常段
终态、Core拒绝及checkpoint，再独立执行固定摘要和helper manifest。默认probe选择当前
步骤，独立checker显式选择operator步骤防止跳关。每段保存campaign-progress和当前provider
账本。初始零供应商预检已经执行五步：PASS/PASS/PASS/FAIL/PASS；Redis失败为迁移线程
未报告错误，router503及恢复数据通过，将由本次agent自行修复。

早期预检曾因candidate stdout含快照日志导致JSON边界失效，已在启动前捕获日志，只输出
有界尾部。两份预检原始字节、失败和0供应商事实保留，未在付费运行中调整。

## 一次启动与当前状态

固定身份 `agent-online-tb56-long-live-20261002`。2026-10-02 00:58:29（上海）已通过隐藏
PowerShell/WSL独立进程启动，launcher PID14784；不是每一步等待新的用户“继续”。正式
Model监督起点在本窗固定预检完成之后，以campaign-progress.elapsed_seconds为实际跨度。

```powershell
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_online_migration.py --name agent-online-tb56-long-live-20261002 --resume-from target/agent-online-tb56-replay-live-20261001 --workload campaign --execute-model'
```

日志：`target/long-campaign-launch-20261002/console.log`、`stderr.log`，运行状态：
`target/agent-online-tb56-long-live-20261002/supervisor/campaign-progress.json`，活账本：
`.../provider-current.json`，结束回执：`.../result.json`与`provider-receipt.json`。
launcher退出码另存`...launch.../exit-code.txt`。当前已启动，结果未完成；不把预检或时限
配置当作4小时实跑/长期自主验收，不虚构通过、耗时、费用或正式Harbor分数。

首次真实推进已核对：同TaskId前两段6/2决策，混合重放/持续删除独立PASS，检查点保存，
无需用户再次“继续”即自动进入MySQL故障恢复步骤。进度回执263.388秒、8决策、stop=running，
尚未达到4小时。之后只读观察日志，正式运行代码、helper/manifest、阶段与预算保持冻结。

## 启动前验证

Windows108项中106通过/2平台跳过，WSL108/108。长任务新增分支验证自动推进、版本改变
使旧PASS失效、未到最短时间不完成、Core拒绝不继续Model或probe。此为定向Python验证，
未改Rust生产代码，不替代全仓CI或本窗真实长时结果。

## 最终结算与完整性核验

停止原因 `all_fixed_steps_passed_after_long_duration_awaiting_operator`，未触发6小时、480
决策或其他限额。361决策/102回合/102次新进程恢复均为同TaskId；全部session_end保存
checkpoint、approval_denied=false、task_completed=false。累计原任务454决策、118回合、
117次恢复；普通final没有冒充持久完成。

独立步骤分布：混合重放21、持续删除21、MySQL连接中断恢复20、Redis协调故障恢复20、
持续更新插入20。102份独立输出均PASS，其正文摘要、step、候选版本均和段回执匹配。
模型在Redis步骤先收到真实失败，再自行将leader SET放入原try/except/finally，使超时
能够报告到_error并沿既有清理路径处理；只一次Core已知文件修改。候选从70093205…
变为 `cf86737783b0660f379ca68d00de19e9864bc5bc1e813b190fb8184b79702953`，原版本前三步
PASS因版本改变失效，随后五步全部在新版本重新通过并持续循环。

最终账本：input8,480,304/cached1,190,912/output146,034，361次全completed，unknown=false，
input/output预约0、active_calls_after_close0、budget_exceeded=false。累计同任务已知input
10,367,848/output233,289。没有用本地假设单价换算供应商费用，缓存读量不证明因果降本。

launcher exit0，原fixture/app来源逐文件摘要不变；已保存的fixture、helper manifest及
harbor/relay controller摘要逐一匹配。独立docker枚举确认本窗三个容器与网络均不存在，
清理exit全部0。没有改写冻结回执、Core unknown或额外启动付费窗口。

完整派生事实与核验表见[最终证据](AGENT_LONG_CAMPAIGN_20261002.json)；原始provider账本、
事件、102份probe、checkpoint、candidate、console和stderr仍保留在本窗target目录。

## 途中问题与实际限制

- 业务：Redis不可用时router正确503、恢复内容也正确，但leader SET在try外使迁移线程
  异常没有报告；模型沿原异常/清理结构修复，后续新版本Redis步骤持续通过。
- 工具：一次capability.manage.inspect空工具名被拒绝，工具返回纠正提示；没有Core审批
  拒绝、无效授权绕过或改动冻结检查器。模型共6次能力管理、5次读取、3次列目录、1次
  patch、2次artifact.read、245次模型probe。这表明重复验证仍有开销，并非长任务效率
  或功能开发质量已经最优。
- ledger中245次MutationFootprint::Unknown验证失效统计是任意process可能改变工作区时
  的保守completion证据失效，不能解释为245次供应商usage unknown或Core恢复半事务。
  此统计保留，外部probe PASS仍不授予Core完成权威。
- prompt分层估计峰值29,041、compacted_exchanges0、最大SSE行26,809bytes，大行reasoning
  移除事件0。未撞硬context窗口，不能由此宣称硬压缩质量/供应商大行根因验收。
- 4小时是单一监督job跨度，含102次冷恢复、真实检查和节奏等待；不是一个常驻Actor
  进程或客户不停写入4小时。MySQL故障位置是source读取/快照TCP，不是任意binlog丢失、
  未确认source写入或在飞副作用崩溃。五个固定场景/一个任务不能替代通用任意任务质量、
  完整CI或正式Harbor成绩。

本次监督结束后暂停heartbeat，不继续空轮询或自动扩展付费任务。未来若选新任务，应
优先真实交付型多步骤工作与上述未覆盖的恢复边界，沿同一Runtime/Core权威另定范围；
本窗结果不因继续工作的意愿扩大为全部长期目标完成。
