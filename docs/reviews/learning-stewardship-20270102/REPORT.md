# 读取试验的实际成本、跨会话结论复核和重启后的修订

一次调查节省的步骤可能还不够支付提出和维护这项经验的开销。这轮把两笔账放回模型的决策现场，同时让它能核对不同会话留下的结论，选择保留、修订或跳过。

**建议先在需要反复调查同一组文件的会话中试用。** `FOCUS_AGENT_LEARNING_REVIEW=1` 默认关闭。它沿用有检查点的命名项目、记忆管理、自主调查、`deliberate` 和可识别的工作量配置。发布历史、公开修订、搜索工具保留仍各自配置。复盘没有给模型增加发布、删除、审批或关闭持久任务的权限。

[操作示例](../../AGENT_RUNTIME_SESSION.md#判断读取试验有没有省下决策) · [配置](../../CONFIGURATION.md) · [读取试验](EDITS.json) · [发布比较](PUBLICATIONS.json) · [任务生命周期](LIFECYCLE.json) · [验证记录](CHECKS.json)

## 提出一个试验，什么时候才合算

在[读取试验场景](../../../scripts/learning_review_loopback.py)中，原始调查先搜索，再读用户已经指明的两份文件。作者建议下次先读，其他任务独立处理不同的问题。三个后续任务各少用一次父决策，第四个问题确实需要补搜，于是停止推荐。作者回来后能在开场提示中看到反例和当时的决策差值。

| 九个回合的同一组任务 | 模型请求 | 提议和撤回所用请求 | 请求体总字节 | 相邻工具表变化 |
|---|---:|---:|---:|---:|
| 上一版程序 | 30 | 6 | 590,718 | 20 |
| 本版关闭复盘 | 30 | 6 | 590,718 | 20 |
| 开启复盘，编辑后另外答复 | 30 | 6 | 591,303 | 20 |
| 开启复盘，编辑时附上答复 | 28 | 4 | 548,398 | 18 |

合并答复比开启复盘后分开答复少 42,905 字节，比关闭复盘少 42,320 字节。只开启提示、依旧分开答复则增加了 585 字节。四组均保留独立的列出候选与编辑步骤。九个回合包含建立发布、原始调查、提议、四次后续尝试、撤回和最后一次查看结果。

### 作者能看到的成本

| 在同一份当前证据上的操作 | 决策次数 | 请求体字节 | 如何计入 |
|---|---:|---:|---|
| 原调查 | 4 | 70,051 | 作为比较起点 |
| 提议与答复 | 2 | 41,897 | 扣除 2 次管理决策 |
| 三个新问题 | 每题 3 | 57,734、57,743、57,770 | 与原调查相比共少 3 次 |
| 需要补搜的问题 | 4 | 78,608 | 未节省，暂停推荐 |
| 撤回与答复 | 2 | 42,265 | 再扣除 2 次管理决策 |
| 单独查看结果 | 2 | 42,822 | 计入全程开销，单列在编辑成本之外 |

因此，撤回前 `saved_after_edits` 为 **+1**，撤回后为 **−1**。一个正数并不能否定已经发生的反例。若把最后一次专门查看结果也当作本场景的维护开销，三次局部节省要面对六次管理与查看决策。普通列表还可能用于其他目的，运行时不会把它全部算给某项试验。这里也没有为每个新问题分别执行一次原路线，差值不能解释为已经证实的因果收益。

- 收到更正的快答、不同的证据范围和单独运行检查的尝试不能贡献节省。一次尝试暴露给多个试验时单列，避免重复计功。独立支持票仍按任务和问题去重。
- 只在原交付的读取依据中记录可确认的提议与撤回回合、操作身份和决策次数。后续观察从保留的记录重算，作者的私人账目不进入其他任务。撤回后仍可查看差值，不再发出建议。超过最近 32 个其他任务的观察范围后，相应尝试退出统计。旧记录被正常淘汰时一并释放这笔账。
- 只有相关操作在本次工具表中可用、列表已随提示实际送达并被消费，模型才能选择其中一个候选。候选只标识本地试验，权限检查仍由 Core 负责。只有 `reply_with` 明确列出的动作能附上答复。提交成功并通过检查点后，运行时把已有草稿送入正常答复流程。是否需要额外审查由原来的规则决定。这两个管理回合都没有额外的自主复核请求。
- 默认关闭时沿用既有路径。旧检查点没有对应收据时不会把未知成本当零。写入新收据的会话在降级前应备份。新程序也能打开此前没有收据的记录。

源码入口包括 `crates/agent-runtime/src/actor/project_memory/guide/controls.rs` 的 `trial_invitation`，同目录 `controls/delivery.rs` 的 `begin_trial_accounting`、`record_trial_delivery`，以及 `crates/agent-runtime/src/execution/task_notes/guide_outcomes/trials/work.rs` 的 `decision_balance`。正常答复仍由 `actor/task_notes.rs` 与 `actor/turn.rs` 的既有提交路径处理。

## 不同会话对同一份原件有不同理解

[跨会话场景](../../../scripts/publication_review_loopback.py)建立了两个独立的发布者和一个接手者。一个发布者认为告警也使用普通通道，另一个指出告警有例外。接手者先查看摘要，再从提示中的文件路径出发，在一次批量读取中核对策略和调用者。脚本仅从实际送达的编号原文中解析通道。

- 原件没有变化时，接手者看到了两种表述，读到告警通道为 `cobalt`。第二次实验在两次发布之间把调用者改到 `jade`，接手者识别到引用版本有变化，依据新文件保留了新的解释。
- 两次实验都产生带适用条件和被排除解释的私有判断。另一个命名会话仍能看到同一对原始发布及原版本，拿不到接手者的私有笔记。写入前重新查询两条发布并检查当前文件。两次检查没有跨存储的事务保证。私有判断只绑定直接读取的原件，后续公开仍需单独审批。
- 旧候选、减少引用文件和提交前变更原件都未写入笔记。已有同版本原件的关注记录时，运行时给出那条笔记的精确查看入口。笔记空间满时，模型可以查看已有的 16 条记录。原记录均未被替换。
- 只收到部分文件、不完整分页、第三条竞争记录或不同的文件范围时没有生成保存候选。相同文本和相同文件版本只提醒核对。对导航、规则等有计划内容的记录，摘要可能隐藏关键差异，运行时在摘要化前排除这类页面。

比较提示限制在 768 字节内。只处理当前指令先搜索发布、再直接核对整组原件的路径。每个候选绑定本次已消费的提示、指令版本和下一次独立调用。候选不能代替当前文件读取，也不能赋予编辑其他发布者记录的权限。

实现见 `actor/project_memory.rs` 的搜索结果投影、`actor/project_memory/reconciliation.rs` 的 `from_page`、`inspect_local`、`reviewed`、`confirm` 及 `actor/project_memory/learning.rs` 的 `reviewed_pair`。参数校验在 `crates/agent-contracts/src/task_notes.rs`，私有写入与持久化仍走 `actor/task_notes.rs`。

## 带着旧判断重新开始和结束任务

[生命周期场景](../../../scripts/learning_lifecycle_loopback.py)让先前保存的私有笔记继续关注两份文件。重开前只把调用者里的告警通道改成 `bamboo`。两种路径都读到相同的两份当前原件，更新同一条笔记到第 2 版，再次打开确认版本、原文和有效状态。

| 只统计重开后的修订回合 | 请求 | 工具调用 | 请求体字节 |
|---|---:|---:|---:|
| 先打开原笔记核对文件清单 | 4 | 4 | 80,313 |
| 直接使用本次关注提示里的原件范围 | 3 | 3 | 56,357 |

第二种少一次列表查看和 23,956 字节，约 29.8%。两个文件参数都取自当时可见的提示或原笔记。新提示仍区分发生变化的文件与复核需要的全部原件。刚启动的进程有时还没有可用的累计用量记录。此时可以展示文件范围，但不能推定仍有编辑预算。只有实际读齐、当前请求保留完整证据，且预算与可见工具允许时，才会建议沿用原 ID、修订号和关注状态的操作。工具名取自适配器映射，此修正也适用于既有关注提示。

### 反例和交付边界

| 检查 | 观察结果 |
|---|---|
| 草稿错误使用 | 过期候选、输入漂移、夹杂其他工具、缺少工作量配置、关闭功能和给普通路线撤回附草稿共 6 次均拒绝。模型可另外回答。 |
| 更快但被纠正 | 一次仅答对两项的尝试被排除。撤销评价后重算，撤回试验后再次纠正也会移除相应节省。 |
| 写入后取消 | 提议已经进入检查点，随后在写文件审批前取消。没有交付或文件修改。恢复后能撤回原提议，未虚构这次管理的完整成本。 |
| 摘要中有过期来源 | 直接收尾被拒绝。新任务回读当前原件后能够保存并交付。 |
| 独立子任务 | 子任务的两次请求都没有父任务的候选、账目、预设答案或发布语句。子任务给出错误建议后，父任务按已核对的摘录答对三项。 |

关注流程见 `crates/agent-runtime/src/actor/project_memory/watch.rs`。本次用例中的“正确”只指隔离脚本比对的指定字段。普通答复依然遵循 `OperatorClosureOnly`，未产生持久任务完成事件。

## 验证方法与消耗

实际实现提交 `3b28d4ef72006928e2b8c4e483601bfdef2507a7`，加入原生场景脚本后的源码提交 `f46c1cd0784006e8ed4ce60a3715e3dd07723632`，基线 `ae030385ff7a9bde4664da528bb67788edbf6406`。从源码提交重新检出 7,450 个验证输入，逐文件与构建目录核对。清单摘要为 `72d85fe9409231b84b6eba2605cc3a700bc4a21f7d04309f82b0f859f43d38f8`。开发直接在主线进行，原有 60 个未提交文件留在共享工作区。与 `actor/model.rs` 重叠的既有修改按区块隔离。文中省略根目录的 Rust 源码位置均相对于 `crates/agent-runtime/src/`。

本地 HTTP 应答器驱动原生 `agent-session`、实际的 Runtime、Core、工具、模型请求打包、审批和检查点。每个回合使用新进程。正反顺序交换每组场景的运行顺序，使用相同的程序和辅助包。对每次请求核对传输字节、角色、工具定义大小和提示名称。逐回合核对选择、工具结果状态、审批和交付。结果与预算状态一致。随机标识和时钟仍会变化。

| 每种执行顺序 | 场景 | 回合 | 父请求 | 子请求 | 请求体字节 | 结束的工具调用 | 自主复核 | 项目审批 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 读取试验 | 5 | 45 | 146 | 0 | 2,856,801 | 103 | 30 | 5 |
| 发布比较 | 12 | 45 | 226 | 0 | 4,312,036 | 178 | 43 | 26 |
| 生命周期 | 7 | 40 | 146 | 2 | 2,949,646 | 110 | 19 | 11 |
| 总计 | 24 | 130 | 518 | 2 | 10,118,483 | 391 | 92 | 42 |

每种顺序均交付 128 个回合，另有一次主动取消和一次证据不足停止。518 次父请求均与上下文消费确认逐一匹配。工具完成数含 9 次笔记拒绝。取消场景额外启动过一次写文件请求，在等待审批时取消，没有执行或混入完成次数。16 项学习操作有检查点收据，其中 7 项同时附带答复。6 次成功的私有判断分别绑定两项公开发现。

两种顺序合计记录 260 次项目索引查找。212 次匹配并送入请求，48 次尚无目录。耗时中位数 1,131 微秒，第 95 百分位 1,584 微秒，最大 1,939 微秒。线索被接收后记录到 46 次显式项目搜索。其他搜索可以由后续操作发起。一次索引匹配无法说明模型实际遵循了建议。

### 工具表和可复用前缀

按独立传输记录分组，每种执行顺序有 496 对相邻请求。

| 同一传输内的位置 | 对数 | 工具表改变 | 前缀下界至少 1 KiB | 前缀下界至少 4 KiB |
|---|---:|---:|---:|---:|
| 父任务同一回合内 | 387 | 90 | 387 | 126 |
| 不同回合 | 106 | 61 | 106 | 0 |
| 父到子、子到子、子到父 | 各 1 | 1、0、1 | 各 0 | 各 0 |

父任务回合内有 16 对工具名相同而定义大小变化。在发布比较的 214 对相邻请求里，没有工具定义变化。九回合的读取试验从分开答复换成合并答复，相邻请求由 29 对减为 27 对，公共前缀下界的合计由 53,248 降至 49,152 字节。比较次数本身已经改变。不能仅用这些数据推算缓存命中率。

没有外部模型推理。原免费路由在本地网关的清单中可见，但没有从近期记录确认同一路由可连续调用工具且能独立核对零费用。未重放用量不明的旧请求。应答器返回固定的模拟用量，脚本选择管理动作和工作方式。这里的对照能检验运行时行为、隔离和请求体开销，真实模型采用率、任务质量、缓存读写与费用仍需独立实测。

### 开发中遇到的失败

- 第一版把任务累计轮次当作本次指令的轮次。重开时第一步已是第 5 轮，候选没有显示附带答复选项。现在从当前指令的实际起点计算，并检查列表和后续消费确认。
- 两条导航指向同一版文件的不同区间，隐藏计划后的摘要让它们看起来重复。用第 3–4 行和第 4–5 行复现后，改为在投影前确认记录类型。
- 重开时，旧关注提示只指出变化的一个文件，工具名也未映射为实际调用名。第一版在缺少用量快照时又遗漏了完整文件范围。现在分开呈现范围和可选编辑，并保留原有预算与证据门槛。
- 早期实现在已有关注记录和笔记已满时仍提供创建候选。相同样例现均转向只读查看。异常检查点中一个回合曾能同时充当调查交付与管理操作，恢复校验现拒绝身份重用。

### 本地检查

定向测试通过 233 项，其中运行时 188 项、笔记契约 16 项、项目记忆 29 项。另有 1 个供崩溃恢复测试启动的子进程用例按设计忽略。四组 Python 测试通过 770 项，跳过 22 项，平台、权限和可选环境原因列在验证记录中。格式、严格 Clippy、Host 全目标、工作区构建和 CI 分组检查均通过。

独立复跑了普通关注、带决策的关注与任务交接。无效交接没有发布答复或改动任务锚点。低预算样例省略了交接内容，空间足够时保留，两者都完成回合。

完整 Rust 工作区测试在 167 个未筛选目标中通过 4,967 项，忽略 35 项，失败 0 项。另有 9 条带筛选条件的嵌套测试结果不重复计数。逐项核对了 10 个新增用例，以及万回合工作集、千次对话后指令恢复、千个已完成任务检索、跨任务重开后释放热预算、超时取消待响应请求并保留未知回执、超时回收验证进程这六项回归。

### 既有行为对照

53 组既有回归通过。921 份本地传输记录包含 10,653 次请求，全部完成，没有未知用量、缺失模拟用量或未释放的预算预留。带摘要的 2,817 个回合包括 10,258 次父请求和 353 次子请求，另有 42 次原生边界请求。9 个带摘要的未交付和 9 个单独记录的停止事件均逐条与既有场景匹配。11 个无法重新确认结果、3 个触及累计预算、4 个主动取消。只用于检验停止行为。

2,546 次带项目索引诊断的派发都有消费确认。实际收到线索的有 1,608 次，随后记录到 433 次显式搜索。交换程序顺序复核后，反馈前、报告反馈及撤回后的三段请求，前版与本版默认配置的请求体大小逐一相等，系统内容和工具表摘要也保持一致。仅打开反馈时中间一段多了 137 字节。请求细目和历史命令见[验证记录](CHECKS.json)。

另外逐项对照前次保存在本机的同名场景。有摘要的 2,817 个回合里，保存的答复、工具步骤与成功状态、审批、笔记写入数、父子请求数和交付结果逐一相同。10,611 次请求的角色、工具定义长度和提示名称也都相同。其中 10,597 次请求体长度一致。其余差异分两类。

- 12 次出现在有意失败的验证命令之后，合计少了 66 字节。临时目录名短了 3 个字符。对照日志中验证错误的正文，替换目录名、运行标识、摘要和测试计时后内容一致。
- 两次出现在把答复误附到 `list` 的拒绝场景，均多了 15 字节。诊断更新了允许答复的操作范围，拒绝结果未变。

以上只比较已有回合摘要的记录，不含另计的原生边界请求。请求体长度相同不能证明正文完全相同。这两类差异都没有计入新工作方式的节省。

### 复现命令

Windows 本地使用 Rust 1.97.1、Python 3.12.3 和 Node 22.22.1。单独指定 `CARGO_TARGET_DIR`，`CARGO_INCREMENTAL`、`CARGO_PROFILE_DEV_DEBUG` 和 `CARGO_PROFILE_TEST_DEBUG` 均为 0。将 `$binary` 指向本次 `agent-session`，`$helper` 指向按[原有构建说明](../self-calibration-20261230/REPORT.md)以 `scripts/fixtures/verification_cycle.rs` 为入口的辅助程序。将 `$base` 指向与[前版记录](../project-continuity-20270101/CHECKS.json)核对过的主程序，`$fresh` 选择新的输出目录。逆序命令在重新检出的源码下运行。其余历史场景的逐条命令与输入摘要见 `CHECKS.json`。

```powershell
cargo test --locked --offline -j 1 -p agent-workspace -p agent-contracts --lib project_memory -- --test-threads 2
cargo test --offline --locked -j 2 -p agent-runtime --lib -- --test-threads 2 guide_ publication_review watch_ research::review search_continuity investigation_status task_note
cargo test --offline --locked -j 2 -p agent-contracts --lib task_notes -- --test-threads 2
cargo build --offline -j 1 --locked -p agent-tui --bin agent-session
cargo build --offline -j 1 --manifest-path ../adapter/Cargo.toml --locked
python -B scripts/learning_review_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-edits" --base $base
python -B scripts/publication_review_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-publications" --base $base
python -B scripts/learning_lifecycle_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-lifecycle"
python -B scripts/learning_review_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-edits" --base $base --reverse
python -B scripts/publication_review_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-publications" --base $base --reverse
python -B scripts/learning_lifecycle_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-lifecycle" --reverse
python -B scripts/memory_watch_loopback.py --binary $binary --output "$fresh/extra-watch"
python -B scripts/memory_watch_loopback.py --binary $binary --output "$fresh/extra-decisions" --decisions
python -B scripts/task_handoff_loopback.py --binary $binary --output "$fresh/extra-handoff"
cargo clippy --workspace --all-targets --offline --locked -j 1 -- -D warnings
cargo fmt --all -- --check
python -B scripts/ci_shard_consistency.py
cargo check -p agent-host --all-targets --locked --offline -j 1
cargo build --workspace --locked --offline -j 1
cargo test --workspace --no-fail-fast --locked --offline -j 1 -- --test-threads 2
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
python -B scripts/doc_consistency.py
```

## 下一步验证

重点看模型能否在没有操作提示的新问题中，自己判断是否值得发起试验、跳过低收益维护、保留不同的适用条件和撤销旧判断。独立评分要保留错误、未交付和被修正的样本，全程费用也要计入没有形成收据的查看和失败、重新取证、外部复核与子任务。
