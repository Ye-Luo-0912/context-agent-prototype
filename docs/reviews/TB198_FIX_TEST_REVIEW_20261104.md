# TB198：修复、定向验证与再次审查

**TB197的两项缺陷已修复，验证流程、缺失读取循环和报告模板已接入生产路径，并完成定向验证与再次审查。** 用户已明确允许整个修复→测试→再审查流程无需逐步授权。本轮先完成供应商零调用的验证：Windows/Linux各31项自治回归通过，132组搜索差分及16组原规模差分通过，恢复数据上的原Stage B十六项通过；受影响三个库严格Clippy、选定文件格式和文档检查通过。

本轮没有改写旧实验或手工完成旧Task。TB196原18/18、reward1及TB193/TB194等历史成绩和unknown保持。下面分别记录实现、行为验证和仍需优化的范围，局部审查不代表全仓完整审计。

## 已完成的修复

| TB197事项 | 最终实现与接线 | 证据 |
| --- | --- | --- |
| F1，多词Top-K错误 | 新工作副本按全部查询词计算候选分数后排序；两词稀有集合与剩余单词集合分别精确Top-K再合并；查询使用一致快照 | 132组差分、并发写入快照/池恢复检查、原规模16组差分 |
| F2，最终检查互相失效及缺delivery | 保留未知变更失效规则；ready拒绝输出字段级delivery修复和检查互相失效来源，建议复用稳定id形成单一完整最终消费者 | 真实Actor从两项/六项不完整检查，按反馈改为组合消费者后接受ready |
| F3，14轮纯缺失缓存循环 | Actor在新模型准入前核本批Runtime派发账本和已知缺失结果，稳定Task/指令/world下的连续纯缓存批次共享原有final-review额度 | 重复路径5请求后停止，交替路径也受界；新文件/显式根/交互模式与旧预算边界保持 |
| F4，耗时分析器KeyError | 无start且明确executed=false的结果独立计数、不伪造执行区间；无明确未派发证据仍报ValueError | 先红后绿5项双平台，原TB196完整事件直接解析14个未派发结果 |
| F5，报告/参数说明 | 生产工具schema附完整合法delivery JSON示例，指出scope仅是意图、需要独立消费者；200/512限制保留并给简洁写法 | 9项报告解析、9项task.manage测试，广告示例真实parser接收 |

### 搜索正确性、快照及性能

修复位于新的[candidate/pgstore.py](../../experiment-evidence/tb198-fix-test-review-20261104/candidate/pgstore.py)，没有覆盖原交付快照。候选SQL以最强词选择ID，再用所有查询词累计完整分数，LIMIT发生在完整评分后。原100行alpha beta/limit1反例从错误第1条变为正确第2条；词序、重复词、tie-break、空结果、不同limit及候选/完整回退覆盖132组差分。

统计、上界和行数据现在在一次REPEATABLE READ中读取。并发提交的新评论不会混入当前请求的旧统计，但下一次查询可见；连接归还池后仍为默认read committed，未污染其他业务事务。上述行为有实际独立PG检查，并非仅按SQL静态推导。

再次审查发现，稀有词只命中少量行且limit20时，原路径因无法填满Top-K而回退完整扫描近乎通用的review词集，16组原规模样本最慢约150.39ms。修复用两个互斥集合各自的精确Top-K合并，完整评分和id升序tie-break保持；新增显式并发索引review_tokens(token,tf DESC,review_id ASC)，使剩余词的同频Top-K直接按索引顺序取得。

[prepare_reviews_index.py](../../experiment-evidence/tb198-fix-test-review-20261104/candidate/prepare_reviews_index.py)仍为显式操作命令，保留原reviews(product_id,id DESC)索引，并校验两个索引的表、键、排序标志、valid/ready和非部分定义。已有同名错误对象会在创建任何新对象之前拒绝；并发准备立即拒绝，幂等调用不重复建索引，不自动删对象。最终复查还复现了同名普通表被误当“索引不存在”、先建另一个索引后才失败的边界，现从pg_class核名称占用并在任何DDL前拒绝；冲突表的哨兵数据保持。真实错误索引、同名普通表、锁竞争、首次创建和幂等路径均验证。[最终132组与名称保护结果](../../experiment-evidence/tb198-fix-test-review-20261104/search-seal-green/search-regression.json)及操作顺序[OPERATIONS.md](../../experiment-evidence/tb198-fix-test-review-20261104/candidate/OPERATIONS.md)保留。

从原TB196归档恢复的独立数据含226698条评论，修复后16组多词差分全部与完整查询一致，样本最慢约4.66ms；原Stage B十六项全部通过。该检查是本地非正式验证，没有新reward或更改原裁判成绩，4.66ms也不是所有可能查询的性能承诺。[原规模结果](../../experiment-evidence/tb198-fix-test-review-20261104/original-scale-optimized/summary.json)、[排序与计划](../../experiment-evidence/tb198-fix-test-review-20261104/original-scale-optimized/ranking-differential.json)、[132组及快照结果](../../experiment-evidence/tb198-fix-test-review-20261104/search-final-green/search-regression.json)保留。

### Actor的无进展额度与权限边界

Runtime在settle_action_batch之前读取当前批次，先完成批次记账和硬决策/时限准入检查，再处理纯已知缺失缓存结果。只有Runtime账本证明全部Reused、无Spawned/Refused，且结果均为fs.read、PathNotFound、negative_fact_reused=true、executed=false时才进入该路径。不能仅由一个生产者的文字或自报flag判定没有执行。

首个缓存批次提供当前缺失观察；同一Task/指令/world下继续重复，包括交替请求已知缺失路径，共享原有两次final-review额度，达到界限后发持久FinalReviewLimit并保持Task开放。不制造新工具调用、不改变Core审批、不退款决策或复核计数、不将未知效果当无进展。已创建文件会触发真正读取，显式当前任务根下的缺失读取和普通交互模式保持原行为。

回归覆盖重复与交替路径、新文件出现、显式根、交互默认、硬决策优先、review持久写失败、旧同Native检查点不退款、冷恢复不造新owner、取消及真实Core拒绝。生产接线为[actor/autonomy.rs](../../crates/agent-runtime/src/actor/autonomy.rs)和[新模型准入入口](../../crates/agent-runtime/src/actor/turn.rs)。受控脚本的重复情形从12轮决策预算兜底变为5次模型请求内停止，不能据此直接宣称真实GLM账单减少到某个比例。

### 可收敛的完整消费者路径

未知变更、失败、恢复和消费者顺序的保护没有放宽。新的ready缺口反馈标出/delivery及所需字段、所需延迟覆盖，并识别由另一检查调用引起的OpaqueStateChange，直接给出组合最终消费者策略。

再次审查补上了节点容量边界：已有六项未完成证据时创建第七个新id不可行，因此引导改为复用一个现有稳定id、退役冗余当前提案并保留历史。真实Actor测试覆盖两项与最大六项，先拒绝不完整报告，随后用一个准备动作、一个完整消费者报告取得ready；持久Task仍未自动完成，Core PASS或新权限也没有由计数报告产生。

[REPORT_GUIDANCE](../../crates/tool-runtime/src/tools/validation_report.rs)现在把counts与合法delivery字段放进同一完整例子，明确示例数字和准备call id必须替换为真实事实。例子由同一生产ReportCollector解析测试验证；真实Actor的模型入参也断言了完整示例、独立消费者提示及200/512短限制可见，孤立探针、声明scope、exit0和计数均不自动成为交付接受或授权。默认OperatorClosureOnly保持。

### 记录分析器

[analyze_timing.py](../../scripts/terminal_bench_pilot/analyze_timing.py)新增no_dispatch_count/no_dispatch_by_tool。显式未派发结果的簿记归other时间，模型重复请求仍计入模型区间；未知或模糊的缺失start不会静默计零。

原TB196完整60个结果、46次派发现在可直接输入CLI，不需审计层先过滤。得到14个fs.read未派发结果，模型1525.605秒、工具19.816秒、其他9.883秒，与原封存的正确分析一致。原封存文件未重写。[直接重分析](../../experiment-evidence/tb198-fix-test-review-20261104/timing-native-cli.json)保留结果。

## 实际验证与初次失败

| 检查 | 真实结果 |
| --- | --- |
| Windows自治集成文件 | 31项通过 |
| Linux自治集成文件 | 31项通过，包含最大六节点组合路径 |
| Runtime feedback筛选 | 14项通过 |
| tool-runtime报告parser | 9项通过 |
| tool-runtime task.manage | 9项通过 |
| 耗时分析器 | Windows/Linux各5项通过 |
| 搜索合成差分 | 132组，通过；另含并发快照、池隔离恢复和索引保护断言 |
| 恢复原规模数据 | 原Stage B16项和多词差分16组通过 |
| 最终真实Linux headless Native | 离线构建通过；真实Core/工作区/模型工具投影的本地HTTP反馈循环1项通过 |
| 原工具表面预算 | 4096预算和64-token余量检查通过；最终Windows Actor请求可见性通过 |
| 三个受影响库lib及自治集成目标严格Clippy | 通过，deny warnings |
| 选定Rust文件格式/相关diff/文档 | 通过 |

没有运行全仓单元或远端CI。contracts-autonomy筛选命令匹配0项，只作编译/筛选记录，不计测试通过数量；真实disposition schema行为由tool-runtime测试覆盖。所有测试脚本、日志和[汇总](../../experiment-evidence/tb198-fix-test-review-20261104/validation-summary.json)保留。

真实Native测试仅使用有界本地fake HTTP对端，不调用付费模型；[实际回环结果](../../experiment-evidence/tb198-fix-test-review-20261104/native-wire.stdout.log)通过，不代表真实GLM采用率。源码审查为选定路径的局部审查：完整读取了耗时分析器、索引准备脚本及全文分词/权重模块，围绕search_reviews、Actor批次准入/反馈、工具schema及相应测试读取相关函数和直接调用处；没有将检索命中或定向测试称为全仓完整读取。

初版搜索与耗时回归先失败后通过。集成Clippy还要求在await之前以词法块释放请求MutexGuard，已改成作用域结束并重跑通过，没有用allow抑制。首次负缓存用例把missing.txt明确写入当前指令，按既有规则应允许真实读取，修正为“推测路径”场景，同时单独保留显式根测试。新Windows消费者fixture的LF导致findstr失败，改为CRLF并先断言子进程成功后才检查报告，未削弱生产拒绝。上述失败记录没有记成全绿，见[纠正明细](../../experiment-evidence/tb198-fix-test-review-20261104/validation-corrections.json)。

本地探针只挂新工作副本和独立恢复数据，没有原卷、provider凭据或旧Native状态。复查还发现Docker --rm在stop确认后异步完成，初次临时卷清理返回1；已等删除完成并仅按tb198标签和“未被使用”证据移除自己的卷，原退出日志及[清理补偿记录](../../experiment-evidence/tb198-fix-test-review-20261104/probe-cleanup-resolution.json)保持。

最终名称冲突回归首次在Windows因docker不在PATH而未执行，保留为环境失败，不算缺陷复现；随后在Ubuntu实际复现DuplicateTable并修复，再跑132组全部通过。最终补丁、相关格式和文档检查使用最终字节重验，命令和真实退出码另存[命令记录](../../experiment-evidence/tb198-fix-test-review-20261104/command-record.json)。

## 再次审查后的剩余方向

1. 高密度或三个以上查询词在无法证明剪枝安全时仍回退完整聚合，正确性保持；更多数据分布和并发负载的性能仍需专门覆盖，不能把16组样本外推到所有查询。
2. 独立多节点opaque验证仍会互相失效。现在已有受测的单组合消费者路径；若要自动共享多节点观测，需要单独设计受信批次/依赖域，不应把进程自报read_only当证明。
3. 真实供应商/模型对新模板的采用、费用收益和重试/输出恢复流量没有本轮新付费测量。Actor的确定性边界已经验证，实际模型质量及订阅费用分别度量。
4. 更广Unicode全文检索等价性仍可以增加MySQL差分语料，本次针对排名、快照和已发现性能路径，不把这些测试称为所有全文检索边界都完成。

本轮已按修复→测试→复查完成已确认事项，并在复查中继续修了快照、容量引导、稀有词不足Top-K的性能和清理竞争。上述剩余方向是后续可继续推进的范围，用户对整个流程的授权保持，不为同一范围重复询问。

## 交付与证据保护

[生产修复补丁](../../experiment-evidence/tb198-fix-test-review-20261104/production-fixes.patch)相对于本轮保存的共享工作树起点；[应用增量](../../experiment-evidence/tb198-fix-test-review-20261104/candidate-repair.patch)、[原应用基线到新候选完整patch](../../experiment-evidence/tb198-fix-test-review-20261104/candidate-delivery.patch)及14文件工作副本可审阅。完整应用patch重新应用到原基线后逐字节一致，[验证记录](../../experiment-evidence/tb198-fix-test-review-20261104/patch-validation.json)保留命令。

复查新增的工具表面检查曾抓到长说明被压缩、完整工具集预算或64-token余量不足；已将关键限制前置到短描述并紧凑报告示例，保持原4096预算及余量，task.manage/context.manage及进程工具均可用。

旧TB196/TB197封存、原成绩、原候选和所有旧unknown均保持，没有重放或退款。原Core审批/effect/提交/恢复权威、RuntimeActor唯一编排、ContextEngine可替换接口和OperatorClosureOnly未改变；没有将新模板或统计结果升级为授权。后续阅读覆盖与残余限制见[再次审查记录](../../experiment-evidence/tb198-fix-test-review-20261104/post-fix-review.json)，本次最终核验见[完成记录](../../experiment-evidence/tb198-fix-test-review-20261104/FINAL_REPAIR.json)。
