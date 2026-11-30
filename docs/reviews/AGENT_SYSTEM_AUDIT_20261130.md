# 本地编码 Agent 系统审查

2026-11-30。这个 Agent 已经具备单用户长程编码工作的基本执行能力。**首要产品问题是上下文和验收证据的归属。** 同一宿主切换 Task 后，旧任务文字能进入新任务的模型请求。一个必需项已经通过时，另一个尚未验收的必需项又可能从桌面验收页消失。二者都影响用户能否放心地让 Agent 接下一个任务。

**交付候选还有一项双平台回归，应先纳入发布条件。** 外部编辑之后，在默认 Host 的 12,288-token 窗口冷续，同一 Task 恢复首包丢了旧诊断的源码失效提示。建议优先修复恢复首包和跨 Task 正文选择，随后对齐验收范围与学习输入。子 Agent 可在这两层可信后做只读研究或独立复核试验。

## 对象与方法

| 核对对象 | 本次使用的依据 |
| --- | --- |
| 交付与评测 | 以 `a18ee3f3` 为审查基线。Rust 与桌面源码和已交付实现 `f481dd65` 相同。此前真实评测的固定摘要 SHA-256 为 `7af4c9801163202794dfa32b5888d8dc22d1791435f67f76eea218cdba0ba40d`，本次重新核对。 |
| 共享工作区与远端 | 另查桌面提交 `9ee1d986` 及当时的未提交差异。远端 main 为 `81ed256c`，其 GitHub CI 为 15/15。交付分支已有验收页只读接口，共享桌面快照仍展示占位。两条已提交开发线的合并树模拟没有文本冲突，组合版本还需运行验证。[远端 CI](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/46287679969) |
| 源码覆盖 | 清点 Cargo 工作区全部 20 个 crate、桌面与 .NET 客户端、Python 驱动。该提交在 `crates/` 下有 696 个 Rust 文件、491,021 行，含测试。定向人工追踪关键模块、调用者、原生入口和失败对照。下表给出执行矩阵。源码清点、定向阅读和运行回归是三个不同覆盖口径。 |
| 实验 | 新反例使用原生 CLI、Windows Host 命名管道、Context 服务或现有 Python 评测入口。每个模型请求发给本机脚本响应。供应商质量与费用只引用注明版本的冻结实跑，本次新增外部模型调用为 0。 |

## 优先发现与验收标准

| 顺序 | 已观测的问题 | 用户影响与修复验收 |
| --- | --- | --- |
| **P1 · 冷恢复发布回归** | 两端完整 Rust 回归均失败于 `host_process_variant::context_memory::default_and_dynamic_hosts_resume_with_narrow_context_and_external_change`。Linux 独立原样复跑同样失败，用同一驱动换回 `81ed256c` Host，两种策略的独立裁判均 8/8。诊断捕获显示，新版 Rolling 首包仍有原始指令和必需正文缺口提示，却同时缺少 `parser-diagnosis` 和 `source_changed`。本地脚本提供方按原有测试契约拒绝首包。 | 保证旧诊断的身份、其依据已变化及可取回来源，在最终打包裁剪后依然可见。保留完整原约束及必需正文的查回能力。改为等价的 `import json, unittest`、使内置测试发现不匹配后，同一候选 Host 通过两种策略。在原夹具上单独运行候选 Dynamic 也为 8/8。变体只用于定位。静态上，原生配方发现改变目录，而最终超预算打包可以移除任务笔记。该试验没有观察到持久笔记本身丢失。[原子进程旅程](../../crates/agent-host/tests/host_process_variant/context_memory.rs#L338) · [候选目录发现](../../crates/agent-host/src/main.rs#L459) · [最终笔记裁剪](../../crates/agent-runtime/src/actor/model.rs#L1852) |
| **P1 · 任务上下文** | 同一原生 Host 用两次 `work.submit` 创建不同 Task。默认 Rolling 在 B 的首个请求中带入 A 的用户指令和助手答复，即使题目与措辞均不同。Dynamic 在两个目标复用常见短语 `Answer briefly.` 时也带入 A 的用户文字，换为无共同措辞时没有复现。跨任务内容在用户角色的工作集内，标记为 `Task`，显示行未注明来自 A。 | Task 作用域正文默认按所有者筛选。跨 Task 复用由显式交接或带来源的项目知识触发。同 B 继续时仍应看见 B 先前指令。测试需同时覆盖策略、相同措辞、不同措辞、同 Task 和主动交接。此次观察发生在同一用户、同一 Host，未检验跨用户访问或真实模型是否服从旧指令。[候选集](../../crates/context-simple/src/materializer.rs#L132) · [基线记录](../../crates/context-baselines/src/shared.rs#L74) · [最终装包](../../crates/agent-runtime/src/prompt.rs#L514) |
| **P1 · 必需验收项** | 明确登记必需域 alpha、beta，只完成 alpha。原生模型帧为 1/2，结束码为 2。冷接手时任务详情仍有两个条件，但桌面使用的 `work.task_verification` 只返回 alpha 的工具行，beta 和必需总数都没有出现在响应中。 | 操作员需要在同一页看到每个条件、未运行/过时/失败状态和关联回执。直接从 Runtime 已有条件投影接出。以 0/2、1/2、失败、改指令、改源码和 2/2 为对照。该反例中的 Runtime 完成判断正确。[条件投影](../../crates/agent-runtime/src/task.rs#L1376) · [公开读路径](../../crates/agent-runtime/src/work.rs#L519) |
| **P1 · 项目验证适用范围** | 只把一个可运行的失败测试从 `tests/test_inventory.py` 移到带 `__init__.py` 的 `tests/unit/`，Windows 标准发现两次均实跑 1 项并失败，普通会话自动配方从 1 变为 0。大型文件有独立边界。向一个已验证的小项目加入匹配其 `.gitignore` 的 16 MiB + 1 字节资产，两端旧回执都由可核对变为待确认。新任务在 Windows 的受限测试暂存失败，Linux 的测试可以通过但拿不到源码依据。探针的最终答复使用固定脚本，真实模型会怎样报告该失败尚未测量。撤去该资产后原回执恢复匹配。 | 用有界的包目录发现与明确的扫描缺口改善首开。对可验证输入、构建产物和暂存范围分别绑定身份。保留源文件、测试脚本、构建配置变更的失效测试，额外覆盖大资产及 CTest 新日志。单靠忽略整个 build 目录或直接放宽上限会漏掉输入。[套件发现](../../crates/tool-runtime/src/verification/python_unittest.rs#L84) · [摘要限额](../../crates/agent-workspace/src/isolation.rs#L713) · [原生查证](../../crates/tool-runtime/src/tools/verify.rs#L604) |
| **P1 · 长程收尾** | 历史 52 次真实转发中，候选停车计费第二阶段在第 5 次请求取得完整的 6 项通过回执，随后又用 10 次请求。期间重新读源码、查询和加载额外工具，随后遇到拒绝或失败，并触及收尾复核上限。 | 明确区分已满足的用户要求和仍可探索的工具，优先使用现有回执提交准确答复。以仍有必需项失败、源码已变化、用户要求继续探索作反向对照，同时分开记录首验前后请求。[冻结评测](AGENT_DELIVERY_PAIRED_EVAL_20261130.md) |
| **P1 · 学习输入和迁移去重** | 把上述真实评测的原始归档输入普通学习入口，返回无可导入的证据样本。显式制作带摘要的学习输入后正对照收录 1 条。已见迁移题维持原名会被拒绝，仅改展示名就被当作未见题接纳，其题面、源码、权限与断言完全相同。 | 给普通评测归档接入带证据的转换器，分别记录模型失误、运行器漏跑、证明缺失及收尾浪费。去重键分开记录题目内容和展示标签，保留有意变体的家族关系。用本次归档和改名对照测试晋级资格。[归档摄取](../../scripts/product_learning.py#L292) · [题目身份](../../scripts/product_strategy_trials.py#L72) · [留出选择](../../scripts/product_learning.py#L876) |
| **P2 · 中文相关性** | Dynamic 在“继续处理订单校验超时”的目标下，对“启用订单校验后才能派送”和“先预热水壶再泡茶”的词面匹配贡献都为 0。在仅一个位置的预算下，调换写入顺序就能选到泡茶记录。英文平行例的相关项贡献约 0.17，两种顺序都选中它。中文同一主题从“回退规则”改为“重试规则”还触发了一次 Focus 轮换。 | 可复用项目记忆中的汉字二元片段做对照。先测紧预算下的正确入选、话题连续性、错误重启次数，同时保留文件名、代码符号和英文表现。这两组样本支持定位分词问题，中文任务整体失误率尚待测。[工作集分词](../../crates/context-simple/src/policy/simple.rs#L107) · [项目记忆分词](../../crates/agent-workspace/src/project_memory/ranking.rs#L115) |
| **P2 · 可观测性** | 共享桌面快照面板声称契约没有压缩/维护事件。真实 Host 的四个演示回合经命名管道发出 4 次 `context_compacted` 和 15 次 `context_maintained`。首个折叠事件记录 4 项来源、0 次模型尝试。另有两次各输入 100 token 的 .NET 回放，第一轮披露 80 个缓存读，第二轮未披露。桌面却给出本轮 0%、累计 40%。 | 压缩发生次数、是否调用维护模型和上游扣减应分别记录。缓存率只用有有效披露的输入作分母，另报未披露请求数。本例可显示已知部分 80/100、另一轮未知。相关 UI 结论针对共享桌面版本。 |

## 主要能力的实际状态

**上下文与长期记忆。** 普通配置的 agent-session 默认 Dynamic，裸 agent-host 默认 Rolling，另有 Append 与服务化 Context 引擎。Dynamic 有活动工作集、重要证据保护、依赖选择、外置查回和 GC。具名共享项目还支持操作员授权的跨会话经验发布、出处和版本、查询及撤回。项目记忆目录有 4 MiB、8,192 个修订头的容量边界。进程内策略可注入模型压缩器，独立服务的引擎构造与之有别。最近 52 笔评测显式将每次维护的模型调用设为 0。该评测不能估算默认压缩配置的长期质量与成本。优先验证旧任务文字、检索覆盖和中文片段的选取，再决定是否需要新的向量索引。[宿主接线](../../crates/agent-compose/src/lib.rs#L130) · [项目记忆](../../crates/agent-workspace/src/project_memory.rs#L32) · [评测配置](../../scripts/product_trial.py#L127)

**长期执行与恢复。** 已有持久 Task、用户中途纠正、检查点冷续、审批、effect 提交与恢复、预算身份、指定失败回合查找和导出。重要的成熟度证据来自历史单 Task 的 1,069 次真实转发、102 次冷恢复、94/94 阶段源码验收、91/94 阶段答复合格。该长测跨多个修复版本。本次核对的较新固定版本配对中，基线与候选的独立行为交付均为 4/4，严格验收从 0/4 到 2/4，请求从 22 到 30，Go allowance 从 0.01398034 到 0.02190159。基线两次说“执行 2 项”符合真实运行器输出，但完整套件要求 4 和 6 项。需要把答复的如实性与套件覆盖分别诊断。真实轨迹没有双方都通过严格验收的配对，不能直接比较完整验收的速度。[真实配对与判分](AGENT_DELIVERY_PAIRED_EVAL_20261130.md) · [评分入口](../../scripts/delivery_eval_metrics.py#L138)

**工具、代码理解和用户接手。** 已有文件编辑、搜索、符号导航、进程、验收、MCP/插件、可配置的 Web 与图像工具，和桌面审批、差异、工件、接续入口。SCIP 语义导航依赖操作员准备的版本化索引。普通陌生项目的索引准备、过期和重建仍可简化。前端任务可增加经审批的浏览器行为验收，把动作、失败步骤和可打开的工件接入既有回执。用一个真实交互项目衡量它能捕获多少单测漏掉的行为，再扩大工具覆盖。[SCIP 接线](../../crates/agent-compose/src/native_services/mod.rs#L325) · [原生工具目录](../../crates/tool-runtime/src/native_tools.rs#L22) · [MCP 配置](../../crates/agent-host/src/config.rs)

**自我迭代。** 已实现“选归档 → 提出策略与可证伪预测 → 新会话迁移测验 → 原回归与额外留出 → 质量/计量判定 → 操作员选版或回退”。新会话的策略与现有任务的固定策略有各自身份。当前实际状态是**可运行、需操作员启动、最近候选继续保留基线**。11 月 28 日普通周期的原题基线 6/9（含两组中断）、候选 8/9，额外留出各 2/2。11 月 29 日专门失败学习从限长/格式故障取得两条样本，最终仍保留基线。独立复读识别出原题评分词表的局限。11 月 30 日的 52 笔是运行时版本对照。内置未见迁移题目前仅两个 Node 模块夹具。Python、Rust 项目经验可被摄取，跨语言策略晋级仍需相应题族。提案中的预测已留档，尚缺把每条预测与实际测量直接对照的结果表。[学习系统](../AGENT_LEARNING_SYSTEM.md) · [迁移题生成](../../scripts/product_learning.py#L836) · [策略接入](../../crates/agent-compose/src/operator_settings.rs#L431)

## 是否增加多 Agent

**建议安排受控的只读子 Agent 试验，前置条件是跨 Task 证据归属正确。** 广域代码审查、互不依赖的代码路径调查、独立验收复核适合试验。单文件修复、串行需求改判以及已经取得当前源码证明的收尾更适合保留单 Agent 路径。现有批量工具、多个会话和隔离工作区可复用，产品还没有普通入口可提交的父子任务协议、共享预算结算和结果汇合。Anthropic 的研究系统和 Claude Code 子代理提供了独立上下文、有限工具及回传结果的对照实践，研究任务的数据不能直接作本产品的预期收益。[子 Agent 产品实践](https://code.claude.com/docs/en/sub-agents) · [多 Agent 研究系统](https://www.anthropic.com/research/multi-agent-research-system)

在现有真实配对的八条轨迹中，52 个模型区间合计约 203.6 秒，65 个执行工具区间合计约 53.5 秒。10 个包含多个纯文件读取/枚举的批次共 25 个工具，其工具区间合计 252 毫秒。用每批串行耗时之和减去最慢一项，两种理想调度只相差约 122 毫秒。该估算不含并行调度开销，也没有运行子 Agent。本组收益空间更多出现在模型决定再查什么，以及何时结束。大型审查须另选任务验证。

1. **第一版只做只读委派。** 父 RuntimeActor 记录子任务范围、来源 Task、源码版本、截止时间和预算。子 Agent 使用独立上下文与有限的读工具，输出带路径、版本、覆盖和未知项的证据。父任务负责复核、写入和交付，Core 继续持有权限、effect 和提交权威。
2. **把中断和失效设计在开始时。** 父任务保留每个孩子的完成或清理回执。各子任务共用父任务总额度，未结算用量保留。外部修改会使相关子结果过时，重启后按已记录身份查回结果。子报告以可复核的观察进入父上下文。首版关闭递归委派。
3. **按用户结果做准入。** 固定模型、输入、总预算和独立裁判，对照单 Agent 与父 Agent 加两个只读子任务。用跨模块调查作为正例，用小改动与冷续作为对照。比较遗漏的真实问题、每份合格交付的时延与扣减、重复读取率、取消后残余工作。证明在目标任务中受益后，再评估隔离工作树并行写入与冲突归并。

## 实施顺序

1. **先恢复双平台发布回归，再收紧 Task 正文边界。** 固定原来的冷恢复测试和窗口。要求默认及 Dynamic 在同任务恢复时保留失效信息，同时用七条 Host 轨迹检查无关新任务的正文隔离，并新增主动引用旧任务的正例。验收同时核对最终模型请求、搜索范围和同 Task 的下一回合。
2. **让验收范围与用户看到的结果一致。** 公开输出全部必需条件和覆盖缺口。补常规 Python 包发现、大文件受限暂存、CTest 可重建运行产物的输入身份。用独立裁判验证真修改一定使旧回执失效。
3. **定向减少已通过后的多余工作。** 复用现有精确回执与拒绝证据。另有未合入的 `ed2b8301`、`4833e20b` 收尾试验，各自已有真实配对，采用判定均保留基线。先分析其失败留出，再试新方案。达标要同时看总交付率和验收后请求。
4. **修学习数据契约，再跑只读子 Agent 对照。** 优先让这次真实归档可导入、同题改名不能充当未见样本，并拆开如实报告与完整覆盖的评分。后续用多个语言、大小仓库和新任务族评价策略与委派收益。

## 审查覆盖

| 系统部分 | 核验内容 |
| --- | --- |
| Runtime、Core、contracts、storage、workspace | 追踪任务身份、回合编排、审批和 effect 提交、恢复水位、证据摘要与回执失效。新探针覆盖外部编辑、Task 切换、双控制面和大小仓库，工作区回归覆盖其余现有单元及集成入口。 |
| 四个 Context crate、compose、replay | 对照引擎和两类宿主默认策略，核对打包、任务/会话作用域、中文评分、项目记忆与冷查证。引擎服务结果与真实发送包分别核验。 |
| tool-runtime、process、capability-process、provider、平台协议、Host、TUI | 审查配方发现、工具批次、进程隔离、MCP 及原生工具接线、重试和使用量投影，复核模型区间与工具区间耗时。实际网络提供方的其他协议/部署没有在本轮逐一实测。 |
| eval、conformance、Python 驱动、.NET 客户端与桌面 | 覆盖学习周期、未见题、独立判分、归档和扣减、真实 Host 到桌面的订阅和只读视图。另查独立收尾实验与最新桌面差异。 |

对“现代 Agent”的比较按用户动作展开。持久化和人工中断已有实际接线。短板集中在按任务选上下文、跨中断保留证据、端到端结果覆盖、从新任务迁移经验，以及在并发下共享预算与归并结果。有关能力取舍参照公开的一手工程文档。[持久化与检查点](https://docs.langchain.com/oss/python/langgraph/persistence) · [人工中断与恢复](https://docs.langchain.com/oss/python/langgraph/interrupts) · [Agent 评测方法](https://www.anthropic.com/research/demystifying-evals-for-ai-agents)

## 复验入口

原生请求的标识命中、独立项目测试、源码变更正反对照、学习入口结果、桌面事件及真实轨迹时序已单独保存。[原生观察摘要与探针指纹](agent-system-audit-20261130/observations.json)

### 本次回归矩阵

Rust 统计取每个外层 Cargo 测试目标的最终结果，避免重复累加其中启动的子测试。各套件的覆盖、忽略项及完整日志指纹另有记录。[验证清单](agent-system-audit-20261130/validation.json)

| 检查 | 结果与范围 |
| --- | --- |
| Windows，Rust 全工作区 | 162 个外层测试目标，4,370 项通过、1 项失败、33 项忽略。唯一失败用例同 Ubuntu。 |
| Ubuntu/WSL，Rust 全工作区 | 162 个外层测试目标，4,402 项通过、1 项失败、31 项忽略。唯一失败目标为 `agent-host --test host_process_variant`。原样单测复跑同样失败。 |
| 两端 Rust 格式和静态检查 | Windows、Ubuntu 的 `cargo fmt --all -- --check` 和全工作区 `cargo clippy --workspace --all-targets -- -D warnings` 均通过。 |
| Windows，Python 的四个 CI 套件 | 共 737 项，715 项通过、22 项跳过，0 失败。 |
| Ubuntu/WSL，Python 的四个 CI 套件 | 初次共 737 项，698 项通过、2 项失败或出错、37 项跳过。两项分别为本地 HTTP 调用超时及并发试验没有观测到 writer/writer 重叠。两项隔离重跑通过，随后完整重跑 637 项主套件也通过、36 项跳过。其余三套首次均通过。 |
| Windows，.NET 客户端和桌面 | 接入原生 Host 与 CLI 的客户端测试 150 项通过、1 项供应商实测用例跳过。另经真实命名管道与编译后的桌面组件验证了压缩事件、未披露缓存读的显示行为。 |
| Context、学习和计量定向检查 | Windows 的四个 Context crate 共 617 项通过。学习/计量的 18 + 6 项定向检查通过。以上包含在相应全量套件的条目不重复计入。 |

```text
cargo build --locked --offline -p agent-process
cargo test --workspace --locked --offline --no-fail-fast -j 6 -- --test-threads 2
cargo test --locked --offline -p agent-host --test host_process_variant context_memory::default_and_dynamic_hosts_resume_with_narrow_context_and_external_change -- --exact --nocapture
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
python -B -m unittest discover -s scripts/tests -q
python -B -m unittest discover -s scripts/package_endurance_v3/tests -q
python -B -m unittest discover -s scripts/package_endurance_v4/tests -q
python -B -m unittest discover -s scripts/billing_endurance -q
dotnet test clients/dotnet/Agent.Client.Tests/Agent.Client.Tests.csproj
```

原测试使用本机脚本提供方，先建立包含原始约束和原始文件引用的任务，然后在另一个会话改源码，最后将第一个任务冷恢复。诊断副本只增加请求观测和缩短失败等待，Host 二进制保持固定。相同驱动可用 `AGENT_TEST_HOST_BINARY` 指向已构建的远端基线或候选。Windows 与 Linux 的 Cargo 工件分别生成，.NET 联测显式配置了原生 Host 和 CLI。
