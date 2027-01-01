# 追溯旧结论、检验搜索策略和按需保留工具

这轮从同一个问题出发。接手长期任务的模型发现旧结论和现有文件不一致时，它能查清当时看到了什么，改正自己的笔记，再根据后续交付判断某个步骤是否值得保留吗？

在本地脚本指定选择的情况下，三条路径都已通过真实的会话程序、Runtime、Core 和工作区。项目可以限制旧版本的保留规模。原任务可以提出或撤销一项试验，其他任务仍自行决定怎样读。搜索工具可以按需多保留一小段时间。**建议继续默认关闭归档和搜索保留**。只有在确实要补搜的样例中，工具表更稳定才伴随请求数下降。线上模型会怎样选择、读到多少缓存、实际花费如何仍待独立验证。

[使用说明](../../AGENT_RUNTIME_SESSION.md#跨会话追溯已发布的旧版本) · [配置](../../CONFIGURATION.md) · [跨会话历史](HISTORY.json) · [策略试验](NAMED.json) · [工具选择](CONTINUITY.json) · [验证明细](CHECKS.json)

## 接手任务时怎样判断旧笔记

[跨会话场景](../../../scripts/public_history_loopback.py)用三组不同的项目，分别验证保留窗口、写权限和修订依据。

- 发布者先后经批准发布七次。新的命名会话只在普通检索中看到第 7 版。拿到完整的记忆 ID 后，逐页读到 6、5、4、3、2，找不到第 1 版。第 6 版仍可通过原有的 `previous` 查看。仅在旧版出现的关键词不会命中当前目录。
- 另一组先读历史再尝试修订。历史不能证明已观察当前发布头，请求在进入审批前被拒绝。换版后旧游标失效。撤回后历史不可查，原来的冷文件仍在。重新发布更高版本不会接回已撤回的旧内容。
- 第三组的前两版说法不同，引用同一份文件。到了第 3 版文件本身也发生了变化。接手者先查看 3、2、1，既能区分两次变化，也能识别两份旧依据都已过时。回读当前文件后，脚本从实际的工具结果中取出 61，写入私有笔记。原有的 47 没有被沿用，接手者也没有改写共享结论。

`project.memory` 的 `history` 视图只接受确切 ID，每页限一条。返回的旧版一律是 `historical`，不增加 `usable` 或 `source_current`。仅在直接后继还可查时比较文本、类型与引用文件。来源不足时文件比较为 `unknown`，保留中途断开时不臆测中间内容。比较两个旧版与检查今天的文件分别进行。

### 存储与失败恢复

每个发布身份在目录里保留当前版、直接前版和一个可选外部引用。两个冷文件交替使用，目录只引用其中一个，最多四个更早版本。每个文件上限 35,328 字节。当前目录仍受容量限制。普通搜索不读取旧文件。只有明确启用版本保留与归档，后续换版时才会把已公开的前版移入冷文件。已有归档引用的第六版目录需要兼容它的读者。

正序与反序都直接检查了磁盘内容和当前引用的摘要。七次发布后目录占 4,107 字节，两个冷文件共 8,777 字节，其中实际被引用的占 4,386 字节。撤回场景中的两个文件共 3,410 字节，引用数为零。这些是小样本的落盘大小，不能据此估计生产存储节省。撤回和物理擦除需分开管理。

在同一把写锁内，先将下一份历史写入备用文件并持久化，再替换目录。目录依旧是决定可见性的唯一提交点。测试模拟了冷文件写好、旧目录仍在的中断状态，验证孤立文件不能充当成功回执。还覆盖取消、损坏、缺失、保留间断及恢复后的读写。

本轮在 Windows 两次复现了一个实际故障。用非空目录占住目标名时，旧检查只能确认暂存源仍被句柄固定，替换失败却返回了 `Applied`。现在先检查目标类型，再用实际目标和暂存文件的身份核对结果。确认未应用时回滚，无法确认时保留 `Unknown`，避免通过仍持有的句柄误删可能已经安装的文件。在这个故障用例中，原目录仍指向之前的发布头。

实现集中在 `crates/agent-workspace/src/project_memory/archive.rs` 的 `read_older`、`rotate`、`changes`、`history` 和同目录 `mutation.rs` 的 `apply`、`verify_name`、`install`。查询契约见 `crates/agent-contracts/src/project_memory.rs`，模型可见的分页与状态见 `crates/agent-runtime/src/actor/project_memory.rs`。

## 模型什么时候可以提议省去一次搜索

[已知路径场景](../../../scripts/named_source_trial_loopback.py)从实际交付中提取一个可以推翻的假设。用户给出文件路径，模型先完整地按字面搜索一个符号，再一次读齐 2 到 4 份原件。如果搜索恰好命中这几份文件，模型可以提出下次先读它们。需要限定路径、还有其他命中、原件不完整或用户没有明确给齐路径时，不生成这项候选。

`task.notes` 在列出候选后只接受仍有效的动作。作者可用 `test_named_first` 提出试验，`skip_named_first` 跳过邀请，或用 `withdraw_trial` 撤回。候选、选择和展示预算沿用现有制度。只有在带检查点、启用工作量提示的 `deliberate` 调查中才参与此流程。本次试验没有自动执行搜索、读文件或改写项目笔记。

原任务只增加对服务配置、符号和扫描记录的摘要引用。采用已有的四条搜索记录窗口。接受提议和后续建议前都要重新确认文件版本及目录成员，包含上次没有命中的文件。增加调用者、改动未命中文件、原始记录被四次其他搜索挤出或无法复核时，建议停止。过期后作者仍可撤回。后续比较还要匹配导航、问题范围、已给路径、实际送达的页面和输入版本。

### 两个有收益的尝试和一个反例

下表取自 `learn` 场景。表中列出每次开始时能看到的判断。每次观察来自不同任务和问题，支持只涉及工作量。

| 步骤 | 开始时的判断 | 模型请求 | 工具调用 | 请求体字节 | 收尾复核 |
|---|---|---:|---:|---:|---:|
| 先查再读的原任务 | 尚未提议 | 4 | 3 | 70,051 | 1 |
| 新任务一 | 已提议 | 3 | 2 | 57,734 | 1 |
| 新任务二 | 观察到一次 | 3 | 2 | 57,743 | 1 |
| 再次需要搜索 | 两次支持 | 4 | 3 | 78,734 | 1 |
| 后续观察 | 已出现反例，停止建议 | 3 | 2 | 57,759 | 1 |

三次可比尝试共计 10 次请求，前两次各少一个决策，第三次没有节省。后续观察没有获得试验归因。**管理本身也要付出成本**。作者列出并提出试验用了 3 次请求、2 次工具调用、63,267 字节，列出并撤回用了 3 次请求、2 次工具调用、63,470 字节。合计 126,737 字节。两次节省尚不能覆盖这两次管理操作的请求数。这些问题不同，没有逐题反事实对照，不能从这里计算净费用。

另一个场景故意让脚本更快地给出只有 2 项正确的三项答案。收到纠正后，它被排除出节省统计，建议暂停。撤销纠正会移除该判断，作者还能撤回整个试验。另测了第一批原件才给出第三份文件路径的情况。脚本从清单中找到路径，第二批读到新证据，三项全对，因证据范围不同不计节省。Rust 回归还检查了相同证据上的登记验证失败。

实现可从 `crates/agent-runtime/src/actor/project_memory/pace/methods.rs` 的 `supplied_search` 开始追踪。原始搜索复核见同模块下的 `guide/management.rs`、`results.rs` 和 `actor/task_notes.rs`，比较与归因见 `execution/task_notes/guide_outcomes/trials/batch.rs`。

## 保留工具值不值得

[工具选择场景](../../../scripts/search_continuity_loopback.py)在同一份工程上分别询问只需要阅读的问题和明确要求补搜调用者的问题。两组各有上一版程序的对照。下表只统计被比较的调查回合，排除准备阶段。七行都经过一次自主收尾复核，三个指定字段都正确。

| 需求 | 选择 | 模型请求 | 工具调用 | 工具表变化次数 | 请求体字节 | 相对关闭 |
|---|---|---:|---:|---:|---:|---:|
| 只读 | 关闭，和前版相同 | 3 | 2 | 1 | 51,721 | 0 |
| 只读 | 按需，未标记 | 3 | 2 | 1 | 52,150 | +429 |
| 只读 | 按需，已标记 | 3 | 2 | 0 | 53,998 | +2,277 |
| 只读 | 自动 | 3 | 2 | 0 | 53,527 | +1,806 |
| 补搜 | 关闭，和前版相同 | 5 | 4 | 3 | 92,296 | 0 |
| 补搜 | 按需，已标记 | 4 | 3 | 1 | 73,697 | −18,599 |
| 补搜 | 自动 | 4 | 3 | 1 | 73,062 | −19,234 |

节省来自少了一次加载工具的 `capability.manage`。三种补搜方式都真正执行了一次 `search.grep`。只读时，单是为模型提供选择就多了 429 字节。只有在具体调查里预计还要查找调用者时，才有理由考虑标记。各组里哪些时候选用标记由脚本指定，不能推断模型能提前辨别哪些任务要补搜。

### 预算、工具和子任务

在带检查点的自主调查中启用工作量提示后，可额外设置 `FOCUS_AGENT_SEARCH_CONTINUITY=requested`，由模型在首次读取的一项上设置 `keep_search=true`。另一选项 `automatic` 会自动尝试保留。两者都只作用于同一指令下明确指定符号的短读取过程，至多两批，每批不超过四份完整读取。

优先完成常规选择和证据组装。只有前次请求实际提供了只读搜索、当前重新取得的定义可还原完整工具表时，才重新估算工具定义预算、整包输入和适用的累计传输预算，同时保留父任务的决策余量。搜索仍需模型实际发起并按当前规则执行。新增 `context.manage`、重复标记、部分读取、搜索已被禁用、调查配置不满足或预算紧张时，都没有挤掉必要工具来维持旧表。独立复核的两次子请求都未得到父任务的选择参数或该搜索工具，也未拿到父任务预设答案。

实现见 `crates/agent-runtime/src/actor/model/search_continuity.rs` 的 `can_continue_search` 和 `finish_read_surface`，以及 `surface/continuity.rs` 的 `defer_search` 和 `fit_search`。短读取的约束在 `actor/project_memory/investigation.rs`，配置接线在 `crates/agent-compose/src/lib.rs` 与 `operator_session.rs`。

### 对缓存可以下什么结论

只读对照的两次相邻请求，公共前缀下界分别是 1,024 和 2,048 字节。工具表变化从一次降到零时，这两个下界并没有变。关闭保留的补搜组多出一次请求，多一对比较，不能累加前缀再直接推断收益。

按每条独立本地传输的先后次序，将实际请求体字节与模型启动、角色、回合和工具表记录对齐。每种顺序各有 29 组传输和 401 对相邻请求。下表也包含有意改变工具表的边界用例和前版对照。

| 相邻请求 | 对数 | 工具表改变 | 前缀下界至少 1 KiB | 前缀下界至少 4 KiB |
|---|---:|---:|---:|---:|
| 父任务同一回合内 | 311 | 128 | 311 | 58 |
| 跨回合 | 87 | 86 | 87 | 0 |
| 父到子、子到子、子到父 | 各 1 | 1、0、1 | 各 0 | 各 0 |

父任务回合内有 12 对工具名相同、定义字节数不同。只比工具名会漏掉这些变化。前缀下界为零也不能说明没有相同字节。这里没有供应商的缓存读写、真实分词或可归因账单。

## 验证范围与复现

实现提交 `7dda58bfb91af787a254623a685848aa2ffc50f6`，带三个场景脚本的源码提交 `d579730e7aea5691a9e95c72a3e3b2fccee4d0e3`，基线 `4b5f7274ce81d44a3cc3d31abc80d855262be19e`。本地直接在主线上开发。验证时从实际提交另取源码，与构建目录的 7,442 个输入逐一核对，清单摘要为 `6776d1829711cb7746097ef2e7568ee3267c8b2b253d8813523865d06d20703e`。共享工作区原有 60 个未提交文件保留在原处，其中两个文件以区块为单位隔离。

本地 HTTP 应答器按脚本选择工具并返回固定的模拟用量。每条计量记录都与实际发出的请求体长度核对。两种执行顺序覆盖相同的 29 个场景，分别包含下列工作量。所有上线效果仍需另测。

| 场景 | 回合 | 父请求 | 子请求 | 请求体字节 | 工具调用 | 收尾复核 | 项目审批 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 跨会话历史 | 31 | 114 | 0 | 2,199,403 | 65 | 18 | 15 |
| 搜索策略 | 54 | 184 | 0 | 3,613,071 | 130 | 32 | 10 |
| 保留搜索 | 31 | 130 | 2 | 2,495,095 | 99 | 31 | 15 |
| 每种顺序 | 116 | 428 | 2 | 8,307,569 | 294 | 81 | 40 |

正反顺序的逐请求字节数、角色、工具步骤、工具定义大小、审批和交付情况一致。每种顺序全部交付。428 次父请求逐项对应上下文消费确认，子请求单计。历史查询 12 次，其中 10 次返回历史页，2 次按预期拒绝。12 次学习动作中，5 次提议、1 次跳过、5 次撤回持久化到检查点，另 1 次因来源变化未获接受。

两种顺序合并共记录 170 次有 35 毫秒时限的项目索引查找。110 次匹配并送入请求，52 次没有目录，8 次没有匹配。查找耗时中位数 1,038 微秒，第 95 百分位 1,617 微秒，最大 8,343 微秒。这里的匹配只说明项目索引找到了线索。

开发过程中还修正了三个容易误判结果的细节。相似关键词会命中当前记录，测试改为使用旧版独有的词并检查返回身份。候选列表在压力下超过 3,072 字节，缩短可选说明并验证显示前缀相同时仍能独立寻址。最初的历史脚本在末尾汇总审批时缺少字段，已改为按实际授权记录统计，并在最终程序上重新跑完两种顺序。首次严格 Clippy 报告测试模块位置问题，移动实现后复查通过。

### 既有回归与本地检查

六条定向测试合计通过 193 项，另有 1 项供子进程启动的用例忽略。四组 Python 测试通过 770 项，跳过 22 项，平台、权限和可选环境原因逐项见验证明细。工作区构建、Host 全目标检查、格式、严格 Clippy 和 CI 分组检查通过。

全量 Rust 在 167 个未筛选的测试目标中通过 4,957 项，忽略 35 项，失败 0 项。计数排除了 9 条带筛选条件的嵌套测试结果。逐项核对了 13 个新用例，并确认万回合工作集、千次对话后指令冷恢复、千个已完成任务可检索、跨任务重开后释放热预算、超时终止待响应请求并保留未知回执、超时回收已启动的验证进程这六项均通过。

50 组既有回归全部通过。892 份本地传输记录包含 10,223 次请求，均完成，没有未释放的本地预算预留。有摘要的 2,701 个回合包括 9,830 次父请求和 351 次子请求，另计 42 次原生边界请求。9 个带摘要的未交付和 9 个单独记录的停止事件均已按场景核对。其中 11 个无法确认当前结果，3 个触及累计预算，4 个主动取消。它们是为验证停止行为特意设置的场景。

既有回归中，2,461 次带项目发现诊断的派发均有接收回执。1,553 次收到导航线索，随后记录 433 次显式项目搜索。只看到线索不能证明模型采用了它。交换先后顺序后，前版与本版默认配置在反馈前、收到反馈及撤回后的请求体大小仍逐一相同，分别为 16,410、16,413 和 16,413 字节。三次比较中的系统内容和工具表摘要也相同。仅打开反馈时中间一项增加 137 字节。

[既有的读取方案对照](../../../scripts/reading_plan_loopback.py)还有一项值得保留的反例。脚本只从最后一次请求中取答案。关闭相关偏好时，旧版对照和当前版同为 33 次请求、831,810 字节，五道题只能还原 15 个字段中的 1 个。指定保留引文的方案同样发出 33 次请求，794,156 字节，能还原 15 个字段，但累计公共前缀下界从 91,136 降到 36,864 字节。这个差异来自原有证据选择方式，不能归功于此次保留搜索的改动。

### 本地命令

`$binary` 指本次构建的 `agent-session`，`$helper` 是以 `scripts/fixtures/verification_cycle.rs` 为入口的[辅助包](../self-calibration-20261230/REPORT.md)。`$base` 为与[上一轮记录](../memory-initiative-20270101/CHECKS.json)核对过的基线程序。为每次测试选择新的 `$fresh` 输出目录。正序从构建目录运行，反序从逐文件核对的另一份源码运行，两边使用相同的二进制文件。环境为 Windows、Rust 1.97.1、Python 3.12.3、Node 22.22.1，单独指定 Cargo 目标目录，关闭增量编译及开发和测试调试信息。历史场景的命令、基线程序摘要及回执摘要单列在 `CHECKS.json`。

```powershell
cargo test --locked --offline -j 1 -p agent-workspace -p agent-contracts --lib project_memory -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib search_continuity -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib guide_ -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib research::review -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib investigation_status -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-contracts --lib task_notes -- --test-threads 2
cargo build --offline -j 1 --locked -p agent-tui --bin agent-session
cargo build --offline -j 1 --manifest-path ../adapter/Cargo.toml --locked
python -B scripts/public_history_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-history"
python -B scripts/named_source_trial_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-named" --base $base
python -B scripts/search_continuity_loopback.py --binary $binary --helper $helper --output "$fresh/order-primary-continuity" --base $base
python -B scripts/public_history_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-history" --reverse
python -B scripts/named_source_trial_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-named" --base $base --reverse
python -B scripts/search_continuity_loopback.py --binary $binary --helper $helper --output "$fresh/order-repeat-continuity" --base $base --reverse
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

## 后续判断

下一步应在能够连续调用工具、独立核账的环境中，用没有操作提示的新任务验证模型何时主动看历史、保留搜索和撤回策略。独立评估原件变化、旧结论冲突、必须顺序读取、意外增加调用者与纯阅读的反例。一起记录漏答、误用旧版、未交付、管理与归档成本、真实缓存读写和总费用。此次没有重放未知用量的旧请求。
