# 长任务收敛与证据投影修复 — 2026-10-05

状态：**COMPLETE_OFFLINE**。用户本次要求“找到根本问题并优化解决”，随后要求“顺便清理一下磁盘”。本片完成四个实际边界的生产接线与本地回归，供应商生成0、未启动后继付费窗口。原TB71 reward0/18断言13通过5失败及原候选、题、裁判、取证保持；其cold-write业务质量没有被本地测试改写。

## 输入收敛断层及真实反例

原预裁剪用空MaterializedContext和固定512token render margin选择协议历史keep。Context随后返回的external目录、required-miss提示及正文恢复可能增加真实渲染成本，旧final循环只减items/foreground/optional schema，不能再缩短仍完整的旧协议exchange。原TB71末270层账historical873/restored5352/turn24227，第271估算34410>34406；这不是取得完整原wire或原checkpoint恢复验收。

真实Runtime/Core/SimpleContext回归经真实GC产生30个external refs，其真实序列化估算1230tokens。固定7000字符观察、8192窗口/1024输出预留，旧实现第三次模型后InputBudget RED；新实现同预算16个决策自然final GREEN。没有为873数字制造装饰器，明确只复现相同额外渲染开销类。

生产 `actor/model.rs` 的private ModelRoundPlan保存本地重preview计数；实际最终输入超限或明确required BudgetExcluded时，最多3次依次少留一个完整exchange、减半、0。检查所有call/result配对，不能收拢不完整/未settled组。每次沿原materialization operation/generation/cancel通道重新计算Context预算、visible body identities/windows，只ACK最后frame。原TurnFrame、原指令、Core effect/recovery权威、预算与决策额度保持；这是本地preview，不是模型/工具重试。单独的失效/不存在正文不触发，仍不可约时诚实InputBudget。

7个真实行为回归覆盖目录额外成本、5000字符Pinned required体、正常每决策一次物化、不可约0供应商/工具调用、preview取消join后同Task继续不重发工具、Context失败RecoveryRequired，以及keep变化后的范围/最终ACK。每个实际请求与同surface revision Ready报告计数一致；16 ModelStarted/usage/ACK不因preview增加。

## 按实际范围修正读取归因

旧classifier把descriptor+path/digest Read事实直接解释成protocol-checkpoint-body-missing，没有证明这次请求范围在旧协议结果中完整产出。真实builtin/Core/SimpleContext第一轮L1–10、下一轮ACK只证明L1–10、模型读L5–20时，旧实现把新L11–20叫协议缺失，RED已到行为断言。

新 `execution/classify.rs` helper从live TurnFrame的完整旧native窗口取samepath/revision区间union，排除最后AssistantToolCalls之后当前未ACK batch，最多16unique窗口。只有这份范围证明才可进入ProtocolMissing，否则保持descriptor/needs-revalidation。model-facing tail checkpoint不抹去live metadata，legacy facts=None仍可保守读取native window。当前BodyVisibleCurrent依然由Context当轮实际ACK/range证明；旧结果范围不额外证明历史模型完整消费。

真实integration2、classifier15（新增4边界）、原exposure1/紧预算feedback2均通过。没有改cache供给、Context storage、IO、授权或完成语义，没有硬禁新范围/复核或所有重复读。原TB71 41条该motive中只有8条有完整历史union，33条不能证明此前完整产出；这是只读补充审计，不改原日志、不证明GC损坏，也不宣称45条ACK-visible重复行为已减少。

## 既有验证状态保持可见

审计确认recipe table→dispatcher→host policy→compose resolver→Core/Runtime proof接线存在，普通process退出/GET/py_compile不mint可信PASS；task.manage不能改goal/criteria/proof。没有recipe是既有权限边界，typed_verification0本身不是故障，domain表空也不能推断无TaskScoped recipe。

实际缺口是ExecutionState已有NotRun/Pending/Current/Stale/Failed，view只输出current verification字符串；空列表在普通模型帧省略，多个不同状态消失。真实Runtime/Core/SimpleContext无recipe首ModelRequest状态行0、预期1为有效RED。

Root统一contracts新增可选 `VerificationProgressView`（五态/current_exact_pass bool），state.view从已有validity与trusted_verification_identity导出；prompt固定状态行与header共同计入原2048 Unicode预算，先保留这个当前Runtime事实。旧serde缺字段仍None/未知，不造NotRun；不创建recipe、不加自动probe/完成阻塞或验收权限，不把是否有空domain表作为availability。

4个真实integration通过：NotRunfalse、实际普通process与伪metadata不能生成ExactPASS、真实read→host exact验证Currenttrue→write Stalefalse、host失败Failedfalse。Root另验Pending空列表、5态极端预算/Unicode、serdeNone roundtrip及无证据生成；测试任务均未持久完成。宿主verifier为离线fixture，不证明应用cold-write或全范围通过。

## usage包装后的诊断label

`provider-openai/retry.rs:512` 以前直接match外层FailedWithUsage，已知MalformedToolCall显示unexpected retryable error。现只读迭代解包用于label。有效RED1pass2fail、GREEN3pass，新增2行为例验证单层/嵌套、format/transport、raw不可重试、完整/部分/缺usage及混合credit。

retry_class、共享failure_source、usage policy、许可门、尝试上限和账不改；原仅剥一层导致不获准重试的嵌套形状仍不获准。Windows provider完整lib183通过，包含strict relay/缺usage禁止格式再发/逐attempt归并。

## 最终检查、先前失败与限制

- Windows完整Runtime+contracts+conformance+CLI：exit0，33 harness结果段汇总1227 passed/2 ignored；provider完整lib183来自独立命令，分开记录。
- Linux同上加provider：exit0，35段汇总1412 passed/2 ignored。这些是harness和，不称unique test或全workspace测试。
- Windows workspace all-targets Clippy `-D warnings` exit0；Linux Runtime/contracts/provider/CLI all-targets Clippy exit0。workspace fmt/diff检查通过，文档检查在最终保存后执行；没有remote CI/new ELF/paid benchmark运行证明。
- 新行为tests共23；忽略的长时例与冻结TB70诊断沿原定义保持。

初次完整检查的两个既有fixture更新均保留原断言：actor budget预期手造帧漏新增状态行，差14token，补真实初始NotRun事实而不松Context remainder/no-double-charge断言；settlement fixture只在第3次materialize返回required体、第4preview凭空消失，改为阈值之后持续相同item_id的必需体，保留degraded/无TurnCommitFailed/3实际发送/无SETTLED/计数精确，并增加4–6preview界。两端exact复验通过。新增测试迭代器lint按rfind整改，无allow override。首次fail日志保留。

Windows一次编译遇NoSpace，Linux一次WSL意外停止导致未完整结果，均未计通过；保留日志/工具输出后重新完整检查最终exit0。随后只调整test迭代器惯用法/注释，预算7例再GREEN。共享main/HEAD50bccd2086bb7a6cce6adb7638635bb74440f027不变，没有暂存/提交；其它既有dirty改动保持。

原TB71的29个最终原件摘要再次全匹配，tb70/tb71监督仍PAUSED；原旧unknown/恢复状态不重放清账。框架边界与可见性修复不等于模型已能通过原cold-write业务，仍未运行新的正式测评。代码审查为所选生产边界及直接调用方的局部审查，真实运行验证范围按上述fixture/package列出，没有全workspace逐行源码审查。

## 磁盘处理与自动审查边界

D盘曾因编译耗尽。已核精确target/debug/incremental全普通files/reparse0；递归删除被自动审批审查拒绝（仅blocked by policy，无具体原因），用户随后明确磁盘清理后再次删除仍被拒绝。没有换工具强删。

先以已验证的native PowerShell精确缓存路径将64341文件/24750451436bytes保留迁移到 `C:/Users/Ye_Luo/.codex/tmp/context-agent-compiler-cache-20261005`，使D恢复空间；随后NTFS压缩保留全部内容，stored13724739077bytes，文件数据减少 **11025712359bytes / 11.03GB**。

独立只读FileID审计识别D/debug/deps 2502独立普通files/43482945060bytes/reparse0；主要219旧生成exe约40349763880bytes，build去重仅112896889bytes，未把hardlink按名字重复计空间。Windows检查完成后，对精确 `target/debug/deps/*.exe` 做NTFS压缩；完成时包含新编译共220exe，40513907700bytes存为16626397184bytes，文件数据减少 **23887510516bytes / 23.89GB**。10个外部hardlink入口字节同样保留。

合计文件数据占用减少 **34913222875bytes / 34.91GB**，不称同数值的卷空闲精确变化。最后快照C空闲约153.59GB、D约36.58GB；缓存保留而未删除，压缩对后续使用可能增加CPU解压成本，可逆。本次验证使用临时Cargo incremental=false配置，未改全局config。原测评/ELF/controller/plan/grant/账本/checkpoint/journal/取证、SDK、下载和其它项目不在操作范围。

全部最终源码摘要、命令日志摘要、计数和磁盘字节记录在同名JSON及 `target/long-task-convergence-repair-20261005`。原TB71最终报告保持原结果。
