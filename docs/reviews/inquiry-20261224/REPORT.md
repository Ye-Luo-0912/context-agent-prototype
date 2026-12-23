# 调查续接、记忆规则检验和子调查进度

2026-12-24 · 主线基线 `cab596f0` · [使用说明](../../AGENT_RUNTIME_SESSION.md#保存待查问题并在恢复时复核) · [本地回放](CONTROL.json) · [实模交付与用量](LIVE.json)

**保留实验选项，默认关闭。** 模型可以跨重启保留一个尚未解决的问题。项目经验可以提供带条件的算术结果。独立调查返回时，父模型能区分看过的原文和实际收到的分析。本轮仅有正确规则组两次完全答对，尚不能证明模型会自主积累经验或在复杂任务中稳定提高质量。

## 1. 保留问题及其证据

[上轮](../investigation-follow-20261224/REPORT.md)延续的是同一回合内最多两次补读。现在可通过 `task.notes` 的 `op=plan` 明确保存任务私有的待查问题，记录疑点、下一步检查、停止条件以及 1 至 4 个本回合实际可见的完整文件版本。与普通任务笔记共用 ID、修订号、存储限额和检查点。没有新任务队列、自动子调用或自动关闭。

- [写入](../../../crates/agent-runtime/src/actor/task_notes.rs)复用准入操作、工具快照、完整原页可见性、写前版本检查和持久回执。保存的调查只能通过同任务的笔记通道读取。发布请求即便经过审批，仍不能把待查问题直接变成项目经验。
- [恢复](../../../crates/agent-runtime/src/actor/task_notes/inquiry.rs)核对当前笔记头、任务、指令版本、输入标识和摘要。遇到多条候选时只选唯一明确聚焦的记录。换版或无法确认时提示缺口，隐藏原计划。放入后台后停止专门提示，不删除记录。原指令修改或旧版本被替换后不会继续自动带出原调查。
- [取消回归](../../../scripts/inquiry_loopback.py)在笔记检查点完成后，趁一个合成文件写入等待审批时取消回合，核实取消事件和文件未写入。重启并继续同一任务能看到第 1 版。另一个问题的子研究不继承本题的覆盖关系。再次改题后，旧问题和交接均不再出现。未确认保存的思考内容没有恢复保证。

## 2. 使用有反例的记忆

[规则契约](../../../crates/agent-contracts/src/task_notes/plan.rs)限制为 1 至 8 个整数步骤、2 至 6 个样例。运算含溢出检查，整除要求正除数。普通分支至少两个不同输入，若有提前返回还需一个对应样例。持久化检查只能发现自相矛盾，不能证明规则符合源码。

[条件计算](../../../crates/agent-runtime/src/actor/project_memory/calculation.rs)只在本次完整查询返回唯一、当前适用的来源型记录，且用户明确给出同单位结构化输入时工作。检查实际入包的查询输出和依赖，重查全部来源版本。输入有歧义、版本不符、证据不足、输入输出单位不同、只取摘要或算术越界时不产生数值。该路径没有执行工作区代码。

### 首轮发现的反例

原始规则先按豁免标志提前返回，否则将毫秒向上取整至秒，扣掉 45 秒并以零为下限，按 15 秒一块向上取整。基础费用 9，每块 4。另有换版费率，基础费用 13，每块 6。题目覆盖豁免、门槛前后和多块边界。两份源码的预期答案都在独立夹具中核过。

错误记忆把第一步替换为向下取整，普通样例只给 45,000、46,000 毫秒。两种取整对这两个样例完全相同。首版 Runtime 给出错误条件结果，两次父模型最终值都与这组条件结果逐项一致。例如 45,001 毫秒报 9，实际为 13。

改动后对每个除数大于 1 的取整步骤单独反转方向，重新计算到最终输出。若所有普通样例仍无法区分，改发 `memory_check_gap`，仅列步骤编号，整批不提供推导数值。之后的截断或保底值导致最终输出相同，也不能计作区分证据。记录和原有样例仍可检查。这项保护针对取整歧义，无法排除费率写错、漏分支或多个错误相互抵消。

### 同题两轮结果

两轮各自使用新项目与命名会话。不同模式各做两次，交换先后顺序。由脚本先保存并明确批准发布一条合成规则，固定四份读取和一次完整搜索。真实父模型从下一次决策开始自行行动。`investigate` 为对照，`inquiry` 为新模式。两个模式的工具定义与提示存在差异。观察到的成绩反映整种配置。每次只接受精确的七键整数 JSON 对象，代码围栏、额外文字或结构不符按整批零项计。计量只含实际转发。

| 阶段 | 条件 | 原模式正确项 | 新模式正确项 | 原模式 / 新模式请求数 |
| --- | --- | ---: | ---: | ---: |
| 首轮 | 正确规则 | 10/14 | 14/14 | 4 / 4 |
| 首轮 | 样例无法暴露的错误取整 | 10/14 | 8/14 | 4 / 4 |
| 首轮 | 费率换版 | 5/14 | 3/14 | 4 / 5 |
| 增加取整保护 | 正确规则 | 11/14 | 14/14 | 4 / 4 |
| 增加取整保护 | 样例无法暴露的错误取整 | 10/14 | 10/14 | 3 / 3 |
| 增加取整保护 | 费率换版 | 10/14 | 10/14 | 9 / 4 |

复测的正确组两次都返回正确整批，原组两次都仍有错误。错误组两次都提示了第 1 步缺口，换版组两次都没有沿用过期算式。两组都仍有四个输入判断错误。对照本身也有显著波动，不能把两轮之间的差值解释为稳定收益。

首轮另有两次无已发布记录的项目试验，四份读取后让模型自主决定是否保存。两次均未写入，共答对 3/14 项。检索试验里的已发布笔记均由夹具创建，不计作主动采用。未重复执行上轮未决的请求。

## 3. 父子模型共享哪些事实

[读覆盖计算](../../../crates/agent-runtime/src/research.rs)使用已获授权的子读取区间和原文件摘要。仅在父模型明确委派相同问题后，子模型才可获知哪些自己已读的路径与父方早先的版本一致。未读路径没有出现在这条重叠提示里。子模型仍先获得父方所选的委派范围。首个请求不含父方答案、笔记或疑点。若额外提示影响上下文或父方预留，直接跳过。

[交接](../../../crates/agent-runtime/src/actor/research.rs)仍然逐次复验来源。父模型看到完整、缺页、未读和不同版本的区别。未关联的路径显示空值。父方本次是否看见完整原文单列。保留的交接重启时重新检查范围、权限与版本。脚本样本中再次启动时直接带回报告，子决策为零。源文件变化后旧交接退出。仅余两个转发位置时虽然 `research.request` 已受理，子模型并未派发，父模型仍成功交付。

真实冷启动样本固定原任务、四份原文、写入调查及重启后的委派请求，子模型自行选择读取和报告，父模型自行完成答复。每次使用独立的新任务与相同题目，子决策上限 3，单次输出上限 768。没有在调用之间插入评价反馈。

| 样本 | 实际子决策 | 子报告输出 token | 父方收到的内容 | 父答复正确项 |
| --- | ---: | ---: | --- | ---: |
| 首次恢复 | 2 | 768 | 仅覆盖，达到输出上限 | 1/7 |
| 明示上限并要求简短引用 | 2 | 242 | 分析及覆盖 | 3/7 |

两次子模型都读过四份来源，父方请求当时仅完整呈现一份。首轮出现了 `model_output_limit`。后续向子模型显示实际额度并建议在 100 词内概括结论、依据和未决事项。父方 `open_inquiry.research` 明示本次收到的交接类型和子决策数。第二次报告完整，父模型仍答错四项。只有一对样本，不能证明改善来源。这里仅验证一位受限只读子模型与父模型之间的合作。没有新增并行调度或自动委派。

## 4. 核账、兼容性和本地验证

[实模记录](LIVE.json)保留每次交付、严格评分、请求摘要与响应标识摘要。使用本机 Magpie 的 `opencode-zen-free/deepseek-v4.1-flash-free`。两轮规则试验分别转发 29 次和 27 次，两个冷启动各转发 3 次。62 次均以唯一响应 ID 摘要及用量对应到网关，输入 435,550 token，其中缓存命中 298,240，输出 4,910。已核对记录均为免费路由、金额为零。复用同一道题会影响缓存，不能据此推断供应商节费。固定回放响应计入任务预算，未计入真实转发。没有安排自动续跑。

Windows 构建摘要前缀依次为 `654b82c56522`、`7602a8087bd8` 和 `73d9385357a7`。第一轮规则使用首版，复测和首次真实冷启动使用第二版。最后一次真实冷启动及双平台回放使用带简短报告提示的最终构建。每个会话沿用 10,240 上下文窗口、24 次决策、一次自主复核、300,000 累计输入及 50,000 累计输出 token。两轮规则转发上限分别 44 和 40，单次冷启动最多 9 次真实转发。

[本地记录](CONTROL.json)包含 6 个续接、12 个记忆、3 个中断及 6 个限制场景。Windows、Ubuntu 分别通过全部 27 个，除项目和任务标识、相关查询 ID、平台字节数外核对逐步行为。Windows 分阶段 Rust 目标按套件去重通过 2,193 项，忽略 14 项，没有失败。Ubuntu 通过 6 项定向单测。另通过原调查经验 10 个本地样本、21 项 Python 回归、工作区格式和 Clippy。编译副本排除共享工作树的其他改动，核对基线 6,933 条路径以及变动的 17 个 Rust 文件和回放脚本。未运行全部工作区测试或托管 CI。

`TaskNoteBasis.plan` 为可选序列化字段，未使用时省略。旧记录缺省可读。Rust 端手工构造该结构时须为新字段赋值，穷举匹配 `TaskNoteRequest` 的调用方还须处理 `Plan`。开启新功能后，不能假定旧版严格反序列化器可读取含新字段的记录。新操作不提供项目发布授权。保存时重新检查所见原页与版本，项目检索仍走公开接口。

### 复现说明

在主线归档叠加本轮变更的隔离目录执行。下方 `$run` 指独立临时目录，`final.exe` 为最终会话程序。两个脚本入口均只连接本地模拟模型。

```powershell
cargo build --locked --offline -p agent-tui --bin agent-session -j 3
cargo test --locked --offline -p agent-contracts -p agent-runtime --lib -j 3 -- task_notes::plan task_notes::inquiry project_memory::calculation shared_progress_needs --test-threads=2
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-contracts -p agent-workspace -p tool-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session -j 3 -- --test-threads=2
cargo test --locked --offline -p agent-runtime --test read_only_research -j 3 -- --test-threads=2
python -B -X utf8 scripts/inquiry_loopback.py --binary $run/final.exe --output $run/final-control
python -B -X utf8 scripts/investigation_lesson_loopback.py --binary $run/final.exe --output $run/old-lessons
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 -m unittest discover -s scripts/tests -p test_project_memory_pair.py
uv tool run --offline ruff check --no-cache scripts/inquiry_loopback.py
python -B -X utf8 scripts/doc_consistency.py
```

初始工具契约中的混合数组缺失元素类型，已改为具名对象并增加编译测试。重启夹具一度更换了中继地址，触发预算策略不匹配，现共用同一任务账本。子读取补齐必需的起始行。放入后台不会取消换版后的交付复验，夹具仍补读变化文件。空文本可以走到未确认交付，取消场景改为在待审批时取消。并发跑多个夹具曾出现输出阻塞，最终验收逐组串行执行。
