# 自动关联、反例调查和延迟记忆

2026-12-23 · 基线 `main` 的 `74ae6861` · [配置](../../CONFIGURATION.md#batch-read-gaps-and-answer-review) · [本地控制与源码摘要](CONTROL.json) · [实模答复、检验条件及回执](LIVE.json)

**三项均保留为实验选项。** 运行时能检查一类具体的反例，父模型却未必修正答案。最终分组试验中，调查报告给出的 10 个条件推导值全部符合原裁判，父答复只与其中 2 个一致。各配置每格仅一个样本，不支持默认开启。

## 1. 关联只来自当前已经看到的证据

[上轮](../grounded-checks-20261223/REPORT.md)核验模型能找到真实数字，仍可能选错运算。此轮让父模型继续按用户要求正常写答案。保留原先的独立盲算。只有两份结果存在可对齐的数值分歧，才从本轮成功读取的同版页面提取相关位置。

- [关联实现](../../../crates/agent-runtime/src/actor/evidence_review/challenge.rs)按原题中的入口路径、函数名和结构化案例 ID 关联结果字段与原始参数。只处理完整的 Python 编号页，每页最多 128 行，单行不超过 512 字节。识别有限的单函数模块、显式导入、简单赋值和字典返回。重复的路径组只列一次，列出最多 8 个分歧，每组最多 5 个相关位置。链接是查阅提示，不保证覆盖所有调用。
- `linked` 在父模型的比较请求中补入用户角色的 `evidence_links`。没有为此增加工具定义、读取或模型派发。固定回放下，有分歧的五组父请求增加了 376 至 721 字节。没有分歧时增加 0 字节。模型看到提示后仍能自行继续调查。
- `challenge` 在确有可检验前提时，可使用原有的一次核验额度。[调度](../../../crates/agent-runtime/src/actor/model.rs)在比较已经入包、版本有效、没有必需上下文缺口时进行，保留父决策和输入输出预算。首次复核仍是盲算。后续调查者可看到两个争议值、输入、条件与原页，不会获得完整候选答复或工具权限。它选择至多三个测试并预测每条规则首行的条件真值，也可以弃答。
- [运行时核对](../../../crates/agent-runtime/src/actor/evidence_review/derivation.rs)只接收可识别的选择，拒绝重复或越界编号、附带模型指定结果和错误结构。对条件变量分别标出原始输入、简单算术推导和候选共有的假设。复用受限整数运算，不执行工作区代码。不能求值的表达式不生成金额，单个条件的真假不能替代整个结果。
- 可独立复算的同一文件、行、字段和条件可以共用选择。每个案例分开代入，未单独预测的行标为 `null`。仅有真假或依赖两份候选共同主张的前提保持独立。核验范围、可达性、单位和源码语义仍由父模型复核。变更或无法确认的来源按原有机制撤下。没有替换用户答案、执行新命令或提高任务权限。

## 2. 同一组题目上的实际交付

沿用[原题、判定和盲算材料](../../../scripts/derivation_review_loopback.py)。订单和渲染两题分别使用正确、部分错误及多处错误的三份草稿，共六格。每格四个场景。固定首批读取、草稿和同一份盲算响应，共三步，按原有计数进入累计预算。此后由真实模型自行选择。首轮轮换三种模式的六种排列，另外两次只重测反例组。各任务共享 24 次决策、一次自主复核、300,000 输入和 50,000 输出 token，窗口 10,240。表中只计实际转发。

| 测量 | 正确场景 / 24 | 纠正 / 误改 | 整题通过 / 6 | 真实请求 | 输入 / 其中命中 / 输出 token |
| --- | ---: | ---: | ---: | ---: | --- |
| 首轮原有 resolve | 15 | 0 / 0 | 2 | 6 | 40,526 / 25,600 / 1,349 |
| 首轮仅关联 linked | 12 | 0 / 3 | 1 | 9 | 61,997 / 44,288 / 1,597 |
| 首轮逐字段选择 | 16 | 2 / 1 | 3 | 11 | 53,784 / 35,328 / 1,440 |
| 追加，同规则其他案例分别复算 | 16 | 3 / 2 | 3 | 13 | 69,323 / 47,360 / 1,879 |
| 最终分组，按规则选择 | 14 | 1 / 2 | 2 | 12 | 62,254 / 45,056 / 1,536 |

首轮每种方式从同样的 15 个正确场景开始。只加关联时，实际请求也多了三次。没有把“无需额外派发”解释成总用量一定更低。两次追加属于观察失败样本后的探索，不能与首轮合并计算稳定收益。

| 反例调查版本 | 有效选择 / 追加复算 | 条件推导值中符合裁判 | 对应父答复与推导值相同 | 六个双方都错字段的最终正确数 |
| --- | ---: | ---: | ---: | ---: |
| 逐字段 | 11 / 0 | 5/5 | 2/5 | 0 |
| 同规则逐项复算 | 7 / 1 | 6/6 | 6/6 | 5 |
| 规则分组 | 7 / 6 | 10/10 | 2/10 | 0 |

每轮有五次调查请求。最终版有两次没有形成可用选择，拒绝或省略不算正确。原先两份候选都错的六个字段包括三处订单金额和三处渲染点数。第二轮的 5 个正确值包含两个父模型自行改对的订单字段，不能全部归功于调查。

### 分支核对成功和交付失败出现在同一次请求

渲染题第二个案例的两份候选给出了 58 和 48 点。根据输入 49 帧、2 个工作线程，从已读整数关系分别得出 5 个分块、3 轮。分块未达到 8，折扣条件为假。按该条规则推出 54 点，两个候选都与此矛盾。

第一次追加测试中，费用条件占据三个选择名额。最终点数均正确，四项耗时仍错，整题 0/4。最终版让费用和耗时分开占两个选择。八个条件推导结果都正确，父模型仍返回原有错误草稿，整题仍为 0/4。订单题中有些地区信息只来自两个候选的相同字段，运行时可以检查条件，不据此宣称总价已被核实。

### 重复显示字段摘要的对照已撤回

为检查呈现方式，固定上述真实调查回复，再仅让父模型作答。使用两组多处错误渲染草稿和一组部分错误草稿，交替先后顺序。原分组表分别答对 3、4、4 项，另加一份按案例命名的数值摘要分别为 0、3、0 项，合计 11/12 和 3/12。每组均为一次父请求。该小样本未支持保留重复摘要，提交采用原分组版本。

两臂的盲算、核验请求摘要和返回的检查内容相同。除去可选摘要后，完整的父请求摘要仍有差异，且同一个错误样本重复出现。这个对照不能证明摘要本身导致了退步。上述成绩不计入整题主对照。

## 3. 到另一个任务重新用到时才邀请提炼

[延迟触发逻辑](../../../crates/agent-runtime/src/actor/evidence_review/delivery.rs)使用同一会话现有任务目录的已提交验证观察。设置 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_VERIFICATION_NOTES=reuse`。当前任务独立完成有效验证后，逆序查看至多 32 个其他任务。要求相同检查身份和来源范围、相同来源摘要、先前成功退出的只读验证、可识别的封存引用及相同文件观察版本。这个判断仅产生重复使用信号。没有权限复用旧验证，没有向当前候选复制旧任务文本、旧回答、旧调用 ID 或先前笔记。

[父模型](../../../crates/agent-runtime/src/actor/task_notes/verified.rs)可选择 `put` 记录自己的经验，也可选择 `retain` 只保存当前检查，或直接跳过。只有实际消费邀请、通过既有校验并完成写入才有笔记。持久化、换版、退役和项目发布权限不变。

[测试](../../../crates/agent-compose/tests/coding_revision/project_memory.rs)通过同一命名会话反复保存、关闭、重新启动 Runtime，使用真实的项目文件和验证配方，模型操作为脚本指定。首次检查不邀请，同一任务重开复验仍不邀请。另一任务重新核对相同内容后收到邀请并接受，笔记仅绑定本轮读取和本次验证。重开该任务能查到第 1 版，未重复邀请。更改来源后换到新任务，查不到前一任务的私有笔记，也未收到不匹配的邀请。

初步尝试在已有活动任务的命令行会话中直接启动新目标时，宿主按预期拒绝。正式测试通过既有 Runtime 焦点切换接口完成，保留了 CLI 的活动任务保护。本次没有实模跨任务保存或提炼的采用率数据。也未将任务目录未命中视为从未发生过检查。

## 4. 核账和回归

[实模记录](LIVE.json)按原裁判复算了 30 次主试验和 6 次呈现试验的最终答复。三个版本的 Windows 程序 SHA-256 前缀依次为 `6fc60994a8b2`、`f71127eacbb5` 和 `826dd41070b7`。附加对照中的重复摘要版本为 `8d149e6e494f`，已撤回。呈现试验分组表的三次请求共用 19,208 输入、13,056 命中、561 输出 token，重复摘要组为 19,302、13,056、561。

本次只使用合成题目和 Magpie 的 `opencode-zen-free/deepseek-v4.1-flash-free` 路由。分析时分开计入固定响应和实际转发。57 次真实响应均能凭唯一响应 ID 的摘要和用量对应到网关记录。累计输入 326,394 token，其中命中 223,744，输出 8,923。网关均报告免费、金额为零。共用路由和重复输入影响命中，无法由此推出成本节省。没有自动安排后续请求。

[本地核对](CONTROL.json)在 Windows 和 Ubuntu 上各跑了 6 组 × 4 种模式，以及弃答、重复、伪造、保留父决策、保留父输入五项保护场景。基线与原模式在每个平台上比较一致，跨平台的关联、条件核对和保护结果一致。保留了平台请求字节差异。Ubuntu 程序摘要前缀为 `a0846d5dc6fa`，另通过四项反例单测和一项跨任务重启集成测试。

Windows 在主线归档加本轮源码的隔离副本中编译，排除了共享工作树的其他改动。核对了基线中 6,930 条编译相关路径及本轮 9 个 Rust 文件和 3 个脚本。分阶段验证的 Rust 目标按测试套件去重，共 2,010 项通过、13 项忽略、0 项失败。最终分组版重跑了格式、工作区 Clippy、Runtime 单测、Compose 库与四个集成目标。另有 21 项 Python 测试通过。未运行全部工作区测试或托管 CI。

```powershell
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-contracts -p tool-runtime -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session -j 3 -- --test-threads=2
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 delayed_record_requires -- --test-threads=2
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 -m unittest discover -s scripts/tests -p test_project_memory_pair.py
```

以下命令中的 `$run` 指本次临时目录。基线、首轮、最终版程序分别为 `before.exe`、`contrast.exe`、`grouped.exe`。首条为[最终版离线对照](../../../scripts/premise_review_loopback.py)，其余为首轮版本上运行的已有流程回归。压力用例 9 项通过，恢复用例 25 项中 8 项交付、17 项按预期拒绝，其中一项为最后时刻的来源变更。

```powershell
python -B -X utf8 scripts/premise_review_loopback.py --baseline $run/before.exe --binary $run/grouped.exe --output $run/grouped-control
python -B -X utf8 scripts/grounded_review_loopback.py --baseline $run/before.exe --binary $run/contrast.exe --output $run/grounded
python -B -X utf8 scripts/verified_note_loopback.py --binary $run/contrast.exe --output $run/verified
python -B -X utf8 scripts/derived_rule_resume_loopback.py --binary $run/contrast.exe --output $run/rule-cycle
python -B -X utf8 scripts/cumulative_closeout_native.py --binary $run/contrast.exe --output $run/closeout
python -B -X utf8 scripts/context_evidence_native.py --pressure --binary $run/contrast.exe --work $run/pressure
python -B -X utf8 scripts/review_recovery_native.py --binary $run/contrast.exe --work $run/recovery
```

## 5. 下一步判断

先验证父模型如何处理已经交到它手中的冲突。固定同一请求、同一组草稿和核验结果，分别记录能否判断条件确实适用、能否发现单位差异、能否只修改错误字段，以及能否在证据不足时保留不确定性。记忆另设不显示邀请的对照，观察第二个任务是否主动整理，之后是否减少了重复调查并保持换版敏感。当前结果不足以提高默认调用额度或自动写入长期记忆。
