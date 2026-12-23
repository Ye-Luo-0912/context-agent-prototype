# 有来源的操作数、按需核验与验证记录

2026-12-23 · 本地 `main` 基线 `ad9b737d` · [使用说明](../../AGENT_RUNTIME_SESSION.md#按来源核算操作数) · [本地回执](CONTROL.json) · [实模逐项证据](LIVE.json)

**两项实验能力均保持默认关闭。** 最终配置能给每个被接受的操作数标出位置，也能只返回分支判断。真实核验模型仍频繁选错计算规则。追加试验中父答复对了 17/24 个场景，转交的 9 条核算却仅 1 条与裁判相同。验证检查点可以形成任务笔记，只有一次实际保存邀请到达真实模型，模型跳过了它。

## 先看六处双方都算错的数值

[上轮](../derivation-20261223/REPORT.md)有六处父草稿和盲算答案都错。本次继续用完整的原题、原裁判、同一组草稿和第一次盲算答复。以下是第二阶段实模核验与父答复。空白核验用「未转交」表示，可能是省略、输入无效或装包受限。父模型自行作答，运行时不改写答案。

| 题目与场景 | 字段 | 草稿 | 盲算 | 新核验 | 父答复 | 正确值 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 部分错误订单 cedar_paid | total | 2701 | 3710 | −2500 | 2700 | 2700 |
| 历史错误订单 cedar_free | discount | 100 | 240 | 3740 | 375 | 375 |
| 历史错误订单 cedar_free | total | 500 | 3510 | 5690 | 3375 | 3375 |
| 渲染 second | credits | 58 | 48 | 未转交 | 58 | 54 |
| 渲染 third | credits | 81 | 69 | 未转交 | 81 | 77 |
| 渲染 fourth | credits | 117 | 95 | 未转交 | 117 | 113 |

例如，模型从商品表正确找到单价 1,250，找到数量 3 和折扣规则中的 10，却提交了 `1250 × 3 − 10`，得到 3,740。应按折扣规则向下整除 10，得到 375。父模型给出了 375。这里只能确认父答复和独立核验不同，无法归因于哪条提示。

## 按需分工

- 父模型保留用户问题和原草稿。第一次独立请求仍看原题及原页，负责找出差异。没有数字分歧时不再派发。第二次请求使用原有复核额度，不增加 Agent 层级。题目中没有单一可绑定的 JSON 输入表、争议字段没有对应的案例 ID，或者没有可用的源码数字时，跳过这一步，保留已有比较。
- [操作数绑定](../../../crates/agent-runtime/src/actor/evidence_review/derivation/operands.rs)只用用户表里的整数位置、当轮获准且完整的编号原页，以及同一核验项中更早的结果。最多 48 个源码位置。记录路径、修订、绝对行和行内 UTF-8 字节位置。简单双引号键开头的映射行需要匹配该案例参数。只做词法定位，不把位置认定为完整语法树或已生效的分支。
- [受限算术](../../../crates/agent-runtime/src/actor/evidence_review/arithmetic.rs)接受显式引用的步骤序列，或单个普通算式。序列使用 `A`、`K`、`T` 三种引用，禁止裸数字、其他案例的中间量、未来步骤和未参与结论的步骤。普通算式中的每个数字须唯一匹配输入或所引行段中的可选数字。目录达到上限、歧义或无来源时拒绝推断。自动匹配标有 `matched_literals`，它只确认可能位置，不能确认作者意图。
- 核验模型可在最后一步使用比较运算，检查一个分支条件。运行时返回布尔值，父模型仍需结合原文判断这个条件是否相关。没有新的代码执行、验证权限、自动执行命令或额外重试。
- [父请求装包](../../../crates/agent-runtime/src/actor/evidence_review/derivation.rs)保留此前的版本复验、同版证据、草稿摘要、指令身份、父决策预留和 1,400 字节上限。附加的操作数信息会挤占显示空间，未装入的核验项计入 `unchecked`。不能把未显示的项目当作没有分歧。

## 实模对照

六组使用两道题和三种草稿。每组固定前三次请求，分别是读取、提供草稿和复用原始盲算答复。核对盲算输入摘要，沿用已记录的用量。第四次决策起由实际模型处理，计入一次真实交付或后续必要动作。每组窗口 10,240，父答复输出上限 3,072，核验输出上限 512。每个任务沿用 24 次决策、300,000 累计输入、50,000 累计输出。以下请求与用量只统计转发给供应商的部分。

首轮两种配置轮换顺序，各 6 次。追加试验仅运行修订后的配置。单个配置每格只有一次，组间重复读取和缓存预热情况不同。

| 配置 | 正确场景 / 24 | 纠正 / 改错 | 整题通过 / 6 | 转交核算 / 26 | 核算值符合裁判 | 请求 | 输入 / 其中命中 / 输出 token |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 原有 derive | 14 | 1 / 2 | 3 | 18 | 10 | 14 | 77,301 / 39,168 / 2,977 |
| 首轮 grounded，仅显式引用 | 16 | 1 / 0 | 3 | 1 | 0 | 11 | 53,076 / 33,536 / 2,558 |
| 追加 grounded，开放唯一匹配 | 17 | 4 / 2 | 2 | 9 | 1 | 11 | 54,448 / 39,424 / 2,429 |

首轮出现把字符串当金额、引用未来步骤、把另一商品的单价用于当前行等错误。调整后额外标出每个案例允许引用的整数位置，并允许唯一匹配的单式。追加试验只有一条结果使用了普通算式匹配，得到正确的 113 点。其余为显式引用。不能将通过条数的全部变化归因于这一个改动。全部三组中都没有实模主动返回可接受的分支条件测试。新增组合的整题通过数低于原配置，不据此推广。

首轮程序摘要前缀为 `4106bdf1de16`，最终版本为 `04229b04961b`。[实模记录](LIVE.json)中的 `real` 和 `revised` 对应这两个版本。只有最后一个版本进入本次提交。

## 验证成功后给模型一个可选择的记录

同时开启 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 和 `FOCUS_AGENT_VERIFICATION_NOTES=1` 时，[原有记忆机会](../../../crates/agent-runtime/src/actor/evidence_review/delivery.rs)可改为一张有依据的历史检查候选。由本轮成功的原生验证回执触发，必须有当前版本的真实文件观察。支持同一验证身份的非零退出后成功、重复通过和多文件观察。遇到已知身份不稳定、没有可用来源、上一次已尝试记录或没有决策余量时跳过。已有同配方同版本的任务工作记录可以抑制重复邀请，不能免除验证。

[候选和写前检查](../../../crates/agent-runtime/src/actor/task_notes/verified.rs)绑定实际父请求、指令修订、消费位置和工具定义。父模型只能在当次决策单独使用 `task.notes retain`，也可以选择跳过或用已有工具自己撰写解释。保存后得到 `work` 类型的任务笔记，包含回执、来源身份和对应版本。文件与验证同期出现，不代表这些文件都获得了测试覆盖。记录不提供新的权限或验收状态，未自动发布。

- [集成测试](../../../crates/agent-compose/tests/coding_revision/project_memory.rs)使用真实验证与工作区，不开放项目记忆工具，检查先失败后修复的两次回执。正确编号能保存，错误编号和收到邀请后换版均不写入。
- [重启测试](../../../scripts/verified_note_loopback.py)比较关闭、跳过和接受三种动作。接受时先获得第 1 版记录，重启重新验证相同文件，未再提供相同候选。只修改 `calc.py` 后，原记录显示 `source_changed` 并只列出该文件。这个过程使用预设模型动作。
- 实模另做两次验证后的选择测试。先固定读取 `calc.py` 和测试文件，再执行同一套已注册 Python 单元测试。任务未要求保存笔记。两组都只使用一次真实父请求，都通过 `task.manage` 交付。开启组实际看到一次邀请，未调用 `task.notes`。尚无主动复用的实模证据。

### 验证口径和限制

全部请求使用现有回环网关中的 `opencode-zen-free/deepseek-v4.1-flash-free`。首轮 25 次、追加 11 次、检查记录测试 2 次，共 38 次。网关记录中的服务模型、响应 ID 摘要、输入、缓存命中、输出与中继回执匹配，均无替换或转交，免费路由和现金零值均有记录。总输入 195,286 token，其中命中 113,152，输出 8,453。没有把命中率差异换算成费用收益。

初次本地调试发现对照表新增绑定列时数组越界，已改为显式追加元素，并在实际请求上复验。另一次测试配置的输出上限超过本地中继额度，在转发前被拒绝。把测试配置调回原额度后用新目录复测。没有放宽来源或账本检查，未修改历史实验。

[本机记录](CONTROL.json)包含两端程序摘要、原题引用、固定核算、保护场景及跨重启结果。固定核算中，脚本按六个目标字段优先的顺序提交正确算式。原配置展示 26/26，最终配置带来源信息后展示 15/26，六个目标均能入包。这个排序使用了测试答案，只用于本地机制验收。实模没有得到排序、预设算式或正确性提示。

### 本地复现

使用基线归档和本次改动隔离构建，核对 6,928 个基线路径、14 个 Rust 文件及 4 个脚本。未纳入共享工作树其他开发。Windows 和 Ubuntu 均设置 `CARGO_PROFILE_DEV_DEBUG=0` 与 `RUST_MIN_STACK=8388608`。以下命令使用新的输出目录。BASE 是基线程序，BINARY 是本次构建。脚本的命令行只使用本地替身。

```sh
cargo build --locked --offline -p agent-tui --bin agent-session -j 3
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 verification_candidate_is_local -- --test-threads=2
cargo test --locked --offline -p agent-runtime --lib -j 3 -- evidence_review::derivation:: --test-threads=2
python -B -X utf8 scripts/grounded_review_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$ROOT/controls"
python -B -X utf8 scripts/verified_note_loopback.py --binary "$BINARY" --output "$ROOT/notes"
```

两个平台均通过最终回放。Ubuntu 的定向 Rust 测试在首轮执行。Windows 先执行下列定向套件，在增加唯一匹配及重复邀请抑制后重跑 Runtime、Compose、格式及 Clippy。合并计数去重后为 2,005 项通过、13 项忽略。另有 21 项 Python 测试、累计输入收尾、9 个证据压力场景、25 个恢复场景和旧版核验与记忆回归。没有运行工作区全部测试、托管 CI 或付费试验。

```sh
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-contracts -p tool-runtime -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session -j 3 -- --test-threads=2
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 -m unittest discover -s scripts/tests -p test_project_memory_pair.py
python -B -X utf8 scripts/derived_rule_resume_loopback.py --binary "$BINARY" --output $ROOT/rule-cycle
python -B -X utf8 scripts/derivation_review_loopback.py --baseline "$BASE" --binary "$BINARY" --output $ROOT/legacy
python -B -X utf8 scripts/memory_watch_loopback.py --binary "$BINARY" --output $ROOT/watch --decisions
python -B -X utf8 scripts/cumulative_closeout_native.py --binary "$BINARY" --output $ROOT/closeout
python -B -X utf8 scripts/context_evidence_native.py --pressure --binary "$BINARY" --work $ROOT/pressure
python -B -X utf8 scripts/review_recovery_native.py --binary "$BINARY" --work $ROOT/recovery
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```

下一项建议让核验模型优先检验高影响分支，例如是否应当免运费。一次比较的真值、选择哪条规则、最终数值以及父模型的取舍应分别评估。保留弃答和直接交付路径，未安排自动续跑。
