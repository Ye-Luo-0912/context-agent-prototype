# 多文件阅读视图的行范围选择

**模型已能选取需要一起保留的代码行，真实初审没有主动使用。** 在上次的固定读取序列里，脚本选了商品和地区两段代码，六份文件的关键行从 0/11 次同时在场提高到 3/11 次。Windows 请求体总量增加 2.72%，Ubuntu 增加 2.64%。另一次真实初审只有 1/4 单答对。实验继续默认关闭。

本轮基于 `main` 的 `51758496`。复用了[原结算审查](../continuation-behavior-20261222/REPORT.md)的合成项目、初始题面、评分规则和窗口。上次同阶段重复读取 73 次，其中 68 次在发出读取前缺少完整同版区间。目标是让模型从读过的正文中选择少量行，降低不同文件相互挤占的机会，同时保留显式重读和必要证据。

## 模型怎样选择

[会话用法](../../AGENT_RUNTIME_SESSION.md#让模型一起查看多个文件的关键行)和[配置参考](../../CONFIGURATION.md#turn-local-read-ranges)说明了开关和参数。

- 沿用 `FOCUS_AGENT_CONTEXT_BLOCKS=1` 与 `FOCUS_AGENT_READ_VIEW=1`。已有的 `focus` 和 `background` 按路径调整阅读顺序。新增的匿名视图使用 `context.manage` 的 `op=view` 和 `ranges`。只有版本查询可用，且当前工具快照实际包含此参数，才接受请求。一次至多 8 个不同文件、合计 64 行、4,096 个 UTF-8 字节，字节包括摘录头和行号。空数组清除。
- [接收逻辑](../../../crates/agent-runtime/src/actor/read_view.rs)沿用 Core 已准入的操作、当前任务、回合、调用 ID 和参数摘要。[范围绑定](../../../crates/agent-runtime/src/actor/read_view/ranges.rs)从当前批次之前的原生 `fs.read` 找到文件最近的完整读取页，核对实际版本、绝对行号、完整性和页边界。不能把两个不连续的页面拼成已读依据，也不能引用同批其他调用。失败时保留原视图。选择只在本回合有效，不保存为命名视图。
- [复核](../../../crates/agent-runtime/src/actor/revalidation.rs)在已有的有界版本查询中排队，不增加封存正文读取候选，不给文件或记忆增加权限。版本变化、删除或未确认时，旧选择不能用来证明现行内容，后续显式读取仍可查看新版。恢复机制、存储保留期和任务完成判定保持原状。
- [组装请求](../../../crates/agent-runtime/src/actor/model.rs)在预算计算前仅投影旧交换的临时副本。新一批读取仍按其自身范围返回。对当前有效正文，用户点名、下一步点名、验证或笔记所依赖的文件以及含供应商不透明续接状态的历史不做区间缩写。引用旧页面的一小段不会产生整文件覆盖。最终发送时使用现有工具消息或用户角色的恢复正文，绝不把外部文件写进系统指令。
- 区间偏好可能因预算落选。实际可见窗口经过完整性、版本、路径和行号检查后，有空间才发送用户角色的 `read_range_status`。它报告 `outside_window` 或 `version_unconfirmed`。没有状态消息也可能只是装不下。

开发中只检查工具消息时，最初的四项测试通过。扩大到整份请求后发现，历史上下文仍可能把旧的整页再次装入。现在[历史投影](../../../crates/agent-runtime/src/actor/model/background_reads.rs)从原始原生观察恢复精确边界，只将对应的可选副本缩成描述，并从正文消费回执排除其 ID。固定、必需与前台材料保留自己的规则。完整回执、原始正文和工具调用配对不变。

## 真实模型初审

[初审记录](INITIAL.json)包含计划、摘要、实际评分、合成订单答案、逐请求工具参数、输入和覆盖。只跑初审，未重做换版、改题或其他委派组。原题没有要求记笔记、使用视图或委派。全新工作区内沿用 `choice`，另开上述两个实验开关。模型为 `opencode-zen-free/deepseek-v4.1-flash-free`，走本机 Magpie 的 Chat 协议。窗口 10,240，最多 24 次决策和 24 次转发，累计输入 300,000、输出 50,000，单次输出上限 3,072，最终复核一次。

| 检查项 | 实际观察 |
| --- | --- |
| 请求与交付 | 22 次父请求，0 次子请求。当前指令的答复已提交，停止原因为 `final_review_limit` |
| 区间能力 | 18 次请求体含 `ranges` 参数定义，和工具计划一致。0 次视图提案 |
| 读取 | 共 56 次，55 次成功。47 次与本阶段先前读取的路径、版本和行段完全相同。47 次重读前均缺少对应的完整直接窗口 |
| 模型自己的选择 | 地区表第 100 至 152 行和第 1 至 40 行分别读取 3 次。第 18 次决策把起止行写成 100 到 40，被拒绝。商品表始终读整份 |
| 现行依据 | 0/22 次同时带齐六份文件关键行。最后一轮只登记入口和商品表的直接正文 |
| 评分 | 只有 `oak_forbidden` 正确。另三单金额或规则错误。四单的来源列表均合格 |
| 用量 | 输入 174,979，其中缓存读取 86,144，占 49.23%。输出 4,440。缓存写入量未确认，直接现金回执均为 0 |

[前次自主组](../continuation-behavior-20261222/RESULTS.json)初审用 15 次父请求、27 次读取，同样答对 1 单。本次用了更多请求和读取。两次均为单样本，没有随机排序或独立缓存分区，开关、工具预算和模型决策也会改变实际装入的材料。不能把差异归因于某个功能，也不能从这次没有主动选择推断所有模型都不会用。

**用量核对。** 最初配置了 10 个观察标记，本地中继最多允许 8 个，初始化即拒绝。原目录只有计划和合成项目，未创建账本、启动会话或发出模型请求。保留原计划，精简到 8 个标记再启动。实际完成的 22 次转发均有操作匹配、用量和结算，0 次中继拒绝、0 次本机重试、0 次未结。用 `magpie.com usage --csv --last 2h` 在内存筛选模型，8 次通过响应 ID 摘要精确匹配。另 14 次存在流内 ID 冲突，各按时间窗口前后放宽 1 秒、输入、缓存和输出三项计数找到唯一候选。所有匹配行及候选行均显示原模型、状态 200、未转交、未切换和零现金费用。候选保留较弱的归因。未用任何一次含糊记录换取额外请求。

初审前冻结的二进制摘要见 `INITIAL.json`。最终 Windows 构建的运行时代码仅去掉 Clippy 指出的比较表达式多余借用，另补了两项测试。最终二进制做了以下本地复放，未再次调用供应商。

## 两组离线对照

[复放脚本](../../../scripts/read_range_view_loopback.py)通过真实 `agent-session`、本机 Chat 服务和合成计量中继发送固定动作。每组都用相同的任务、权限、窗口和模拟用量反馈。脚本检查原始调用和读取回执，逐项比较 `model_dispatch_recorded_v1` 与 `context_consumed`，对两个关键区间再核对请求中的文本。关键行按照[原审计口径](../../../scripts/audit_continuation_behavior.py)计算，仅承认同版完整区间，不能涵盖模型曾经看过的其他摘要或记忆。最终答复使用占位文字，字节统计到首次提出答复的请求为止。下列对照只测装入效果。

### 固定上次的 25 次成功读取

[逐请求结果](WINDOWS.json)使用原自主组首次答复前的 12 批读取。每组发出 14 次本地请求，统计前 13 次。第 2 批读完所有文件后，从请求 3 到 13 检查依据是否同时在场。控制组保留原来的后台读取压缩和记忆自主开关。

| 设置 | 关键行齐全 | Windows 请求字节 | Ubuntu 请求字节 |
| --- | ---: | ---: | ---: |
| 两个阅读视图开关关闭 | 0/11 | 322,812 | 322,838 |
| 改动前构建，打开原有阅读视图 | 0/11 | 332,610 | 332,636 |
| 最终构建，允许按行选择但未选择 | 0/11 | 322,604 | 322,630 |
| 最终构建，脚本选择两段 | 3/11 | 331,385 | 331,154 |

- 开启视图时，脚本直到第 3 次才看到商品表第 1 至 4 行，第 5 次才看到地区表第 147 至 152 行。脚本事先知道行号，在第 5 批原有读取之外加了一次视图调用。两段在此后的 8 次请求中有 6 次同时可见。第 7、10、13 次请求带齐六份文件的关键行。第 6 次收到了地区表未装入的提示，第 11 次也缺一段，但没有收到提示。
- 相比旧版阅读视图，新增参数首次出现的第 2 次请求在两端都增加 486 字节。整体请求体还受预算裁剪影响。未选择时请求体更小，有些轮次也缺了更多关键行。上次直接把后续完整读取改成窄读取的脚本达到 9/11。本次仍交付刚请求的原始读取页，只调整更早的副本。
- Windows 的关闭组与[原本地回放](../continuation-behavior-20261222/WINDOWS.json)前 13 次的缺失模块和请求字节逐项相同。

### 固定本次实模的 56 次读取尝试

[逐请求结果](TRACE.json)保留真实初审的 20 批读取和失败调用，替换为等长调用 ID，仍使用本地模型替身。每组 22 次请求。原顺序组前 21 次缺失的模块与实模记录逐项一致。第 4 批第一次主动缩读，选了地区表 100 至 152 行。第 5 次请求收到这段。表中区间覆盖统计第 5 至 21 次，包含共同的首次出现。六份关键依据从第 3 次开始统计。

| 设置 | 该区间在场 | 六份关键依据齐全 | Windows 请求字节 | Ubuntu 请求字节 |
| --- | ---: | ---: | ---: | ---: |
| 原顺序、未选择 | 6/17 | 0/19 | 545,829 | 545,871 |
| 另开现有 `FOCUS_AGENT_NATURAL_FOCUS=1` | 9/17 | 0/19 | 553,159 | 553,201 |
| 脚本在第 5 批用 `ranges` 选择这段 | 10/17 | 0/19 | 550,159 | 550,201 |

模型实际缩小了读取范围。将它选为后续偏好的动作由脚本补入。三组中，商品与地区两处关键行都只在第 8、10 次请求同时出现。**保住地区表的一段，仍会缺商品表、报价、折扣或运费依据。** 因此下一次优先比较模型能否选好一组短区间。现有 `FOCUS_AGENT_CONTEXT_CHOICES` 可以随 `fs.read` 调整本次读取的恢复优先级。跨文件组合选择和直接跳过应分开计量，不能只追求某段出现次数。

## 验证与重现

Windows 使用基线源码导出目录，只同步本轮改动，排除共享工作树中其他未提交开发。Ubuntu 使用 WSL2 独立目录。分别用 `cargo build --locked --offline -p agent-tui --bin agent-session -j 3` 构建 `51758496` 和本次源码。两端[七项新增集成测试](../../../crates/agent-compose/tests/coding_revision/read_ranges.rs)通过，覆盖同批拒绝、跨页范围、UTF-8 与总行数、无效选择保留前次、清除、关闭开关、点名保护、完整重读、换版和删除。Ubuntu 仅运行这些集成测试和本地复放。

设 `$BASE` 和 `$BINARY` 为两份二进制路径，`$OUT` 为新的输出目录。以下命令仅使用本地数据。

```sh
python -B -X utf8 scripts/read_range_view_loopback.py --baseline "$BASE" --binary "$BINARY" --output "$OUT" --sample docs/reviews/read-ranges-20261222/INITIAL.json
cargo test --locked --offline -p agent-compose --test coding_revision_completion -j 3 read_ranges::
```

Windows 另运行以下命令。Rust 共 1,192 项通过、7 项忽略，包含上述 7 项新增用例。Python 两组定向测试共 11 项通过。格式、全工作区 Clippy 和文档结构检查通过。没有运行托管 CI 或全工作区所有测试。

```sh
cargo fmt --all -- --check
cargo clippy --offline --locked --workspace --all-targets -j 3 -- -D warnings
cargo test --locked --offline -p agent-runtime --lib -j 3 -- --test-threads=3 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 3 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test task_manage_schema_feedback --test autonomous_execution -j 3 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 3 -- --test-threads=2 --quiet
python -B -X utf8 -m unittest discover -s scripts/tests -p test_continuation_behavior.py -v
python -B -X utf8 -m unittest discover -s scripts -p test_subagent_research_trial.py
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```

真实的反向行号错误还暴露了[审计脚本](../../../scripts/audit_continuation_behavior.py)只读顶层失败分类的问题。现优先记录原生分类，再兼容运行时和旧版字段，不把失败计入成功读取。用原始会话重审上次 69 次转发，`PLAN.json`、`RESULTS.json` 和 `REQUESTS.csv` 均与冻结文件逐字节一致。
