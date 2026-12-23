# 同回合调查延续与跨任务经验

2026-12-24 · 基线 `main` 的 `5ec200a7` · [配置](../../CONFIGURATION.md) · [离线结果和源码摘要](CONTROL.json) · [真实模型逐次记录](LIVE.json)

**保留实验开关，默认关闭。** 在固定旧题、两份候选、核验选择与补读动作的条件下，最终版本四次交付共答对 12/16 个场景，对照为 0/16。此前两个版本也完成了提示传递，两个版本的场景成绩仍为零。新任务里观察到模型查询项目记忆，尚无可靠的自主保存或质量提升证据。

## 1. 补读时保留什么

[上轮最后一对](../reconcile-20261223/REPORT.md)中，模型决定重新读取 `render/rates.py`。原程序的第 5 次请求有分歧、条件表和临时草稿，第 6 次看到同一版本的完整原页后，反例已退出，完整旧草稿又出现。按原动作和旧答案回放，两个请求分别为 21,008 和 19,368 字节。使用旧答案复现只验证请求形态，成绩另由真实模型交付。

- [状态与消费](../../../crates/agent-runtime/src/actor/evidence_review/follow.rs)在本回合记录父请求号、原问题摘要、原草稿位置、调查操作和未决编号。只有当前父请求实际消费后，单独一次经准入、成功且覆盖范围匹配的原生读取才能延续。最多两次补读，不建立新任务或重启状态，不增加子模型决策。
- [动态投影](../../../crates/agent-runtime/src/actor/evidence_review/challenge.rs)从原稿重建保留字段。两份候选、条件、操作数来源、单位核对要求和原始行号继续可见。实际分支和单位仍需模型确认。每次重新核对原问题、任务与指令版本、调查身份、草稿摘要、文件版本、原文和范围。外部数据保留用户角色。
- [预算和证据](../../../crates/agent-runtime/src/actor/model.rs)对最终请求重新计价。最多 2,048 字节。空间紧张时先试只含主要分歧的完整视图，仍装不下则恢复原稿与原计费。不会挤走必要原文来容纳该提示。最终交付继续绑定相关页面。
- `FOCUS_AGENT_ANSWER_REVIEW=follow` 配合 `FOCUS_AGENT_CONTEXT_CHOICES=1` 时，可用 `fs.read.review_fields` 指定保留顺序或传空数组放下。显式缩小后不会自动加入其他分歧。未启用选择时，同版自动延续的固定回放保留原有工具定义。

[离线控制](../../../scripts/review_focus_loopback.py)复核了 13 条路径。包括无补读、只读单页、顺序缩小、放下、重复编号、到期、未提供选择、读取失败、多工具批次及换版。脚本逐字段还原原稿并核对不同条件的来源。另一个依赖换版时，旧判断退出。继续提供旧答案触发原有的拒绝交付，重新读取变化文件后能交付，旧判断没有复活。最初测试把这个保护场景误写为一次成功交付，已改为分别验证拒绝和恢复。

## 2. 相同补读动作下的真实交付

每轮四对，先后顺序交替。固定原题首批读取、错误草稿、盲算、调查选择和补读 `render/rates.py`，第 6 次请求起交给真实父模型。工具和输入前缀、参与比较的字段与独立请求分别核对。运行时仍有动态标识。每个场景要求数值及引用都满足[原裁判](../../../scripts/subagent_research_trial.py)。每个模式从 0/16 出发。表中只计实际转发。

| 版本 | 答对场景 | 整题通过 | 双方原先都错的点数最终正确 | 耗时正确 | 请求 | 输入 / 其中命中 / 输出 token |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| 首轮原模式 | 0/16 | 0/4 | 0/12 | 0/16 | 4 | 24,278 / 18,432 / 748 |
| 只延续双方都受质疑的三项 | 0/16 | 0/4 | 12/12 | 0/16 | 4 | 25,108 / 17,408 / 748 |
| 第二轮原模式 | 0/16 | 0/4 | 0/12 | 0/16 | 4 | 24,260 / 18,432 / 748 |
| 再列出其余核验值，草稿仍留旧值 | 0/16 | 0/4 | 11/12 | 0/16 | 4 | 26,012 / 17,408 / 748 |
| 最终轮原模式 | 0/16 | 0/4 | 0/12 | 0/16 | 4 | 24,270 / 18,432 / 748 |
| 补读时将已核验的矛盾字段一起移出 | 12/16 | 3/4 | 11/12 | 12/16 | 4 | 25,966 / 17,408 / 857 |

首轮 Windows 程序摘要前缀为 `63691e89955a`，第二轮为 `44480a98cc21`，最终为 `c029ea051129`。初次复核仍须有两份候选都受质疑才启动。最后一版在模型决定补读后才纳入另外五项有独立数值依据的矛盾字段。保留不受质疑的中间量和来源。没有把任何计算值写入交付内容。

最终补读后请求为 20,757 字节，相比原组增加 1,389 字节。四次实际请求多用 1,696 输入和 109 输出 token，少命中 1,024 输入 token。最后一次新模式仍沿用了全部四个错误耗时，只改对了两处点数。前两次试验的失败样本促成了调整，三轮均反复使用同一个旧问题，缺少独立新题泛化证据。

另做六次开放决策，分别在三轮中从补读之前交给真实模型。六次均未主动指定 `review_fields`。这组不计入固定补读对照。不能把脚本的主动选择计作真实模型采用。

## 3. 新任务是否真的用到了经验

[调查记忆](../../../crates/agent-runtime/src/actor/project_memory/investigation.rs)使用既有 `task.notes decision`、`project.memory`、项目索引、检查点与授权通道。开启自主记忆及 `FOCUS_AGENT_DECISION_NOTES=investigate` 后，初版以至少两批读取且四个不同原页完整可见作为提示门槛。这是筛选多步调查的试验条件，不能准确估算调查难度。新指令或原生观察与已发布记录匹配时，可以提供精确检索参数。模型可自行决定是否检索。索引提示不含笔记内容，发布权限及版本核对不变。

[新题](../../../scripts/investigation_lesson_loopback.py)分四个模块。豁免时立即返回零。其余输入先由毫秒向上取整到秒，扣除 60 秒并以零为下限，再向上取整到 30 秒计费块。初始价格为 11 加每块 7，换版为 17 加每块 5。前一个任务只问两个输入。后续使用全新命名会话和五个不同输入，初次请求中检查没有带入旧指令、旧题输入或已发布正文。预期值分别为 `[0,11,18,32,18]` 和 `[0,17,22,32,22]`，另以离线夹具独立复算。

两个平台各 10 个脚本场景均通过。只保存、跳过和拒绝发布时，不会向新会话暴露私有笔记。批准发布后，新会话通过精确 ID 查到 `sources_unchanged`。调价后同一条记录标为 `source_changed`，变化路径为 `kiln/tariff.py`。脚本的正确答案用于走通接口。首版夹具为合成项目预授了写入权，未触发预期的拒绝。查明原因后，去掉预授权，在新项目中通过交互审批分别测试允许与拒绝，未修改产品的审批规则。

### 实模保留与检索

仅在隔离合成项目中由夹具建立一条有四份原始依据的笔记并单独批准发布。真实模型没有获得自动发布授权。四个提炼样本固定前四次读取，随后让模型自主选择。新会话从第一次决策起全部交给真实模型。对照给出原有的判断笔记功能和相同工具。新模式另提供调查提示及相关项目记录入口。严格要求直接返回整数 JSON 数组，带其他文字或 Markdown 围栏的答复也记录为未通过。

| 条件 | 完成交付 | 整批严格正确 | 实际转发 | 输入 / 其中命中 / 输出 token |
| --- | ---: | ---: | ---: | --- |
| 调查原模式 | 2 | 1 | 6 | 34,886 / 25,344 / 586 |
| 调查新模式 | 2 | 0 | 4 | 22,364 / 12,288 / 532 |
| 新任务，项目无记录 | 2 | 0 | 9 | 46,664 / 34,048 / 519 |
| 新任务，有记录，原模式 | 2 | 0 | 22 | 115,054 / 83,712 / 1,535 |
| 新任务，有记录，新模式 | 1，另 1 次中断 | 0 | 4 | 21,525 / 16,128 / 492 |
| 调价后，原模式 | 1 | 0 | 5 | 24,544 / 19,200 / 444 |

- 新模式两次出现保存邀请，均未主动写入。原模式有一次返回正确数值但多了代码围栏。
- 有记录的新模式中，成功交付的一次使用文本查询命中有效来源，随后仍读完四个文件。答复为 `[0,18,18,25,11]`，仅两项位置正确。无法声称模型使用了提示里的精确 ID，或已减少调查成本。
- 另一次模型产生包含本机用户名的绝对路径。工具拒绝读取，项目搜索仍返回匹配。下一请求在本地测试转发边界被拦截，外层一条用量状态为未知。内层只有一次可确认的真实转发，查询结果未被后续模型消费。该样本保留为未交付，没有重试或退还额度。后续只运行原计划中其他独立会话。
- 记忆试验预设 52 个转发位置，记录 50 次真实转发和 1 个保留位置。剩余额度低于预设的 5 次启动门槛，调价后的新模式没有启动。调价处理有本地双平台证据，实模对照缺一臂。跨会话采用率、计算正确性、长期质量仍待验证。

## 4. 核账与回归

使用本机 Magpie 的 `opencode-zen-free/deepseek-v4.1-flash-free` 路由。核对了 82 次真实转发的唯一响应 ID 摘要、请求记录和用量，共输入 467,618 token，其中缓存命中 326,144，输出 10,273。可核对的网关记录均报告免费且金额为零。本地未决记录单列，不代入零或推算费用。回放响应保留在决策预算中，未计为真实转发。反复使用同一问题与路由，无法由此推断缓存节费。

每次使用 10,240 上下文窗口、24 次决策、一次自主复核、累计 300,000 输入及 50,000 输出 token 的原有上限。三轮补读试验各自另有至多 20 次真实转发的合计上限。记忆实测使用首轮程序，后续调整仅针对答复复核。最终程序再次验证了记忆接线。没有安排自动续跑。

Windows 隔离副本排除共享工作树原有改动，核对主线 6,931 条编译相关路径和本轮 11 个 Rust 文件、3 个脚本。Windows 分阶段 Rust 目标去重共 1,250 通过、7 忽略、0 失败。最终重跑工作区格式、Clippy、Runtime 库及 Compose 的库与四个集成目标。Ubuntu 另跑新增的三项定向测试。两系统 13 个补读和 10 个记忆场景的行为一致，保留不同的平台前缀和请求大小。Windows 通过上一版选择性复核回放、21 项 Python 测试及新增脚本静态检查。未运行全部工作区测试或托管 CI。

命令在主线归档加本轮变更的副本中执行。`$run` 为本次临时目录，`open.exe` 为最终构建的 `agent-session`。以下三个 Python 入口均为本地回放。

```powershell
cargo build --locked --offline -p agent-tui --bin agent-session -j 3
cargo test --locked --offline -p agent-runtime --lib -j 3 -- actor::evidence_review::follow focus_prefers_a_compact --test-threads=2
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session -j 3 -- --test-threads=2
python -B -X utf8 scripts/review_focus_loopback.py --binary $run/open.exe --output $run/open-control
python -B -X utf8 scripts/investigation_lesson_loopback.py --binary $run/open.exe --output $run/open-lessons
python -B -X utf8 scripts/reconcile_review_loopback.py --binary $run/open.exe --output $run/previous
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 -m unittest discover -s scripts/tests -p test_project_memory_pair.py
uv tool run --offline ruff check --no-cache scripts/review_focus_loopback.py scripts/investigation_lesson_loopback.py
python -B -X utf8 scripts/doc_consistency.py
```
