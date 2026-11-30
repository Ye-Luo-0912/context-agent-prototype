# 自我迭代系统

普通用户直接在项目根目录向 `agent-session` 给出任务。模型决定查什么、使用什么工具和怎样验证。运行策略的学习由操作员从已授权的归档启动。每次评测仍经普通 Agent 入口，RuntimeActor 继续编排 Task 和回合，Core 继续决定审批、提交和恢复。

```mermaid
flowchart LR
  A[选择运行归档] --> B[核对指令、源码、回执和成本]
  B --> C[有来源的项目经验候选]
  B --> D[模型提出适用条件、预测和反例]
  D --> E[陌生项目中的独立会话]
  E -->|通过| F[原回归和额外留出]
  E -->|失败或证据不足| G[保留基线并记录原因]
  F -->|质量与计量满足条件| H[操作员审查]
  F -->|不满足| G
  H --> I[为新任务选择版本或回退]
```

## 启动与检查进度

双项目交付对照归档也可以直接作为 `--observations`。导入会核对固定清单与逐笔结算，再从归档里的原生回执、独立判分和模型答复重新计算诊断。答复是否如实、套件是否跑全、行为是否正确分别记录。已有的严格交付分数保留在原归档中。迁移题按题面、纠正和初始源码识别同一题族，展示名或独立裁判版本变化不会把同一题当成未见题。

仓库登记的 v1 单 Agent、顺序子上下文与 Dynamic 三组真实归档也可通过 `--observations` 导入。导入用同一回合的原生提交正文复核原判分，并核对实际转发、操作身份、账本和来源摘要。业务错误、来源链缺口、子模型限长、复核未确认和计量归属分别记录。候选只接收经过核对的诊断与摘要。

```powershell
python -B scripts/product_iteration.py --suite learning-cycle --binary <agent-session> --observations <上一轮归档> --reference <原题冻结目录> --out <新的工作树外目录>
python -B scripts/product_learning.py status --cycle <评测目录>
python -B scripts/product_iteration.py --suite learning-cycle --binary <agent-session> --out <评测目录> --resume-cycle
python -B scripts/product_iteration.py --suite learning-cycle --binary <agent-session> --out <评测目录> --resume-cycle --resume-unstarted
python -B scripts/product_learning.py check-score --cycle <评测目录> --run <相对于评测目录的逐题路径>
```

`--observations` 可多次指定。系统接收行为回归、原裁判通过而用例归类有争议的任务、答复与测试记录不一致的任务、提案预算阻断、缓存成本变化及上次迁移未通过的记录。源归档有具体任务时，导入会核对普通会话的提交答复、策略绑定、源码及证据身份。对已知项目的覆盖争议，可用同一份原测试在修改前后独立复跑。

其他评测程序可提供 `learning-input.json`，其 `schema` 为 `agent.learning.input.v1`。`incidents` 每项包含 `kind`、`scope`、`case`、`instruction`、`observation` 及 `evidence`。最后一项把归档内相对文件名映射到 SHA-256。导入核对文件字节。提交者给出的结论仍按其来源解释。

普通命名会话可以用 `agent-session --session=review --review --turn=<失败回合ID> --export-failure=<新绝对目录>` 生成同一格式的输入。将目录作为 `--observations` 之一，导入会同时核对 `failure-turn.json` 的摘要和学习声明。指令以修订号和摘要表示。可归属的源码与验收回执来自选定回合，逐次计量覆盖与失败终态一起保留。证据链完整且指令可归属的输出截断和协议格式失败进入 `workflow`，其他原生失败进入 `operator`。候选与晋级继续走原有的评测和操作员复核。

作用范围为 `project` 的样本进入带修订的项目记忆候选清单，发布沿用现有项目授权。真实 Rust 和 Python 两阶段归档按同一 Task、两次指令、当时的源码和原生运行回执核对，保留后续查证所需的引用。预算和计量异常归入 `operator`。模型接收按稳定顺序抽取的 `workflow` 样本，编写策略文本和可证伪的假设，并在自己的项目中运行演练。正式评测只加载已绑定版本的策略。新项目题面、独立断言及错误实现均在提案前冻结。

## 选择模型可见的改进位置

新的学习周期可用 `--strategy-surface system_prompt`、`--strategy-surface tool_description` 或 `--strategy-surface closeout`。每份候选只选择一个位置。工具说明还使用 `--strategy-tool` 指定已支持的工具，例如 `fs.read` 或 `verify.run`，说明沿用出站工具字段的 96 字符上限。收尾策略在本次请求确实携带场景复核或当前有效验收回执时进入上下文，并计入同一个输入窗口。

```powershell
python -B scripts/product_iteration.py --suite learning-cycle --strategy-surface closeout --binary <agent-session> --observations <已完成的归档> --reference <冻结回归目录> --out <新的工作树外目录>
```

包含新题长短证据与重复样本的研究归档也可导入。系统按原 Task 和回合重新核对独立判分、来源版本、内部复核及逐笔计量。候选只看到可归属的诊断和摘要。策略生成后绑定原始候选摘要与原生生效摘要，新任务选择与已有 Task 冷恢复都沿用版本注册表和原采用门槛。普通文本形式的既有策略仍可读取。


配对回执可核对同一原始输入的两版观测。原版、当前版、调用身份和输入摘要全部匹配时，学习重放可以把旧的错误断言关联到同版本的正确重测。未经关联的失败仍待查。这个判断保留对用户原指令和独立留出的核验。

## 如何判定晋级

迁移会话只得到新项目和指令。关停后评测方用独立断言核对最终实现，再以模型自选的项目测试及可归因的逐例实测检查错误实现。批量比较里真正通过的单项有自己的证据，整批失败和未解决用例也会保留。未能交付最终答复、必需项未重验、用量未决或迁移不合格时，保留基线。

通过迁移后才执行三轮原题和附加项目。分别计行为验收、逐例重验、答复的覆盖疑点、人工输入、实际请求、缓存冲突及每份合格交付的分路由实扣。一个已用于评价候选的迁移任务会在后续选样时排除。也可用 `--holdout <文件>` 指定新的操作员夹具，包含项目文件和指令、可写范围、公开入口、独立输入和期望值，以及正确和错误对照。判定信息始终保存在受测工作区之外。

留出夹具可加 `"require_test_report": true`，把答复中的当前测试结果与最后一版源码的原生通过回执核对。判定接受 `Ran 1 test, OK, exit 0` 这类明确报告，并分别记录回执缺失、结果未确认和答复与回执冲突。该要求随评测计划封存。

带项目测试的普通评测在逐题评分中记录 `requests_by_verification`。它将已结算转发与本机原生尝试的时窗及用量核对，按前序回合、达到当前源码首次有效验收、验收后至答复分段。修改源码、应用新指令或同一配方和参数的实测失败会重置该段的起点。各段有分路由实扣、缓存冲突和扣减披露覆盖。回执失效、原生日志有缺口或请求无法唯一对应时，标为未确认。`summary.json` 的 `paired_verification_requests` 在双方均合格且可归属的同一批任务上汇总分段请求数，并列出未确认的合格对。这些字段用于定位请求开销。

每个评测目录有独立的起始请求、设计摘要、事件清单、提案、逐题评分与最终决定。中断后可用 `status` 核对已转发的请求和未结算项。`--resume-cycle` 可继续未写完设计或宿主自检的本地准备，复用原始包和已闭合的评测结果。进入供应商派发前会写入边界回执，已跨过边界但缺少完整账目或评分时需要操作员查证。

如果已通过迁移、进入原题回归，操作员可用 `--resume-unstarted` 继续冻结计划中还未派发的独立对照。先验结果沿用封存评分，受中断影响的对照保留派发标记、账本和原定分母。同一对照的未知用量不会被选择为再次派发的对象。缺少评分或未决用量的周期保持基线。新迁移回执包含归档相对路径。导入旧归档时按归档内的同名迁移目录定位既有证据，并核对已有评分封存。

每个分数在导出前绑定设计、原版和最终源码、裁判证据、原生回执与账本。缺少导出时可以根据封存分数恢复，导出内容冲突时用 `check-score` 查看与原证据匹配的分数。最终采用决定还绑定完整评分清单。终态再次查询只读取既有结果。

具备完整合格判定后，操作员可使用以下命令选择版本。

```powershell
python -B scripts/product_learning.py adopt --cycle <目录> --profile <操作员配置> --binary <同一包> --expected-profile-sha256 <当前配置摘要> --approved-decision-sha256 <已复核决定摘要>
python -B scripts/product_learning.py rollback --cycle <目录> --profile <操作员配置> --binary <同一包> --expected-profile-sha256 <更新后配置摘要> --approved-decision-sha256 <同一决定摘要>
```

应用前会验证原生配置实际选择的策略摘要，以操作员侧锁和原子替换更新 `policy_rollout.new_sessions`，保留旧版本供已有 Task 恢复。选择与回退都有独立回执。真实默认策略的采用由操作员决定。
