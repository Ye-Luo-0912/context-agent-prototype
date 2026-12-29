# 预判取证成本后，用实际交付校正下一步

**2026-12-30，默认关闭。** 在一次会漏掉站点例外的对照里，后续任务根据已核实的额外调用方选择先搜后批读。相同证据和评分下，最后一次调查少用了一次父请求。相同题目中，保留提示但不改变行动会增加请求字节。不建档的对照总成本最低。

实际运行了本地 `agent-session`、项目记忆、工具、审批、命名会话检查点和原生验证进程。模型回答、行动与操作者反馈来自测试脚本。这个实验能核对可选信息何时出现、能否改变一条执行路径，以及实际发出了多少数据。它无法给出真实模型自发采纳率、用户效用、供应商缓存命中率或费用。

[使用方法](../../AGENT_RUNTIME_SESSION.md#让模型核对自己对取证成本的预判) · [行为记录](EFFORT.json) · [成本对照](COST.json) · [普通请求比较](WIRE.json) · [完整检查](CHECKS.json)

本轮新增行为和成本验证合计每次 149 回合、540 次请求。按正序和反序各执行一次。两次分别从全新目录开始，核对了原始中继回执、模型实际收到的内容、工具、交付分数和审批。两份摘要在去掉运行顺序标识后相同。另行执行的历史回归、调试用例和未完成的尝试不计入上述数字。

## 模型能做什么决定

设想模型需要核算不同站点的账单。起初它认为配置和常规调用方已经足够，读完可以直接回答，也可以改查别的调用方，或请求一次独立复核。之后操作者才知道答复是否有用。下一次开局只看能和本次问题对上的经历。这样可以从答错、低估和高估三种不同情况中学习。

| 决定 | 数据来源和生效条件 | 可以改变的行为 |
| --- | --- | --- |
| 预估需要多少工作 | 首个实际送达的读取机会，`method_fit=apply` 与 `read_expectation` 同一项，当前完整原件和确切范围 | 提醒比较原件、追查调用方或独立复核。后续行动可以推翻这次预判 |
| 什么值得作为长期经验 | 当前有效的方法、明确的用途和字段、可核对的版本、配置摘要、其他任务的提交和后续评价 | 同一任务反复表达只贡献有限计数。纠错优先，撤回后重新计算 |
| 什么时候可以少读提示 | 两个不同任务与不同问题、原件足够的预判获肯定，且符合当前目的、没有反例或未评结果 | 精简重复建议。过去两次高估补查需求，也可在读完后重新考虑是否已足够 |
| 何时应扩大范围 | 有评价的后续任务读到实际搜索命中的额外调用方 | 对相同分组和配置提出先搜索再批读。新任务须重新发现和检查来源 |
| 能否借助第二种判断 | 可用工具、合法范围、当前余量、预留父方答复及可能的草稿复核 | 历史纠错会提醒父模型独立核对解释。子方引文完整也可能推断有误 |

操作者决定是否启用，以及是否允许压缩。模型自行选择是否预判、如何改判和怎样控制本任务的贡献。项目经验、个人设置和本轮可用空间具有不同寿命。上一笔已确认的父请求缓存读取只在当前指令里短暂存在。重启后重新核对，不从历史推测当前命中。

### 实现位置和约束

- [配置入口](../../../crates/agent-compose/src/lib.rs) 与 [RuntimeServices](../../../crates/agent-runtime/src/services.rs) 复用已有的无密钥服务配置摘要。关闭开关或缺少有效配置不会产生新的个人预判。别名背后实际模型的变动无法通过配置判断。
- [起始选择](../../../crates/agent-runtime/src/actor/project_memory/methods.rs) 和 [提交路径](../../../crates/agent-runtime/src/actor/project_memory/outcomes.rs) 核对送达、选择、可见原件、调用回执和提交。模型保持沉默、拒绝适用、重复填写、先查后猜或未交付时不会得到一次命中。
- [统计与检查点](../../../crates/agent-runtime/src/execution/task_notes/guide_outcomes/methods/calibration.rs) 限定在精确分组和服务配置。普通路线最多 8 条，另有最多 2 条独立复核，跨任务最多查看 32 个其他任务。个人统计无需复制旧指令、答案、文件名或子方意见。原始会话的保存规则保持不变。
- [独立复核](../../../crates/agent-runtime/src/actor/research.rs) 用当轮真实子方决策、匹配的来源版本和完整引文判断能否记账。只采集、报告不全、跨重启恢复旧交接或用量不清不能得到这项归因。评价属于父方交付，无法证明子方在其中的因果作用。
- [取证提示](../../../crates/agent-runtime/src/actor/project_memory/pace/effort.rs)、[当轮空间](../../../crates/agent-runtime/src/actor/project_memory/pace.rs) 和 [最终打包](../../../crates/agent-runtime/src/actor/model.rs) 只调整可选建议。预算紧张时保留必需内容。Actor 仍负责调度，Core 仍负责审批、提交及恢复。没有新增调度器、工具权限、后台请求或自动结项。
- [操作者评价](../../../crates/agent-runtime/src/actor/project_memory/results.rs) 使用原有的任务、回合、反馈版本和持久事件。当前验证还须匹配实际配方和项目版本。学习控制沿用原有仅本任务、暂停、恢复和遗忘。新版可读取旧样本，不会给旧样本补造预判。保存新字段后使用兼容版本继续。

## 怎样解读测量

### 保留一次真实走错的路径

项目中的主配置写明每箱价格和数量。常规调用方在周末分配另一个货位。第三个调用方仅在珊瑚站改变货位并加收 13。脚本从实际可见的带行号原件计算答案。判分另用预设的三项期望值。早先的错误交付触发方法建档，计入前期开销。四个控制任务分别检查两个问题的搜索和直接读取，所有组保留这些控制。

正式六题先在三个普通站点重复成功，再故意沿用旧判断回答特殊站点。第一次特殊站点答复只得到三项中的一项。然后再核对两次特殊站点。所有组最终都是 16/18。这个反例不能从总分中删除。所有组最后两题都查到相同三个文件的相同范围，差异在获得证据的顺序。

- 不建档组在两道复核题都先搜再批读。它仍有公开导航、历史评价和对照任务。
- 上一版组和新版关闭组按相同步骤执行。上一次提交的原生程序读取新版写入的预判并不在兼容范围内，两组分别从空目录开始。
- 详细组和自适应组允许预判，主动改判后补查真实命中。行动顺序固定，用于测量提醒本身的开销。
- 采纳建议组只在最后一题选择另一条路径。脚本检查开局收到的建议、真实工具名和搜索参数，并从本次返回的命中中核对所有目标，再批读三份原件。不会将已经查询后的读取追认为开局预判。

### 六组对照的结果

全程含导航发布、起始错误、建档（如有）、四个控制任务、六个正式问题和实际发生的草稿复核。表中请求为本地中继记录，字节为发往中继的完整请求体总量。最后两列仅汇总同一回合连续请求的工具变化次数和共同前缀字节下界，跨回合不相加比较前后两个请求。每个正式问题的原件指纹和分数可以在 [COST.json](COST.json) 逐项核对。

| 组别 | 全程请求 | 全程字节 | 六题请求 | 六题字节 | 工具变化 | 共同前缀下界 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 不建档 | 43 | 831,413 | 20 | 393,662 | 15 | 65,536 |
| 上一版 | 48 | 961,473 | 22 | 456,856 | 25 | 79,872 |
| 新版关闭 | 48 | 961,473 | 22 | 456,856 | 25 | 79,872 |
| 详细 | 48 | 965,664 | 22 | 459,715 | 26 | 80,896 |
| 自适应 | 48 | 965,202 | 22 | 459,253 | 26 | 80,896 |
| 采纳提前搜索 | 47 | 940,675 | 21 | 434,726 | 25 | 76,800 |

1. **少显示提醒的收益有限。** 在第三个普通站点，方法提示从 641 字节缩到 430 字节。相同行动下，自适应组全程比详细组少 462 字节，比关闭多 3,729 字节，仍用了相同次数的请求。记录预判和提供当轮空间也有成本。
2. **改变顺序后才少了一次请求。** 最后一题两组都收到建议。继续先读原件的脚本用了 5 次请求、108,238 字节。采纳建议的脚本用了 4 次、83,711 字节。均为 4 次工具调用，检查了相同文件范围，答对 3 项。两组全程差 24,527 字节。共同前缀总量也随请求数变化，不能据此推断缓存命中。
3. **知道何时不建档仍然重要。** 采纳提前搜索比新版关闭少 20,798 字节，仍比不建档多 4 次请求、109,262 字节。不建档的脚本本来就知道两道复核题该搜索。没有测出自由行动模型能否自行找到更佳时机，不能把脚本选择的优势归因给模型学习。

### 反馈、长任务和独立复核

一次 [行为验证](EFFORT.json) 含 72 个交付回合、252 次父请求和 6 次子请求。实际经过中继的请求体共 4,924,297 字节，其中 16,498 字节来自子方。脚本做的 10 次项目记忆发布和一次注册测试均走审批。操作者报告须使用正确的反馈修订，不消耗模型请求。

- **预判与复盘。** 无反馈时提示显示未评。两个不同任务的不同问题被报告有效后，常规详情为 566 字节，自适应提示为 353 字节。登记纠错时出现反例警告，撤回后才恢复精简。旧版检查点可用，旧评价不能补出历史预判。
- **明确的例外。** 同样的搜索，有第三份相关文件并实际读到时才给出扩大取证范围的提示。只有两份原件时只记录搜索。曾经预计补查、实际只用原件就获肯定的交付能触发重新判断。明确提出要验证时仍提示核验。
- **配置和来源。** 接续原任务时改变采样配置，既有预算绑定拒绝了试跑。正式对照为改变后的配置新建独立任务，并回到原配置。两者共享普通方法的观察，个人预判分开。实际批准并执行一次注册测试，旧检查只在同配方和同项目版本下参与这项统计。去掉配方或只改测试文件就失去匹配，未自动重跑。
- **独立判断。** 不完整的交接无独立评价资格。另一组保留了引文正确、解释错误的报告，父方可以检查原文后答对，也可以接受错误解释而被纠正。两种结果分别影响下一次判断，没有计入直接路线。暂停、恢复、仅本任务、遗忘和旧反馈版本拒绝均有回归。剩余额度无法负担独立阅读和报告时，保留父方答复与草稿复核。
- **跨进程。** 新进程从确切任务和指令恢复，原件变更会提示核对。示例中 1,100 个输入 token、缓存读 384 或 0 都由本地测试端提供。缺失的计数不补零。跨进程不沿用上一笔缓存读数。

### 记忆线索和前缀

[原始比较摘要](WIRE.json) 记录同一首包的三个阶段。关闭新设置时，旧版与当前程序读到的前缀、工具和设置符合原有对照约束。校正前两组都是 16,410 字节。报告后的对照是 16,413 字节，含纠错提示的是 16,550 字节。撤回后两组都是 16,413 字节。前缀长度是按本地可比字节计算的下界，不能换算为供应商缓存读取量。

保留了一次未完成的反向对照。命令见 [检查清单](CHECKS.json) 的 `earlier_commands.n01`。在新版组的首个读取回合，脚本访问可选的 `project_memory_lead` 触发 `KeyError`，本地模拟服务断开连接，父进程收到 HTTP 502。此次运行共经过 22 次本地尝试，最后一次用量未知。该轮工具规划状态为就绪，6 个工具都可见，包含 `project.memory`，输入估算 3,885，上限 7,168。项目线索的[可选查询](../../../crates/agent-runtime/src/actor/project_memory.rs) 有 35 毫秒时限，日志未记录某次查询是否超时，原因未定。

未改超时、脚本断言或预算。使用同一二进制、同一原题和新的隔离输出目录完成两次反向对照，得到相同的比较摘要。每次 48 个请求，结果和正序的提示大小变化一致。首次失败的痕迹与复测分开记录，未将其计作通过。

方法升级回归的首次运行也在同一脚本取值时失败。它发生在 `upgrade/first` 的历史程序中，尚未切换到当前程序。这组共记录 138 次本地尝试，末次用量未知。工具仍可见，输入估算 3,886，上限 7,168。没有改脚本和版本，换到全新目录从头执行，47 个回合、152 次请求通过。两次独立出现的缺失都说明脚本对可选线索有依赖。暂时没有证据认定某次超时或当前改动引发了缺失。两组中断记录未被重放或补写。

### 历史回归的分母

27 组原生回归的完整运行记录了 4,624 次本地中继尝试，共 81,340,351 字节。逐项核对 599 份已关闭的中继记录。1,150 份常规回合摘要中有 4,303 次父请求和 279 次子请求。另有 11 份直接记录原生事件的用例，共 42 次模型启动，两者与 4,624 次尝试对齐。常规摘要中有 6 次没有交付，另 11 份记录里有 9 次明确失败，涉及取消、来源失效、证据不全和预算边界。它们保留在分母里。测试通过表示观察到预期行为，不能当成全部问题均已交付。

还有六组历史方法回归（400 回合、1,348 次本地请求）、上轮维护与恢复回归（256 回合、843 次请求）以及用途和工作窗口回归（200 回合、813 次请求）。另一次模型选择流程演练没有外部转发。旧脚本、各自基线和完整命令见 [检查清单](CHECKS.json)。首次缺线索而中断的两组尝试单列，未混入这些完整运行。

### 打包边界

- 当长十六进制文件名触发上下文块的额外估算时，原有快速估价会放行偏大的建议。最终追加失败后，较小的原提示也随之丢失。以较小提示恰好能放下的容量复现，断言 `inputs.append_priced_state_note(priced, cap, None)` 失败。在[最终估价](../../../crates/agent-runtime/src/actor/model.rs) 补足同一份密度余量后，相同测试通过，实际视图和对照视图都保留原提醒。此处修正适用于启用上下文块估价的可选提示。
- 两条独立复核使管理列表最多有 26 行。按 20 位修订号和最密集的操作组合测试，超限时先缩短帮助说明。所有行、操作候选和复核计数仍在 3,072 字节内。

### 可复核的构建和测试

运行时提交 [7f237874](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/7f23787474e6a155699b8db3c1727a3fb3af2b27)，测试提交 [b3046d58](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/b3046d583ba2f4b023562d608c8aca5e6635119f)，对照基线 [2246eaee](https://github.com/Ye-Luo-0912/context-agent-prototype/commit/2246eaee1c1b825746526001cf4ff4bde3e2ad6e)。在主线开发。构建时隔离原来 60 份工作区改动，共用一个文件的不同改动分开处理。提交后的新副本与实际构建输入的 7,412 项字节清单一致，摘要为 `45dc8980556d0f3dbea2aeaf0b26e2b93fba89cb33c93ed4b982d01a32cf66b5`。清单范围、二进制和早期程序指纹见 [CHECKS.json](CHECKS.json)。

本机完成工作区构建、严格 Clippy、格式、宿主全目标、CI 分组和文档检查。Rust 汇总 167 个未过滤测试程序，4,907 项通过，35 项忽略，无失败。另有 9 段嵌套的过滤测试摘要，没有重复相加。定向检查中，导航与经验 89 项、研究复核 18 项、任务状态 3 项、笔记契约 12 项均通过，包含重叠用例。万轮工作集、千轮对话冷恢复、千任务归档和预算释放都见到通过记录。四组 Python 测试 770 项通过、22 项跳过，主要涉及平台、符号链接和需显式启用的服务测试。本地工作区检查和推送后的托管 CI 分开核对。

本地使用 Windows、Rust 1.97.1、Python 3.12.3 和 Node 22.22.1，采用现有依赖缓存、独立 Cargo 输出目录和单编译任务。关闭增量构建与开发、测试调试符号。以下为从仓库根目录运行的检查。`$binary` 和 `$helper` 分别为当前 `agent-session` 与使用 [焦点切换夹具](../../../scripts/fixtures/verification_cycle.rs) 的独立适配程序。`$base` 为构建自上一版的 `agent-session`。`$fresh` 为新的隔离输出根目录。夹具只负责切换任务，实际调查和交付通过原生程序进行。首次运行在独立目录创建会话，后续进程按任务读取检查点。

```powershell
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:AGENT_PYTHON = (& python -I -c "import sys; print(sys.executable)").Trim()
cargo test --offline --locked -j 1 -p agent-runtime --lib guide_cost_detail_yields_to_dense_original_advice_in_either_view -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib guide_ -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib research::review -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-runtime --lib investigation_status -- --test-threads 2
cargo test --offline --locked -j 1 -p agent-contracts --lib task_notes -- --test-threads 2
cargo build --offline -j 1 --locked -p agent-tui --bin agent-session
cargo build --offline -j 1 --manifest-path ../adapter/Cargo.toml --locked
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
python -B scripts/effort_loopback.py --binary $binary --helper $helper --output "$fresh/checkup-effort" --base "$base"
python -B scripts/effort_cost_loopback.py --binary $binary --helper $helper --output "$fresh/checkup-cost" --base "$base"
python -B scripts/effort_loopback.py --binary $binary --helper $helper --output "$fresh/repeat-effort" --base "$base" --reverse
python -B scripts/effort_cost_loopback.py --binary $binary --helper $helper --output "$fresh/repeat-cost" --base "$base" --reverse
python -B scripts/doc_consistency.py
git diff --check
```

辅助程序使用单独的 Cargo 包。下面把本机绝对路径改为相邻的 `work` 和 `adapter` 目录。若在新目录中复跑，先为此包生成锁文件。本次使用的辅助包 `Cargo.lock` 的 SHA-256 为 `f873b679b8bc6bd8fe1e04f919cfb4d119112b6563b4abde2acb9c16ea7b7378`。依赖和工具链差异可能改变二进制指纹。

```toml
[package]
name = "focus-fixture"
version = "0.0.0"
edition = "2024"

[[bin]]
name = "focus-fixture"
path = "../work/scripts/fixtures/verification_cycle.rs"

[dependencies]
anyhow = "1"
tokio = { version = "1.53", features = ["rt-multi-thread", "macros", "net"] }
agent-compose = { path = "../work/crates/agent-compose" }
agent-runtime = { path = "../work/crates/agent-runtime" }
agent-core = { path = "../work/crates/agent-core" }
agent-workspace = { path = "../work/crates/agent-workspace" }
```

## 验证范围

这次针对已选的决策、记忆和复核路径做了代码核对。完整比对了本次改动和全部受保护文件的差异。其他生产调用方、历史契约和测试按相关路径读取，未逐行审查整个仓库。脚本选择、已交付、任务完成、真实模型能力和付费结果需要分别判断。

开始时对既有 `opencode-zen-free/deepseek-v4.1-flash-free` 用量做只读核对。过去 24 小时记录中有两次没有响应编号的 429，另一次短请求有编号，记录的输入与缓存计数之和为 650。不能据此证明连续含工具请求能成功且可逐笔结算。完成正反序对照后再次只读核对上述通道，仍是这三条记录。本轮未发起外部模型请求，未续接旧试验，未把未知用量当零，也未切换到其他路线。

后续可在满足连续调用和独立计量条件的环境里，给模型此前没有见过的任务。同时保留没有额外入口、入口确实改变行为、相同名称改变目的、引文正确但推理错误等样本。用外部评价检查是否适时拒绝建议、主动纠正、减少无益检查或放弃建档。保留未交付结果并分别报告真实缓存、操作数、质量和可归因费用。
