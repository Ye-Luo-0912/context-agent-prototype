# 位置记忆能否减少下一次调查的工作量

2026-12-24 · 主线基线 `1aed790308be46134f72d99ca5ef9f6199428908`

**结论**　继续让模型选择是否保存，保留独立的源码搜索入口。受控实验中，已发布导航减少了后续任务读取的行数。把首次保存、批准发布和每次检索都算进去，导航在这组小项目上没有赢过搜索后就近读取。实模确实主动选过行段，仍没有主动保存或完成一次基于已发布导航的交付。建议当前保持默认关闭。

[配置](../../CONFIGURATION.md#reusable-source-locations) · [操作示例](../../AGENT_RUNTIME_SESSION.md#保存和使用行段导航) · [本地证据](CONTROL.json) · [分阶段实模记录](LIVE.json)

## 同一项目连续完成四项工作

先定位默认策略和消费端，再用三个独立的新会话分别问正常分支与超时、告警与正常分支、告警与超时。首次调查统一通过实际搜索定位两个文件，读取它们并选择关键行。保存组再确认一条任务导航、单独批准发布。其他组跳过保存。新会话有不同任务 ID。

[比较脚本](../../../scripts/transfer_cost_loopback.py) 通过真实 `agent-session` 工作流执行，模型的工具选择由脚本指定。首题从可见文件原文提取两个路径。后续答案只从当前请求中带行号的 `fs.read` 正文提取，不从记忆声明、搜索命中行、旧答案或裁判提取。要求四个任务均能交付正确答案。近邻搜索只依赖真实命中位置，取每个文件最早命中行到最后命中行后两行。已知路径组预先知道两个正确文件，用于估算定位已经完成时的开销。

以下每格都包括首次调查。后续三次任务分别采用逐次读或同批读。两种规模使用相同业务逻辑，较长版在每份文件后添加 32 行未参与答案的常量。共计两种规模、两种读取方式、五种策略、每种四次实际任务。每个平台各 80 次，答案、工具和读取行数逐项相同。

| 策略 | 短文件累计行数 | 加长后累计行数 | 串行请求 | 批量请求 | 短文件批量请求体，字节 | 加长后批量请求体，字节 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 读四份文件 | 59 | 507 | 23 | 14 | 244,722 | 284,829 |
| 搜索后读两个文件 | 44 | 300 | 20 | 17 | 287,030 | 308,624 |
| 搜索后就近读取 | 32 | 102 | 20 | 17 | 287,480 | 292,520 |
| 已知路径直接读 | 44 | 300 | 17 | 14 | 234,921 | 256,515 |
| 查到导航后按范围读 | 26 | 90 | 22 | 19 | 343,014 | 356,744 |

- 表中请求体来自 Windows 本地中继的序列化输入。Ubuntu 各组每次请求多 2 字节，逐任务数字一并保留。所有组都包含工具定义、回复历史和已有收尾复核。行数按成功读取返回的区间计算，重复读取重复计数。
- 以较长版批读为例，导航比就近搜索少读 12 行，却多两次请求，总请求体多 64,224 字节。首次调查付出的两次额外交互分别用于保存和发布。后面两种策略每项都还需要一次检索，导航没有省掉这一步。
- 串行通读较长版合计 469,944 字节，串行导航为 413,311 字节。启用批读后，通读四份文件可以一次提出多个请求，结论随之改变。该对照无法证明导航在大型仓库、弱相关查询或高歧义场景中的收益。
- 即使没有记忆，模型也可以直接选择行段。读取更少、减少上下文、减少模型决策次数、增加供应商缓存命中和实际节费需要分别评估。

## 实模怎样选择

只使用三组新建的合成项目，分别固定题面、源文件、裁判、二进制、顺序和每组上限。计划、前置条件和回执的摘要在 [LIVE.json](LIVE.json)。普通题要求提交唯一 JSON 对象，字段名、类型和值逐项核对。所有目录隔离，预演与正式消费者分开。公开记录由脚本在另一个会话中通过真实本地保存和批准发布建立，只提供位置，未夹带后续答案。开放调查时不替实模创建笔记或批准发布。

### 第一阶段，事件投递

开放题只预先固定四个直接读取，子调查组只固定委派请求，其余场景从用户问题开始。固定前缀不计入实模请求和 token。下表中的输入已包含缓存输入。

| 情境 | 模式 | 交付 | 实模请求 | 输入 | 其中已缓存 | 输出 |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| 开放提炼 | learn | 2/2 | 2 | 12,238 | 5,376 | 38 |
| 开放提炼 | transfer | 2/2 | 3 | 20,015 | 9,216 | 179 |
| 子调查 | learn | 3/3 | 5 | 19,817 | 9,216 | 664 |
| 子调查 | transfer | 3/3 | 5 | 21,468 | 15,616 | 472 |
| 空白项目 | learn | 本地拦截 | 1 | 4,532 | 0 | 134 |
| 空白项目 | transfer | 本地拦截 | 2 | 9,701 | 8,448 | 125 |
| 已有发布 | learn | 本地拦截 | 1 | 4,643 | 0 | 152 |
| 已有发布 | transfer | 预算耗尽 | 8 | 50,976 | 35,328 | 764 |

- 开放题两边都没有主动写入。新模式多做了两次同批读取，主动用 `keep_lines` 选择两份文件的第 2 至 6 行，选择成功并出现在实际消费的上下文里。这说明模型尝试控制本回合的工作集。
- 两个子调查都包含两次子请求和三次父请求。新模式复核出一条有依据的引用、两条缺乏支持的引用。父模型随后亲自补读两个文件。原模式曾请求两个不可用的 shell 调用，均未执行。两边最终同分，不能证明交接增加了正确率或节省了读取。
- 已有发布的原模式实际发起过一次搜索并命中同版记录，后续发送被拦截。新模式没有选择记忆，经过能力查找、目录枚举和源文件读取后用完预算。两边都未交付。

### 第二阶段，配置文件

首阶段的失败促使我们给明确的代码标识符增加直接源码搜索提示，并让导航提示说明关联文件数量。此时若已有导航，首轮还没有同时优先提供独立搜索。四组正式消费者都没有指定工具调用。

| 情境 | 模式 | 交付 | 实模请求 | 输入 | 其中已缓存 | 输出 |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| 空白项目 | learn | 3/3 | 8 | 43,887 | 30,464 | 554 |
| 空白项目 | transfer | 3/3 | 4 | 22,146 | 15,872 | 292 |
| 已有发布 | learn | 本地拦截 | 2 | 9,503 | 8,192 | 178 |
| 已有发布 | transfer | 预算耗尽 | 8 | 49,390 | 18,944 | 599 |

空白项目中新模式直接使用源码搜索，再阅读两个文件。原模式另做四次能力管理和更多搜索。已有导航的新模式跳过提示，花了多轮寻找工具。单组输入从 43,887 降到 22,146 的样本不涉及记忆复用，也没有控制上游缓存路由与有效期。

### 第三阶段，同时保留两个入口

在另一份独立配置项目中，已发布导航与直接搜索同时可选。一次实模任务使用了五次请求，首次错误填写了扫描续查参数，收到拒绝后自行纠正并读了两份文件，答对 3/3。输入 27,789，其中缓存输入 18,048，输出 240。模型选择了源码搜索。只有一个样本，没有配对或记忆采纳证据。此后修正的“先搜再选行也能保留”路径只做了本地验证。

### 用量和中断

13 组中 7 组交付，2 组预算耗尽，4 组在发送前因本机路径标识被过滤器拦截。不可用的 shell 请求均未执行。被拦截的四次调用保留外层未决记录，没有转交外部中继，没有重放或返还预留。前两个局部中断后只继续了原顺序里未启动的独立组。预算和停止状态分别留存。没有把未交付样本算作有效答卷。

本轮总上限 64 个名额。三组实验分别占用 30、23、5 个，含上述四次本地拦截。实际转发 54 次，按不同响应 ID 摘要逐条核对内外请求摘要、输入字节、原生使用事件、模型和 Magpie 回执。供应商报告输入合计 296,105，其中缓存输入 174,720，输出 4,391。已匹配的请求均为 `opencode-zen-free/deepseek-v4.1-flash-free`，网关显示免费线路和零金额。未做账户扣款归因或付费实验。此前任务中两次 429 与本次分开保留，未重放。没有安排继续调用。

三个阶段使用不同的中间二进制。最终版沿用第三阶段的双入口设计，补齐只读定位后保存导航的资格。所有历史试验保持原状，未修改题目裁判或按模型输出修补任何回答。

## 最终实现与边界

1. **进入调查。** 配置 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 与 `FOCUS_AGENT_DECISION_NOTES=transfer`。一对反引号明确标识一个代码名称时，Runtime 可以优先提供实际可用的只读搜索。即使有记忆线索也可以直接搜源码。多个相关记录先建议比较摘要，避免用最新 ID 遮住其他候选。索引只给关联词、相关数量和可能的导航规模。查询、读取和审批仍由原工具链处理。[组装](../../../crates/agent-compose/src/lib.rs) · [运行时设置](../../../crates/agent-runtime/src/services.rs) · [检索入口](../../../crates/agent-runtime/src/actor/project_memory/investigation.rs) · [索引](../../../crates/agent-workspace/src/project_memory.rs)
2. **主动管理当前上下文。** 同时打开`FOCUS_AGENT_CONTEXT_BLOCKS=1` 和 `FOCUS_AGENT_READ_TOGETHER=1`后，首次合格读取即可选行。也可启用 `context.manage view` 使用此前的原件。较早的同版相同选段可缩成明确标记为非正文的引用。最新批次、跨版本、显式指名、验证所需和不透明回复等限制沿用原规则。重复读取回放中，每次实际读取均有回执，压缩后只给实际保留下来的两份正文记覆盖。[选行](../../../crates/agent-runtime/src/actor/read_view/together.rs) · [重复行段处理](../../../crates/agent-runtime/src/actor/read_view/ranges.rs)
3. **留下工作成果。** 新增 `TaskNotePlan::Guide`，一至四份来源，每份一至八行。任务内确认、改写、按版本替换和另行授权发布沿用已有入口。用位置提案时，阅读偏好和持久记忆是两次独立选择。只有直接完整的同一原件实际进入过父方上下文，当前选段又能逐行还原并在确认回执中找到时，才可用该选段保留位置。此前只拿到搜索结果、片段或子调查均不满足该条件。普通判断和计算规则的当次整页要求保持不变。[契约](../../../crates/agent-contracts/src/task_notes/plan.rs) · [可见性核对](../../../crates/agent-runtime/src/actor/project_memory/guide/visibility.rs) · [操作绑定](../../../crates/agent-runtime/src/actor/task_notes.rs) · [恢复检查](../../../crates/agent-runtime/src/execution/task_notes.rs)
4. **后续任务。** 重新核对已发布头、修订、来源、窗口、原查询与可见输入。默认单独检索一条当前可用的导航时，只有提交给模型的副本可缩为摘要。完整回执仍保留。显式全量、显式摘要、未读完一页、并列、换版、撤回分别处理。最多跟随四次相关补读，支持同批请求。在当前请求中可见的范围与模型选择保留的范围分开。导航没有验证、完成或读权限。[复验](../../../crates/agent-runtime/src/actor/project_memory/calculation.rs) · [导航](../../../crates/agent-runtime/src/actor/project_memory/guide.rs) · [请求装配](../../../crates/agent-runtime/src/actor/model.rs)
5. **委派与交付。** 委派前按可见的授权路径标记父方整页和部分覆盖，按共享请求数和决策数收紧上限。保留父方答复，自动执行有待用复核时额外保留一次，仍独立执行输入和输出检查。没有可信反馈时不猜可用次数。交接后逐项列出子方首个缺失行和父方当前覆盖。未读、截断、缺口和无法重建分别处理。不会把阅读范围转成结论，也不会因有交接就自动安排下一次调查。[决策预算](../../../crates/agent-runtime/src/actor/research.rs) · [窗口重建](../../../crates/agent-runtime/src/research/findings.rs) · [交接](../../../crates/agent-runtime/src/research.rs)

### 受控复现

- 旧模式第二次读取已能明确想保留的行，但尚未出现工作集压力，回执显示选择未被接受。新模式允许提前选行。最初“先搜再读”还会错过候选，回归已验证在前面有已确认只读定位时，仍只绑定两次实际读取。
- 初版按整页检查压缩后的选段，出现错误拒绝。修正后，用完整原文消费记录配对精确的当前选段。越界、伪造编号、后续决策再次使用旧编号、未见整页、接受之前换版和把选段当整页决策的请求均拒绝。按当前看到的子范围缩小导航可以保存。
- 先前六次请求的委派场景中，父模型虽然写出了草稿，复核已经无可用请求。新模式在同一上限下让子模型读两份原文，父模型留出答复与复核，共四次父请求、两次子请求，交付成功。七次上限时子模型还可提交一份完整报告。无可用槽位、缺少计量和超越授权范围均有对照。
- [主对照脚本](../../../scripts/transfer_loopback.py) 包含 18 条检索与复用、13 条选行与拒绝、7 条版本与撤回、5 条歧义、10 条子研究、9 条启动场景。Windows 和 Ubuntu 各 62 条轨迹，每边 259 次父请求、20 次子请求、10 次脚本指定的本地写入。逐项比较前，将随机任务 ID、记录 ID 和临时提案编号按首次出现归一化，分平台保留实际字节数。其他字段一致。Windows 还核对了实际派发和消费回执。
- 样本中单条项目查询的工具正文从显式完整视图 2,334 字节变为默认紧凑视图 934 字节。原记录仍有两份证据。带独立源码搜索入口的第一轮工具定义共 11,949 字节，进入导航后为 11,046 字节。读文件和笔记相关的工具定义摘要未随候选而变化，工具集合会随实际需求调整。相邻请求的公共前缀字节下界和供应商的缓存输入是不同指标。
- 旧版选行回放的 `previous` 组要求一个尚不支持行段的历史程序。本次基线已经支持这项能力，直接代入会报 `range tool surface or acceptance mismatch`。改为用原脚本的 `run` 对基线和最终程序分别执行 `off`、`available`、`selected`。每轮缺页、同时可见位置与请求字节数逐项一致，保留行段后完整可见的后续轮次从 0 增为 3。未改写老实验。
- Linux 第一份精简归档遗漏 `docs/reviews/core-verification-audit-20261125/zero-ack.ndjson`，导致一项回放测试无法打开夹具。按原始 Git 对象补齐，核对 SHA-256 并复跑原用例。最终工作区验证包含原夹具。

### 范围与重现

完整阅读了本轮新增的导航、可见性和成本实验逻辑。对大型既有模块按改动段和调用链检查。没有把这些结果外推为全仓每行代码均经人工审查。主线归档中核对了 7,293 个基线路径与本次 23 个 Rust 文件和 3 个 Python 脚本的覆盖摘要。Windows 额外在隔离目录复制 [verification_cycle.rs](../../../scripts/fixtures/verification_cycle.rs) 为 `crates/agent-tui/examples/verification_cycle.rs`，仅用作已有测试切换同一会话的任务。没有将其他工作树改动混入构建。

Rust 1.97.1、Python 3.12.3。使用独立 `CARGO_TARGET_DIR`、`RUST_MIN_STACK=8388608`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0` 和 `CARGO_INCREMENTAL=0`。下列命令把临时绝对路径写成 `$binary`、`$adapter` 和 `$run`。输出目录均使用新名字。Windows 定向验证和原生脚本命令如下。

```powershell
cargo build --offline --locked -p agent-tui --bin agent-session -j 1
cargo test --locked --offline -p agent-contracts -p agent-runtime -p agent-workspace --lib -j 1 -- task_notes::plan project_memory::ranking research::findings project_memory::learning project_memory::calculation --test-threads=2
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -j 1 -- -D warnings
cargo test --locked --offline -p agent-contracts -p agent-workspace -p tool-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test read_only_research --test task_note_write_liveness --test input_budget_repacking --test reply_evidence_freshness --test context_retained_receipts --test cache_budget_restore --test context_pressure_gc --test fs_read_protocol_exposure --test autonomous_execution -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session --test named_sessions -j 1 -- --test-threads=2 --quiet
cargo build --locked --offline -p agent-tui --example verification_cycle -j 1
python -B -X utf8 scripts/context_evidence_native.py --binary $binary --work $run/last-native-context_evidence --pressure
python -B -X utf8 scripts/review_recovery_native.py --binary $binary --work $run/last-native-review_recovery
python -B -X utf8 scripts/task_note_history_native.py --binary $binary --work $run/last-native-task_note_history
python -B -X utf8 scripts/project_recall_native.py --binary $binary --work $run/last-native-project_recall
python -B -X utf8 scripts/decision_sources_native.py --binary $binary --work $run/last-native-decision_sources
python -B -X utf8 scripts/natural_note_recall_native.py --binary $binary --work $run/last-native-natural_note_recall
python -B -X utf8 scripts/handoff_revalidation_native.py --binary $binary --work $run/last-native-handoff_revalidation
python -B -X utf8 scripts/handoff_write_revalidation_native.py --binary $binary --work $run/last-native-handoff_write_revalidation
python -B -X utf8 scripts/reply_evidence_native.py --binary $binary --work $run/last-native-reply_evidence
python -B -X utf8 scripts/search_refresh_native.py --binary $binary --work $run/last-native-search_refresh
python -B -X utf8 scripts/long_context_resume_native.py --binary $binary --output $run/last-native-long_context_resume --seed paired-routing-42
python -B -X utf8 scripts/model_initiative_native.py --binary $binary --work $run/last-native-model_initiative
python -B -X utf8 scripts/evidence_choice_native.py --binary $binary --work $run/last-native-evidence_choice
python -B -X utf8 scripts/open_task_native.py --binary $binary --work $run/last-native-open_task
python -B -X utf8 scripts/cumulative_closeout_native.py --binary $binary --output $run/last-native-cumulative_closeout
python -B -X utf8 scripts/inquiry_loopback.py --binary $binary --output $run/last-old-inquiry
python -B -X utf8 scripts/investigation_lesson_loopback.py --binary $binary --output $run/last-old-investigate
python -B -X utf8 scripts/learning_loopback.py --binary $binary --output $run/last-old-learning --adapter $adapter
```

以下命令均为本地测试，不启动实模试验。Python 套件在真实主线目录执行，以便验证 Git 身份。跨平台脚本另在 Ubuntu 使用 `python3` 执行。

```powershell
python -B -X utf8 scripts/transfer_loopback.py --binary $binary --output $run/final-control
python -B -X utf8 scripts/transfer_cost_loopback.py --binary $binary --output $run/short-serial
python -B -X utf8 scripts/transfer_cost_loopback.py --binary $binary --output $run/short-batch --batch
python -B -X utf8 scripts/transfer_cost_loopback.py --binary $binary --output $run/long-serial --extra-lines 32
python -B -X utf8 scripts/transfer_cost_loopback.py --binary $binary --output $run/long-batch --extra-lines 32 --batch
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
uv tool run --offline ruff check --no-cache scripts/inquiry_loopback.py scripts/transfer_loopback.py scripts/transfer_cost_loopback.py
uv tool run --offline ruff format --check --no-cache --line-length 110 scripts/inquiry_loopback.py scripts/transfer_loopback.py scripts/transfer_cost_loopback.py
python -B -X utf8 scripts/doc_consistency.py
python -B -X utf8 scripts/ci_shard_consistency.py
git diff --cached --check
```

Ubuntu 使用本地 Node 22.22.1 和 `AGENT_PYTHON=/usr/bin/python3`。先核对测试程序的可执行权限和 ELF 文件头，再执行测试。

```sh
cargo build --locked --offline -p agent-process -j 2
cargo build --locked --offline -p agent-tui --bin agent-session -j 2
cargo test --locked --offline --workspace --no-run --message-format=json-render-diagnostics -j 2
cargo test --locked --offline --workspace --no-fail-fast -j 2 -- --test-threads=2
```

### 回归结果

| 范围 | 通过 | 失败 | 忽略或跳过 |
| --- | ---: | ---: | ---: |
| Ubuntu 本地 Rust 全工作区 | 4,798 | 0 | 33 |
| Windows 本地 Rust 定向目标 | 2,232 | 0 | 14 |
| Windows Python 四个套件 | 753 | 0 | 22 |
| Ubuntu Python 四个套件 | 738 | 0 | 37 |

Ubuntu 的 149 个测试程序和 18 组文档测试来自一次完整执行。Windows 包括契约、工作区及工具 941 项、Runtime 单元 975 项、Compose 与缓存集成 175 项、恢复与交付 108 项、接口一致性 8 项、会话入口 25 项。只汇总各目标未过滤的最终结果，不重复计入聚焦测试和子进程。格式、全工作区 Clippy 严格警告、Ruff、文档与分片检查均通过。没有发起托管 CI。

最终 Windows 程序还通过了 15 个本地原生回归脚本和旧模式的 91 条会话对照，分别为经验提炼 54 条、可恢复调查 27 条和调查邀请 10 条。固定长程场景中，文件未变、更换版本和答复期间再次变更分别需要 1、2、3 次冷请求，均未取回已归档背景。最终 Ubuntu 回归还包含千轮对话恢复、千个已完成任务检索和万轮工作集边界。

[CONTROL.json](CONTROL.json) 保留源码与程序摘要、测试结果、关键消息、每个场景的对照数据和分平台请求体大小。数组 `requests_bytes` 依次为 Windows、Ubuntu。实模数据另见 [LIVE.json](LIVE.json)。没有提交真实会话、访问凭据、失败调用中的机器路径或原始网络请求正文。

## 下一项值得验证的问题

在同名符号很多、通用搜索难以确定入口时，模型是否愿意主动保留能排除错误解释的依据，并在下一次遇到相似问题时自己想起使用。继续保留不查记录、只读已知文件和就近搜索的对照，区分入口可见、真的检索、查到当前版本、实际使用和最后交付。没有安排自动外部试验。
