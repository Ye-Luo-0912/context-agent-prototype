# TB197：TB196之后的重点问题与优化审查

**确认两个可复现缺陷，以及验证流程收敛、重复模型决策和接口说明三类优化点。** 最优先的业务缺陷是多关键词搜索排序错误；Runtime侧优先处理多个最终检查互相失效及缺少完整delivery报告的问题。TB196原18/18、reward1和旧unknown原账保持，本轮完成审查与免费复现，没有修改生产实现或冻结候选。

本次按用户“继续查看还有哪些地方有问题还需要优化和调整”选择当前代码及TB196遗留边界。覆盖当前Runtime验证/自治/工具调用的直接路径、进程报告契约、耗时分析器，以及实际交付候选的搜索函数。它是重点审查，未重新完整读取整个仓库。[源码阅读覆盖](../../experiment-evidence/tb197-post-tb196-optimization-review/source-coverage.json)分别列明完整文件读取、函数级读取和局部读取；执行过的检查见[实际命令](../../experiment-evidence/tb197-post-tb196-optimization-review/validation-commands.json)。

## 按优先级排列的发现

| 编号 | 优先级与性质 | 触发与影响 | 当前状态 |
| --- | --- | --- | --- |
| F1 | P1，交付应用正确性缺陷 | 多关键词快路径只用最强词评分，提前截断结果，遗漏其他查询词对候选的贡献，导致Top-K排序错误 | 已在独立PG中调用精确交付函数复现，尚未修复 |
| F2 | P1，Runtime验证流程收敛限制 | 通用process.run标记未知变更，依次执行多个检查会使前项失效；本次所有带check id的报告均没有delivery对象，缺独立消费者链 | 真实轨迹、当前代码和定向行为验证一致；现有安全拒绝正确，使用路径需调整 |
| F3 | P2，模型决策效率 | 同一缺失路径14个纯缓存结果轮次继续消耗模型预算，最终复核额度未覆盖这种纯工具请求循环 | 已量化，未改调度策略 |
| F4 | P2，分析工具缺陷 | 合法的无派发tool_finished触发analyze_timing.py的KeyError | 真实TB196流和最小事件序列都复现，尚未修复 |
| F5 | P3，工具可用性 | 约束和报告说明存在，但模型两次超过字段长度、连续输出缺少delivery的计数报告 | 确认约束已在Native输入中，需改模板/缺口反馈，未判为schema丢失 |

## F1：搜索快路径与完整加权查询不等价

实际交付[pgstore.py的搜索函数](../../experiment-evidence/tb196-repaired-continuation-execution-20261103/delivered-api/pgstore.py)中，candidate SQL使用WHERE t.token = :cand，只累计最强词的贡献并LIMIT。随后用这个分数与其他词的上界比较，直接返回候选。上界可以排除不含最强词的文档，却无法保证含最强词文档之间按完整分数排序；注释声明的“FULL relevance from every query token”并未由这段SQL实现。

独立的100行数据满足fts_meta、fts_stats、review_tokens与正文的一致性：alpha出现在2条评论中，beta出现在10条；第1条有10个alpha，第2条有9个alpha及20个beta。实际query_weights得alpha权重2.886499、beta权重1。查询alpha beta、limit1时：

| 结果 | 完整评分 | 当前快路径 |
| --- | ---: | --- |
| 第1条 | 28.864991 | 返回第一 |
| 第2条 | 45.978492 | 漏掉真正第一名 |

非alpha文档的上界为20，当前代码看到第1条的部分分数28.864991大于20便提前接受，但第2条应有的beta贡献没有进入候选排序。相同数据的单词alpha、beta对照均正确。[实际复现](../../experiment-evidence/tb197-post-tb196-optimization-review/search-ranking-reproduction.json)调用的是精确交付的search_reviews函数，文件SHA256为8e562f4c88df95da8c19cbe7e49931ee1549610412d420ebe3d816e7a963bc57；oracle执行完整加权查询，非仅靠手工推导。

原搜索检查覆盖单词召回、子串排除、不做词干化和空查询拒绝，没有证明这个多词Top-K组合。因此原18项成绩保持，但应用仍有这一边界缺陷。

建议先按最强词取得候选ID，再对这些候选累计所有查询词的贡献，完整评分之后排序/LIMIT。补词序交换、重复查询词、多词排名反转、tie-break和不同limit与穷举查询的一致性检查，再评估原规模性能。修复应在新的工作副本完成，保留原冻结候选和成绩。

## F2：验证收尾的两个问题需要一起处理

TB196的11次带validation_check_id调用全部通过通用process.run，原生事实为may_mutate_workspace=true、resources=[]。[进程生产者](../../crates/tool-runtime/src/tools/process.rs)使用builtin_bound(true)，[mutation_footprint](../../crates/agent-contracts/src/execution_facts.rs)在可变更且无具体资源时返回Unknown；[freshness路径](../../crates/agent-runtime/src/execution/freshness.rs)递增world revision，再由[检查失效逻辑](../../crates/agent-runtime/src/execution/validation.rs)将先前检查置为OpaqueStateChange。

真实尾部是：latency检查成功后，delivery检查使它失效；fresh-boot检查又使delivery失效。最终两个state_changed和一个consumer_unobserved与这个顺序一致。仅依次重跑三个脚本，会重复这种失效链。这是保守的未知变更规则，当前证据不能证明这些进程没有写文件、数据库或其他状态，不能为了清除红项把通用process.run直接标成只读。

同时，11次带check id运行中，10次有可解析计数报告，全部没有reported_validation.delivery；validation_scope.phase虽为delivery，只表示调用意图，不能建立after_call_id、清理后启动、coverage和延迟数据的消费者证据。三项末次报告都正数通过且unknown0，仍缺这层信息。[轨迹摘要](../../experiment-evidence/tb197-post-tb196-optimization-review/validation-convergence-evidence.json)保留每次原生scope、变更边界和报告字段。

建议把最终验收做成一次覆盖所有必要维度的完整消费者检查，或设计受信的组合检查/依赖域批次，使一组证据能在同一依据上完成。应在执行前声明检查，显式区分准备动作和后续消费者；对缺delivery对象给出字段级模板与缺口，而非只留下consumer_unobserved标签。若扩大到多项并行/组合证据，仍需保留失败、unknown、源变化、恢复和消费者顺序约束，Core权限及PASS权威不放宽。

已有单元测试验证了正确的独立消费者链可以被保留，后续未知变更或恢复会重新打开；真实Actor/Core/builtin工具的定向测试也通过。结论是本次使用流程和组合收敛需要调整，不是整个机制都不可用。

Task仍active/awaiting_operator_review与OperatorClosureOnly一致。原裁判通过、普通final、计划更新或ready声明均不能自动关闭持久Task。本轮没有建议绕过这个边界。

## F3：缓存省掉派发，但没有收敛模型重试

本次第9至22轮共14轮仅返回同一个migrate_archive/probe_state.py的已知不存在结果，没有新工具派发，reviews_used仍为0。它们占45次决策的31.1%，记录输入369289、输出5073、其中上报cache192640，模型区间180.082秒。输入占本阶段上报输入的26.6%；这些是事件和用量计数，不是可直接兑现的账单节省。

14个后续Native请求快照都仍包含缺失路径和“No tool was executed; use a rooted task path”提示。快照位于provider序列化之前，不能据此证明供应商最终如何处理，但足以说明Native侧已有反馈，不能只归因为提示被GC丢失。[轮次及可见性证据](../../experiment-evidence/tb197-post-tb196-optimization-review/negative-read-loop.json)记录完整序列。

[continue_has_new_work](../../crates/agent-runtime/src/actor/autonomy.rs)已排除executed=false，但复核额度主要在final/continue路径消耗；持续发出工具调用的自动决策仍由总45轮兜底。建议在Actor按当前Task/指令、世界版本、目标及负事实身份识别连续无新执行/无新信息的结果，进入既有有界复核或明确yield。文件真正出现、新状态到达、已知修改和合法等待必须保留继续工作的路径；不要重置总预算、自动替模型调用其他工具或把未知副作用判成无进展。

## F4：当前耗时分析器不支持合法的未派发结果

[analyze_timing.py](../../scripts/terminal_bench_pilot/analyze_timing.py)在tool_finished分支直接pending_tools.pop(call_id)，假定每个结果都有tool_started。TB196的14个缓存结果合法地没有工具启动，完整原始事件流会触发KeyError；保留一个这种结果的最小序列也会触发，普通派发对照正常。[复现记录](../../experiment-evidence/tb197-post-tb196-optimization-review/timing-analyzer-reproduction.json)及[真实traceback](../../experiment-evidence/tb197-post-tb196-optimization-review/analyzer-real-run.traceback.txt)保留当前源码哈希。

现有3项Python测试都通过，却没有覆盖无派发工具结果。本次只复现，未修改生产分析器；TB196当时审计适配层已经保留并单独处理这些结果，所以其封存耗时结果不因本轮发现而被重写。

后续应明确计数可证明未派发的缓存/拒绝/复用结果，为其保持零执行区间及独立计数；真正缺失启动证据的未知结果仍应显式报错。直接忽略所有找不到start的结果会掩盖事件缺失，不应采用。

## F5：schema存在，说明和产出模板仍需改善

首个真实Native请求已经包含plan_progress.items.maxLength=200和execution_disposition.reason.maxLength=512。两次203/659字符拒绝是实际超限，当前证据没有显示投影丢了长度约束。[实际schema与说明](../../experiment-evidence/tb197-post-tb196-optimization-review/actual-schema-and-guidance.json)保留字段，不建议盲目扩大预算或静默截断语义。

[REPORT_GUIDANCE](../../crates/tool-runtime/src/tools/validation_report.rs)先给仅有计数的最小例子并写“No extra fields”，之后才用另一段描述delivery对象。parser实际允许delivery，但这种写法容易让模型只输出最小计数。建议提供完整合法的delivery例子，将计数、准备call、独立消费者、coverage及延迟单位放在同一个可用模板中；进度和ready字段提供短示例，长说明通过工件引用保存。缺字段反馈应指向具体JSON路径，不能自动把计数报告升级为消费者或Core PASS。

## 仍需独立验证的范围

本阶段stream重试20与输出上限恢复实际均为0；已有配置和定向测试不代表本次真实任务已验证这些路径的收益。后续可先做供应商零调用的故障注入，核长输入下unknown预留、取消、输出恢复与共享重试预算的交互，不通过增加真实付费窗口来替代机制定位。

TB196保留人工修复代码/数据库，不能证明从零任务中的自主迁移、可用性保护和性能优化已收敛。原TB193/TB194成绩和unknown继续保留；将来若评估从零质量，需明确新授权及独立身份，不能把本阶段18/18覆盖旧成绩。

## 已执行验证与后续切片

Windows只运行3个必要Rust测试：未知变更失效规则、独立消费者正例及恢复后失效、真实Actor最终消费者/子进程失败路径，全部通过；Python现有耗时分析3项通过。另以未改的当前分析器复现真实/最小事件流异常，以冻结交付函数在独立PG的100条数据复现搜索错误并通过两个单词对照。临时网络为internal、源代码只读挂载，没有原卷、provider凭据或旧Native状态；临时容器和网络已清理。[清理记录](../../experiment-evidence/tb197-post-tb196-optimization-review/search-probe-cleanup.json)保留实际退出结果。

本轮没有修改生产源码、冻结候选、裁判、旧账本或Task状态，供应商请求0，没有全量单元或远端CI。初版审查脚本的Windows长路径前缀引号错误已在新审查脚本中修正，首轮stderr和纠正记录保留，未影响原证据。

建议后续先做F1的小切片：修正确性并补快路径/穷举差分回归；随后做F2/F3的Runtime闭环与预算收敛，分别验收，不把schema提醒、缓存省IO或原裁判成绩当作机制修复。F4可以独立完成带未派发事件的分析器兼容。以上均是待实施事项，本报告不冒充已完成修复。[本轮证据与源码保护核验](../../experiment-evidence/tb197-post-tb196-optimization-review/FINAL_REVIEW.json)记录最终范围。
