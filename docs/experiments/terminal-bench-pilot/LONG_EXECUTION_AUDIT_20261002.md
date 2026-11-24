# 长任务执行、上下文与原benchmark状态审查

结论：有明显重复，主因是固定时长循环和重复探针，而不是已证实的上下文压缩失败。
4小时campaign达到了它的稳定性/恢复检查条件，但不等于原benchmark成功或真实复杂
开发任务连续推进。原模型正式测试已经跑完部分槽位，仍未通过；全套完整240/400决策
评测没有完成。此审查不启动新付费任务，不修改生产代码或冻结原始回执。

## 范围与证据

核对main/HEAD50bccd2086bb7a6cce6adb7638635bb74440f027及共享树已有差异。
完整读取本窗6,070条新增事件、245份模型probe完整artifact、102个验证段，完整读取
long_campaign.py；读取harbor的compose/observation路径、Context诊断和read motive分类、
materializer/compose相关局部实现。区分了实跑计数、源码静态推导和没有执行的优化方案；
没有声称全仓审查或重新验证Rust/官方benchmark。量化数据见
[本次派生审查](LONG_EXECUTION_AUDIT_20261002.json)，结算原证据仍见
[campaign回执](AGENT_LONG_CAMPAIGN_20261002.md)。

本轮工具曾因Codex host缺失失败，用户环境刷新后已恢复本地Windows读取。WSL服务读取
在当前受限环境返回E_ACCESSDENIED，所以正式结果核对使用仓库保留的原始结果摘要/JSON
与回执，不声称重新读取了WSL的全部job目录。各原始身份和产物摘要均保持。

## 发现

### F1：P1 评测目标发生偏差，时长驱动循环不能当作新任务进展

long_campaign.py:22在PASS后取模回到五个固定步骤，:24要求全部通过且达到minimum，
:93才停止。本窗最新候选在第8段、1091.254秒（18分11秒）就已全部通过，之后又跑94段。
最终4小时2分35秒主要是固定回归/恢复/等待循环；新增代码修改只有一次Redis异常处理。
这符合已冻结的四小时soak条件，但不能证明“连续完成大量不同的真实任务步骤”。

后续应将功能交付与soak分开：真实长任务以有依赖的交付里程碑、业务变更和独立验收
推进；soak仍可跑到指定时长，但独立标注恢复/稳定性，不把每轮PASS当开发进展。

### F2：P2 同一版本同一步骤的模型探针明显过多

245次模型process.run全部是相同argv `python3 /opt/context-agent/verification/probe.py`，
另102次监督独立probe，合计347次。39段模型probe一次，20段两次、18段三次、13段四次、
12段五次；完整artifact核对63段出现同版本同一步骤的多次成功检查。没有重叠执行。

245比每段一次多143次，但不能把143都视为可删除：发现Redis故障、修复后的重新验证
有意义，独立验收也必须保留。明显可优化的部分是无代码变化、无新失败的成功重复。
监督每段都提示继续invoke(:98)，没有区分开发阶段与纯soak观察，促使模型反复确认。
可在取得同版本、同范围的独立通过记录后减少模型自检，只有版本/范围/故障变化再要求
模型修复验证；保留原始证据、版本、作用域和独立检查，不能靠复用缓存放宽权限或完成。

### F3：P2 上下文不是频繁丢文件；成功结果本身持续堆积

361次context_prepared、770次context_maintained、102次context_gc均实际发生。
累计gc_evicted从88到345（新增257），externalized从0到85，reactivated从2到4。
总catalog131到589、resident45到248、resident_bytes104,131到760,835；这不是零上下文
维护，但没有在本窗观察到无界内存泄漏或崩溃。

工作集Active内容估计24,324到173,135 tokens，是整个active堆估计，定义在
context-simple/src/diagnostics.rs:96；不能当作实际发送prompt超限。实际prompt分层估计
峰值29,041。每段把上一成功检查的最多12k字符正文重新作为user输入(:101)，约94个
后续检查循环并无新修复，产生大量重复历史；可把成功观察呈现为带版本/范围/指纹的
简短记录，完整日志保存在artifact，失败仍保留必要诊断及受保护引用。

fs.read只有5次：migration.py三段读取1–200/201–400/401–522均为body-visible-current，
routing.py与db.py为checked-fresh。其中三次是同文件分段重新查看已可见正文，不是5次
完整读同文件；没有warm/stored或checkpoint正文丢失的read motive。重新读代码位于
Redis修复段，有一定核对价值，不能据此认定严重遗忘。检索/fetch/inspect计数本窗没有
新增，尚未验证远期知识召回能力。

模型压缩器被compose指令明确设为0调用/0token，agent-compose预算为0时不挂compactor。
compaction_input/output和compacted_exchanges都是0；这次不能评价摘要/压缩质量。
cached_input1,190,912/总input8,480,304约14%，是供应商缓存读，不等于Context记忆或因果降本。

### F4：P2 监督日志读取存在静态规模问题

harbor_agent.py:416的_observation每段read_bytes完整事件文件、解码全部旧事件、重新数
model_started及SHA，再解码offset之后的新段。offset未避免全量扫描，随日志增长呈
累计二次规模的解析/读量；本窗文件已11,828,655bytes，尚未测量它的独立延迟贡献。
可沿原可信累计计数/Runtime回执增量读取新事件，保留前缀身份和最终完整摘要核验。
这不是另建任务/预算权威，也不能以性能为理由删去完整性检查。

## 原benchmark是否完成

必须分开“进程跑完”“原题通过”“诊断回归通过”：

| 测试 | 已确认结果 | 状态解释 |
| --- | --- | --- |
| 原六题Rolling/Dynamic pilot | A三题/B三题各一对，12槽已结束，reward全部0，每槽最多20决策 | 有界pilot完成；原方案240/400决策完整评测未完成 |
| TB55/TB56正常模型配对 | 2/18、8/18；两槽reward0，已结算、可比 | 已跑完，但未解题 |
| TB57正常模型正式单槽 | GRADED，13/18、reward0，task_completed=false | 测试已结束，题目未通过 |
| TB58–TB63人工候选原裁判诊断 | TB62异常结束14/18；TB63完成17/18、reward0 | 不算自主模型分数；TB63仍有3次订单读取404，no_failed_requests失败 |
| 本地TB57回放/历史fault variant的18/18 | 有通过记录，但分别继承Stage A或属于人工/独立变体 | 不回填正常模型原成绩，不能作为新的正常正式成功 |
| 本次4h及前几轮feedback回归 | 独立缩减夹具/公开probe通过，official_grade=false | agent闭环与稳定性证据，不是完整原题Harbor重跑 |

正式源证据：[TB55/TB56配对](TB55_TB56_COMPARISON_20260930.md)、
[TB57原结果](TB57_REPAIR_DYNAMIC_56_RESULTS_20260930.json)、
[TB63诊断原裁判](TB63_GATED_CANDIDATE_LIVE_20260930.json)、[原评测方案](PLAN.md)。
TB57正式失败是四worker启动索引竞态导致ConnectError；后来分别修过schema/queue和迁移，
但最新candidate没有在本次变成“完整原题、原客户、原分离裁判”的新自主成功。

## 优先次序

1. 先纠正证据标签：4h campaign是固定soak/冷恢复，不是正式benchmark完成。
2. 下次正式质量验证应从原题包、原完整数据/客户负载、原分离裁判的新身份开始，由agent
   自己完成必要文件，不能预装人工解法或用公开probe替换原裁判。本次审查不启动该窗口。
3. 再优化同版本成功重复和success上下文体积；保持失败回送、版本/范围、独立验收与Core权威。
4. 增量事件读取单独验证；若要评价压缩/召回，需要另定能产生硬窗口压力和真实远期召回的
   受控任务，不能从此窗零压缩推导“尽量少压缩就更好”。
