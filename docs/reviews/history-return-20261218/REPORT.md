# 重读档案为什么会带回无关的长日志

2026-12-18。**修复了旧文件被挤出最近读取列表后反而重新发送全文的问题。** 同样的三次旧文件读取之后，Windows 与 Ubuntu 的下一包和末包均从 12,930 个工作上下文字符降到 856 个。两份旧日志仍有可取回的引用。隔离的真实末包测试里，两版都算对结果，单包输入少 53.85%。在没有触发这一问题的开放调查中，两版费用几乎相同。

[固定动作与回执](controls.json) · [真实请求与计量](measurements.json) · [开放调查设计](PROTOCOL.md) · [隔离验证设计](CONTROL.md)

## 故障边界与修改

[原始 DL-482 记录](../hypothesis-resume-20261218/REPORT.md)中，冷启动第一包只展示旧日志的引用。模型随后重读三份档案。两份无关日志在接下来的两包都出现了全文，虽然用户的问题没有变化。

1. 最近文件路径有上限，动态引擎默认保留最近八个路径的最新读取作为额外候选。此前对旧正文按需展开的检查只覆盖该集合。
2. 路径离开该集合后，上轮工具接触过的实体仍可能保持活跃，旧观察仍能通过索引进入候选。重放中两个日志的焦点匹配分都为零，但实体关联分为 0.18。经过正常的 BeforeModel 维护，旧条目处于 Cooling，可以作为普通候选装入。它们不再经过原先的延后检查。
3. [动态引擎选段](../../../crates/context-simple/src/materializer.rs)现在也对同一活跃任务、具有明确路径和版本的历史原生 fs.read 候选执行原有检查。按组点名在相同的候选范围内处理。没有增加系统提示、模型指令、额外存储或新的运行开关。这个修复在该引擎的常规路径上直接生效，没有在其他独立 ContextEngine 中添加同类策略。
4. 原有语义生命周期、权限、最近集合上限、热度、租约和回收策略保持原状。本回合新读、固定或必需内容、明确点名、前台证据以及受保护的依赖继续走原逻辑。可延后正文仍由原有有界引用列表提供定位。列表受数量和 token 预算限制，不能保证任意历史条目都会同时出现。没有把仅有路径和版本的引用当成全文覆盖。

[最小回归](../../../crates/context-simple/src/tests/entity.rs)把最近集合缩到一个位置。在当前指令不变、历史文件路径仍热的条件下，仅新增一次其他文件的读取。初次缺少原生流程的 BeforeModel 维护，只复现了引用消失。补上该步骤后，修复前双平台均在 “rotation alone brought back the old body” 断言失败。修复后原件可按标识取回，明确点名后仍可完整展示。另测了同组文件、单独点名、上一轮明确提及、强制正文、前台资源和租约。

## 固定动作与真实末包

[固定工具回放](fixed_replay.py)使用上轮真实的两套工具序列，含失败正则，分别开启和关闭假设关联。每个系统在修复前后共八个会话。[核对脚本](check_replay.py)同时比较真实原生请求、已选择条目、调度记录及消费确认。

| 单次请求中的选中工作上下文 | 原版 | 修复版 |
|---|---:|---:|
| 重读前 | 126 字符 | 126 字符 |
| 重读三份档案后的下一包 | 12,930 字符 | 856 字符 |
| 重读后的末包 | 12,930 字符 | 856 字符 |
| 另一条只搜索路径的三次请求 | 每包 126 字符 | 每包 126 字符 |

重读路径原有三个原生文件窗口仍被确认，两个日志标识从正文确认回到引用确认。假设关联开关不改变这个结果。93.38% 的减少只指所选工作上下文这一层。

[BE-846 新控制](meter_window.py)先用相同脚本建立八份台账和三份业务记录，重启后重读三份记录，用户明确需要第零份台账。只发送末包给真实 GPT-6.3 Astra，每侧一次。两侧都引用台账第 41 行的额外冻结 16 箱，算出 547 − 47 − 16 = 484，距 492 箱缺 8，拒绝整单发货。[隐藏组别的答案](isolated-blind.json)及[判断](isolated-marks.json)保留。

| 真实末包 | 原版 | 修复版 |
|---|---:|---:|
| 台账全文 | 0、1、2 号 | 仅 0 号 |
| 输入 token | 12,336 | 5,693 |
| 缓存读 | 0 | 0 |
| 缓存写入 | 12,333 | 5,690 |
| 输出 token | 127 | 116 |
| 标价 USD | 0.128434 | 0.061564 |

该包输入减少 53.85%，标价低 52.07%。固定取证的目的仅是隔离这个边界。输出长度略有差异。不能把这个比例外推到整次自主调查。

两端另外做了不计费的边界检查。交付前改动点名的台账，两个版本都拦截原答复。要求比较全部台账时，16,384 窗口里两版末包都只有 3/8 全文，65,536 窗口里都是 8/8。这是同时可见数量的限制，没有把小窗口的脚本答复算作全量核查通过。

## 从零开始的自主调查

[VR-582](open_case.py)每侧两轮共享七次决策。原版和修复版用相同原件、用户目标、工具、窗口 16,384、单次输出 1,024、GPT-6.3 Astra、标准服务、low。第一轮前没有本地准备的判断、假设或工具动作。第一轮关闭进程后增加同一作业的遥测，再恢复同一任务。两轮均由真实模型自行决策。候选和原版各用独立缓存键，同一侧两轮延用自己的键。

- 两组都用搜索取证。第一轮正确计算全程 29 分钟，超时 7 分钟。都提出了两种可能的时间分配，说明为什么暂时不能把责任归给渲染器，也都提出应查首次工作进程开始时间。
- 重启后，两组的第一个请求都包含各自第一轮的公开答复，没有提前带入新增时间戳。两组都自行检索到了新记录。第二轮都正确得出上游 25 分钟、渲染 4 分钟，渲染开始前已超过时限 3 分钟。仍需区分排队和准备环节，没有认定具体故障。
- 两组都没有调用 task.notes 或 review.counterexample。可以观察到模型在答复中自行提出多个可能性，并在冷恢复后继续调查，尚未观察到自主建立持久假设记录或主动委派。历史答复由正常上下文带回，不能单凭这次结果证明较长时间之后仍可找回。
- 先打乱版本再核对[两轮原始答复](blind.json)，随后连接[判定](marks.json)与工具和用量。同一位审查者，样本很小。测的是原生答复，未宣称操作员关闭持久任务。

| 开放任务两轮合计 | 原版 | 修复版 |
|---|---:|---:|
| 正确交付 | 2/2 | 2/2 |
| 请求数 | 5 | 5 |
| 输入 token | 13,361 | 13,400 |
| 缓存读 | 5,298 | 5,298 |
| 命中比例 | 39.65% | 39.54% |
| 缓存写入 | 8,048 | 8,087 |
| 输出 token | 507 | 497 |
| 第二轮首包命中 / 输入 | 1,766 / 2,734 | 1,766 / 2,750 |
| 标价 USD | 0.1029992 | 0.1029892 |

这条搜索路径没有触发额外的旧文件读取。两侧标价仅差 0.0000100 美元。冷恢复首包确有供应商缓存读，但没有做不同缓存键或路由的因果对照，无法认定命中来自哪一段前缀。

## 费用与复核

Windows 的 10 次开放调查请求和 2 次固定取证后的真实答复全部取得完整回执。按[官方短上下文价格](https://developers.openai.com/api/docs/pricing)计算，开放任务 0.2059884 美元，隔离末包 0.189998 美元。本次共 0.3959864 美元。累计已知标价 5.1327188 美元，加历史未确认预留 1.4120900 美元，共占用 6.5448088 美元。原上限 7 美元，剩余 0.4551912 美元。未独立核实赠金和购买余额的实际扣减。计量文件的金额单位为千万分之一美元。没有追加付费任务。

运行时修复 `68aeb7b1`。Windows 1,596 通过，Ubuntu 1,601 通过，均 3 忽略，零失败。各 20 个顶层目标，定向测试计入总数，含一万轮工作集回归。两端还各复核 16 个视角场景、8 个 Maple 情形和 19 个假设记录与独立复核控制，与原记录相符。Clippy、格式、文档检查通过。没有新托管 CI。两端原生本地回放均通过，真实 API 只在 Windows 运行。Ubuntu 以 2066f15f 的 git archive 为基线并同步选定源码，比较两端文件散列。

### 离线复现

以下从仓库根目录执行，B0 和 B1 为原版与修复版 agent-session 绝对路径，T 为新的临时父目录。下列命令不产生新的供应商请求。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p context-simple --lib prior_read -- --test-threads 2
cargo test --offline --locked -p context-simple -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 2
cargo clippy --offline --locked -p context-simple -p agent-runtime -p agent-compose --lib --tests -- -D warnings
rustfmt --check --edition 2024 --config skip_children=true crates/context-simple/src/materializer.rs crates/context-simple/src/tests/entity.rs
D=docs/reviews/history-return-20261218
python3 -B "$D/fixed_replay.py" --binary "$B0" --work "$T/before"
python3 -B "$D/fixed_replay.py" --binary "$B1" --work "$T/after"
python3 -B "$D/check_replay.py" --work "$T"
python3 -B "$D/open_case.py" --base "$B0" --candidate "$B1" --work "$T"
python3 -B "$D/meter_window.py" --base "$B0" --candidate "$B1" --work "$T" --name window
python3 -B "$D/meter_window.py" --base "$B0" --candidate "$B1" --work "$T" --name late --mode late
python3 -B "$D/meter_window.py" --base "$B0" --candidate "$B1" --work "$T" --name group --mode group
python3 -B "$D/meter_window.py" --base "$B0" --candidate "$B1" --work "$T" --name groupwide --mode groupwide
python3 -B docs/reviews/hypothesis-context-20261218/compatibility.py --binary "$B1" --work "$T/boundary"
python3 -B docs/reviews/question-context-20261218/regressions.py --binary "$B1" --work "$T/maple"
python3 -B docs/reviews/hypothesis-context-20261218/alternatives.py --binary "$B1" --work "$T/controls1" --controls
python3 -B docs/reviews/hypothesis-context-20261218/alternatives.py --binary "$B1" --work "$T/panel1"
python3 -B scripts/doc_consistency.py
```

[独立核账](audit.py)另需这次两端的本地原始日志与计量记录。版本库不包含密钥、项目标识、原始请求或临时工作目录。
