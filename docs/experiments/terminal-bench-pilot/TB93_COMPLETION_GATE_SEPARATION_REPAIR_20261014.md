# TB93 后续首控制切片：持久关闭与业务推进分离 — 2026-10-14

状态：**本地控制切片已实现并验收，supplier0**。用户“继续”推进下一步设计中E1的最小控制修复；未新开付费窗，未恢复TB93、导入原候选/反馈、复活监督、扩额或改写旧成绩。完整目标树/依赖图与证据节点仍待后续切片实施。

TB93原控制链：6次完成门拒绝后completion_repair no_progress_steps6/terminaltrue；第80轮completion_finalization移除13项工具，而原交付尚缺六张业务表，决策/输入额度尚足。原成绩18项2通过16失败/reward0和原FINAL保持。仓库已有终态控制把持久关闭修复与全轮业务工具一起收口，本轮围绕这一触发修复。

## 实现及生产接线

当前typed blockers派生控制范围：OperatorClosureOnly、AcceptanceUndeclared、AcceptanceDeclarationStale仅限制持久关闭；若同时出现身份/任务/验证依据不一致、required context unavailable、RecoveryRequired、取消清理未完成、在飞或pending work等operator安全阻塞，保留原全轮控制。

在关闭权威缺口已经被拒绝后，真实每轮工具面只撤下task.complete，记录completion_authority_unavailable；其他业务MustSurface保持，缺失的其他必需工具仍拒绝准备。持久task requirement没有被清除或宣称满足。模型回包检查同样使用当前typed范围，旧terminal记录在关闭范围内不会再阻断业务工具；Core批准、effect身份、恢复和完成权威均保持。原3次同形拒绝/6步无进展阈值没有抬高；已授权模型关闭的真正修复循环仍按原界限收口。

新增公共TaskProgressView的可选typed completion_repair_scope，旧视图缺字段为unknown。Actor在当前readiness下派生它，prompt在原2048字符进展块头部优先显示短控制状态：关闭调用不可用，授权工作/验证仍受既有安全和预算门约束，普通final不关闭Task。768字符详细修复说明仍可省略，但关键控制不会随冗长债务块一起丢失。旧checkpoint的plan/text是兼容诊断，不能制造新控制或权限。

本轮12个Rust文件变动，以开工共享工作树为基线单独记录diff/SHA，未覆盖其他未提交改动。主要位置：agent-runtime task.rs分类、execution/state.rs scoped终态、actor/model.rs实际工具面和当前投影、actor/tools.rs回包检查、actor/turn.rs诊断、surface.rs单工具省略、prompt.rs短状态，以及contracts两个可选/诊断契约。

## 行为验收

先红回归实际得到业务读取0而非1；修后3次过早关闭提案后，授权读取仍执行，Task保持active、没有TaskCompleted。旧默认operator-only循环测试调整为撤下已知不可用关闭schema；真正模型有关闭权威但修复无进展的循环仍在原6步界限收口。所有operator安全blocker类别与旧terminal快照诊断均有对应回归，原件不提权。

真实Native→Core→broker→本地HTTP验证使用孤立临时工作区、精确argv前缀grants：先拒绝持久关闭，再实际写文件并精确读回，只有断言成功才输出有效positive报告；12段长上下文和真实窗口压力后每个请求仍有短控制语义及业务工具；通过公共--resume保持同Task，后继真实写入/读回报告亦出现，仍不提交持久Task。不是只检查formatter或schema存在。

Windows Contracts212/Core163/Runtime529通过1既有忽略，回合177通过1既有忽略，Native11；Linux212/163/531通过1既有忽略，回合177通过1既有忽略，Native11。两平台conformance16/11/5/3、相关包严格Clippy与fmt通过。新ELF76585656字节/SHAa7f329d87a8c00225af895e4632e8140a79a3c4718f2ff8dde9b9b0690373e3e，原题镜像networknone/read-only --help退出0。完整命令、结果和日志SHA保存在同名JSON及target/closure-business-gate-repair-20261014。

首轮Native发现request6控制说明被整块省略，保留红日志并补typed头部投影；新增公共字段的一处显式构造漏填、Windows CMD夹具引号导致自然exit7、needless-borrow及仅排版检查失败也全部保留。CMD夹具改用明确匹配和报告文件，未为这些夹具故障改进程权限/原参数规则。最终子断言报告被真实观察，不用进程exit0或文件存在代替成功。

## 范围与后续

396旧报告/证据与524份TB93冻结源码副本逐SHA保持；旧ELF/plan/原题/裁判和unknown不改写。tb70至tb75含tb72-coding七项仍PAUSED，tb76至tb93删除未复活。

这证明本地控制修复、实际接线、恢复兼容与安全回归范围，不证明新付费业务通过、长期自主成功、因果降本、clean-source main或完整CI。Native外部取消ACK没有因此变成已修事实。下一步按设计继续E1节点/依赖/证据身份和E2当前原始必要信息装配；本轮停在已验收控制切片，不自动追加收费测试。
