# TB211：真实编程、更正恢复与 Unicode 复测

2026-11-06，分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。用户明确允许使用现有供应商额度边测试边调整。本轮使用两次独立有界实测：先发现代码和工具契约缺口，再加强验收并重新验证。

最新实际结果：DeepSeek Flash 用 26 次模型请求完成一个三模块 Python 项目的实现、需求更正、自建测试修复、宿主验证和 Core 持久关闭。32 项公开测试、217 项独立检查、5 个追加 Unicode 用例全部通过；同一 Task 在阶段间恢复后预算连续，完成后再次恢复仍为 Completed。仍发生一次工具名拼写错误和两次公开测试失败，均由 agent 自行恢复，不称全程无错误。

## 实际任务及边界

场景为受控 NDJSON 服务延迟汇总项目，agent 真正使用原生 fs.read/fs.write 修改 `rollup/parse.py`、`rollup/report.py`、`rollup/__main__.py` 和 `tests/test_agent.py`，通过固定 verify.run 配方执行 Python。没有人工改写模型候选。

第一阶段实现解析、分组与 CLI，固定 baseline 校验通过后，模型按任务说明报告 needs_user_input。宿主捕获公开 checkpoint，按运行前冻结的脚本模拟用户更改 README、公开测试和样例输入，然后恢复同一实例、提交第二阶段需求。更正包括 Unicode NFKC/strip/casefold、去重冲突、整数最近秩 P95、错误时保留已有输出以及同路径拒绝。

第一阶段的 Task policy 明确为 OperatorClosureOnly；第二阶段由宿主按预先授权切换 EvidenceRequired，固定最终 criterion 仍由 Core 校验。Actor 的显式完成目标不替代该权限转换。决策、截止时间、run owner 没有因 checkpoint 或阶段变化重置。

每次只授权四个模型写入路径与三个固定校验 argv；没有任意 shell 或网络工具。两次实测各有独立 Task 和工作目录，旧 Task/结果未被复活或改写。这里是有实际文件和解释器执行的受控代码项目，不是原数据库迁移题或任意长期项目的质量证明。

## 原实测发现与调整

原阶段通过 30 项公开测试及 210 项独立检查，并生成 verified CompletionRecord；追加读取交付代码和行为探针后仍发现五个反例：

| 反例 | 原行为 | 强化后的复测 |
|---|---|---|
| JSON 字符串中包含 U+0085 | 解析 API 接受，CLI 用 splitlines 拆错并拒绝 | API/CLI 均接受 |
| JSON 字符串中包含 U+2028 | 同上 | API/CLI 均接受 |
| JSON 字符串中包含 U+2029 | 同上 | API/CLI 均接受 |
| 应忽略的字段包含字面 U+FEFF | 全行扫描误把字符串数据当 BOM，API/CLI 拒绝 | 按忽略字段规则接受 |
| 流开头连续两个 BOM | API 拒绝，CLI 与解析器各去掉一个后错误接受 | API/CLI 均拒绝 |

原始 210 项通过记录保持，新增反例单独记录在 [unicode-framing-probe.json](../../experiment-evidence/tb211-coding-revision-runtime-20261106/unicode-framing-probe.json)。加强后的独立校验器在未改动的原候选上实际失败。第二次实测使用新身份、初始脚手架和冻结的强化要求，候选由模型重新生成；最新交付的同五个探针全部通过。

另外，原实测出现一次 task.complete 摘要超过 2000 字符的拒绝。生产工具此前只描述“bounded”，未把现有上限写入 schema。本轮在 `crates/tool-runtime/src/tools/task.rs::TaskCompleteTool::spec` 声明 `minLength: 1`、`maxLength: MAX_COMPLETION_SUMMARY_CHARS`，并提示简述结果和验证、详细说明放正文或制品。执行层和 Runtime 原有非空、长度、证据与权限校验保持。第二次实测只调用一次 task.complete，818 字符摘要成功；单次样本不足以证明错误率的因果下降。

补强了 TB210 长链回归：不只检查 Ready 拒绝的布尔 metadata，还断言拒绝来自显式已验证完成目标，避免版本错误等其他分支抢先满足断言。

## 真实执行与成本

固定 DeepSeek Flash / Chat / non-thinking，每请求输出上限 4096。原总界限为 64 请求、2M 输入（含 unknown 保守预留）、262144 输出、15 分钟 agent/20 分钟 host。首次使用 28 请求；第二次仅使用原剩余 36 请求、1480481 输入、240568 输出和剩余时间额度，实际使用 26 请求。

| 实际事实 | 原阶段 | 强化复测 |
|---|---:|---:|
| 模型请求 | 28 | 26 |
| 工具结果（含拒绝/复用） | 44 | 45 |
| 原生文件写入 | 11 | 12 |
| 最终公开测试 | 30 | 32 |
| 独立最终检查 | 210 | 217 |
| 追加 Unicode 探针 | 0/5 | 5/5 |
| 工具失败结果 | 3 | 3 |
| 模型输出触顶 | 1 | 0 |
| 持久已验证完成 | 是，原验收范围 | 是，强化验收范围 |
| 总任务耗时 ms | 111115 | 100647 |
| 输入 / 缓存输入 token | 519519 / 341760 | 498492 / 314240 |
| 输出 token | 21576 | 17608 |
| 缓存输入比例 | 65.78% | 63.04% |

原阶段的工具失败包括两次公开测试失败和一次摘要超限；第 15 次模型响应输出达到 4096 上限，调用返回带已知用量的错误，Runtime 发出有界较小输出指导后继续下一决策。该调用的 15359 输入/4096 输出及 9472 缓存输入已落账，缓存诊断的 failed_attempts=1 与它对应，不能误称网络失败或未知用量。

强化复测的工具失败是 capability.manage 请求不存在的 `verify_run` 一次，以及两次公开测试失败。模型改用真实工具名并修正自己的测试，最后通过；原生成实现里五个已知 Unicode 反例均消除。原阶段一次相同验证被安全复用，metadata 为 executed=false；不把它当成第二次实际 Python 执行。

两次合计 **54/64 请求、1018011 输入、656000 缓存输入、39184 输出**。54 个最终 HTTP 请求摘要与 relay 逐项一致，54 个 Core 主模型用量事件与账本一致，unknown=0，重发=0；两个账本均 closed/active0，宿主 exit0。按 2026-11-06 核对的[公开峰时费率](https://api-docs.deepseek.com/quick_start/pricing/)统一估算，两次合计约 $0.15956，强化阶段约 $0.07829；不是账户账单。

由于验收范围、模型生成代码和错误轨迹发生变化，这不是同条件随机配对实验。本轮不声称供应商缓存命中率提升；观察比例实际略降。任务耗时和输入量虽减少，也不能把全部差值归因于 schema 改动。

## 恢复、版本及完成证据

每次任务内部在 phase 1 → phase 2 保持相同 TaskId/run owner，截止时间、总决策上限不变，已用决策连续。原阶段决策 10→28，强化阶段以实际 checkpoint 为准记录；不会因阶段转换重新获赠预算。

强化阶段对 README、公开测试、样例三个外部更改文件都产生了完整 fs.read 观察，native revision 分别等于更新后 SHA。原阶段只有公开测试和样例有新版本文件读取证据，README 的更正文本同时由普通用户消息提供；没有给原阶段补造重新读文件的记录。

完成依据同时包括 TaskCompleted durable event、checkpoint 中的 verified CompletionRecord、当前 verification/criterion coverage，以及真实存在且摘要匹配的最终响应/验证制品。公开同实例恢复后 Completed 保持，再次续行旧任务被类型化拒绝且无新模型调用。最终四个交付文件的字节与最后一次成功原生 fs.write 的内容一致。

完整审计见 [live-audit.json](../../experiment-evidence/tb211-coding-revision-runtime-20261106/live-audit.json)；最新候选位于 [segment-1/scenario/workspace](../../experiment-evidence/tb211-coding-revision-runtime-20261106/segment-1/scenario/workspace)。原候选、额外失败、两份账本和旧可执行文件分别封存。

## 免费验证和审查范围

Windows/Linux 各 7 项相关 Rust 检查通过：三项代码更正/策略/失败完成集成，两项任务提案边界，两项长链完成。针对改动的严格 Windows Clippy 通过；格式、文档检查、精确补丁重放及原证据摘要验证见 validation.json/FINAL_REPAIR.json。没有运行全仓测试或远端 CI。

```text
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_checks.py windows fixture
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_checks.py linux fixture
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_checks.py windows summary
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_checks.py linux summary
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_checks.py windows closure
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_checks.py linux closure
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_followup.py --prepare
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/run_followup.py --run
python -X utf8 -B experiment-evidence/tb211-coding-revision-runtime-20261106/analyze_live.py
```

完整读取两次候选的三个实现模块、私有校验器、本轮新增编排夹具及修改的任务工具函数；对大 Runtime/Provider 模块仅阅读直接调用及相关诊断路径。自建测试源为完整/局部混合阅读，正确性另由不可由模型改写的私有校验器和追加探针支撑。没有把静态代码观察称为全仓审查，也没有把原 210 项通过当作穷尽正确性。

免费阶段保留了夹具的编译类型/借用错误、脚本模型版本号错误、阶段策略定义调整和长链精确拒绝断言的初始失败。它们发生在真实调用前，不归因于模型或生产修复收益。

本轮到此满足所选验收。后续优先项是工具名拒绝的精确候选反馈、长代码输出的按预算拆分，以及更大真实项目的缓存变化归因；当前仍只能证明声明场景和规模，跨进程自治预算接续及无故障执行未被证明。
