# 导航是否值得查，子研究是否值得派

**建议保持默认关闭。** 项目里有许多同名符号时，旧任务留下的导航能减少重复扫描。若稳定入口已知，先读入口再查依赖更省。在本次受控项目中，省去的读取尚未抵消首次保存、审批发布和换版维护的成本。一次实模自由调查走通了源码搜索，另一次停在首次读取失败之后。实模没有完成导航复用。保留直接调查、只补缺口和独立复核三种选择。

[配置与用法](../../AGENT_RUNTIME_SESSION.md#按缺口选择读取和委派) · [本地结果](CONTROL.json) · [修复前的实模试验](LIVE.json)

## 任务和证据范围

本次从本地 `main` 的 `3ecc9b5310324bbecbb1ddc5675ded4211300e60` 直接开发。改动围绕三个可观察的选择。

1. **进入任务。** 模型要先查公开记忆，还是直接读入口、搜索源码。索引提示只给同版历史，不声称源码当前有效。
2. **继续工作。** 模型能否随批读标记自己的选段，区分曾经见过和本次请求仍然可见。哪些行已补齐，哪些仍缺，哪些阅读扩大了范围。
3. **收尾和委派。** 模型能否主动选择独立复核、只调查父方缺页，或放弃无关调查。子方引用有缺口时，父方复核的成本是多少。

完整阅读了新增历史、行段使用记录、批次选行和引用处理的实现及对应场景。针对模型组装、工具回执、检查点、项目索引、委派和版本检查，沿相关调用点与变更段核查。没有逐行审阅所有 crate。以下说明分别标出静态边界、实际执行过的本地脚本和有限的实模观察。

### 从实施前的故障到生产路径

| 用户动作或故障 | 本次路径 | 边界 |
| --- | --- | --- |
| 在同一批两个文件上各标自己的行号，旧模式拒绝两次选择 | [读取时选行](../../../crates/agent-runtime/src/actor/read_view/together.rs) 和 [范围校验](../../../crates/agent-runtime/src/actor/read_view/ranges.rs) | 每个成员只认自己的原生页，先返回的标为等待。最后一次通过后才安装整组选区。|
| 已经补齐后，后续请求仍显示空导航 | [缺行和消费记录](../../../crates/agent-runtime/src/actor/project_memory/guide/usage.rs) | 对照实际发出的文件窗口和父方消费回执。预览、引用占位、子方阅读、重复装配不能充当新的直接读取。|
| 重启后无法分辨历史查询是否真的需要补读 | [任务历史](../../../crates/agent-runtime/src/execution/task_notes/guide_history.rs)、[索引](../../../crates/agent-workspace/src/project_memory.rs) 和 [汇总入口](../../../crates/agent-runtime/src/actor/project_memory/investigation.rs) | 公开身份、修订和来源绑定一致才合并。当前状态需经[显式检索复验](../../../crates/agent-runtime/src/actor/project_memory/calculation.rs)。|
| 父方已经看全仍发起重复调查 | [父窗口](../../../crates/agent-runtime/src/actor/project_memory/guide/visibility.rs) 和 [委派](../../../crates/agent-runtime/src/actor/research.rs) | 仅在模型显式指定 `gaps_only=true` 后缩小实际子范围。先验证全部原始路径，随后再核对同一指令、可见整页与文件版本。|
| 子报告有不受支持的引用，父模型不清楚该复核哪几行 | [引用检查](../../../crates/agent-runtime/src/research/findings.rs) 和 [请求组装](../../../crates/agent-runtime/src/actor/model.rs) | 对授权、已读且复核过的短文件，最多提示一条引用中的三行。保留拒绝数和未决问题。提示放不下时退回已核实的引用。|
| 第一次读取目录或猜错路径后，搜索工具从下一请求退出 | [起步恢复](../../../crates/agent-runtime/src/actor/project_memory/investigation.rs) 和 [工具选择](../../../crates/agent-runtime/src/actor/model.rs) | 只有用户点名的单个标识符才可作为搜索词。仅一次额外的候选机会，仍需工具实际可用、预算允许和模型主动选择。|

[组合入口](../../../crates/agent-compose/src/lib.rs) 使用 `FOCUS_AGENT_DECISION_NOTES=adaptive`，沿用自主记忆与版本服务。没有增加编排者。权限、审批、提交和恢复继续由 Core 处理。工作集里的一次选择只改变保留偏好。保存到任务笔记、对外发布、修订和撤回仍需分开执行。旧检查点可以缺少新字段，写过新字段的检查点应使用兼容版本读取。

## 记忆是否减少了工作量

[成本脚本](../../../scripts/adaptive_cost_loopback.py) 使用相同的合成项目、受控问题、来源版本、一次最终复核以及动态上下文。每种策略首次定位后，连续做三项不同调查，入口切换一次，再做三项调查。后续提问分别涉及普通分支和等待时间、两个分支、紧急分支和等待时间。切换时只改入口，两套实现均保留。每项调查使用独立命名会话，发布者在原会话修订。

脚本规定工具决策，使用实际 `agent-session` 的文件、搜索、公开索引、审批、检查点和请求组装。搜索组根据真实命中预测附近行段。答题器只解析编号源码行，同时检查两个导入和定义。导航说明没有保存题目答案。这里验证给定策略的代价和可行性，不能据此比较模型推理水平。

### 版本稳定时

下表是 Windows 六次稳定调查的合计。普通项目有两个实现、五个文件，每次搜索有 8 条命中。高重名项目多出 13 个同名实现，总共 31 个文件，每次搜索有 47 条命中。已知精确位置组预先得到包括换版在内的正确行号，只用作下界。其余组按说明自行读取。

| 策略 | 请求 | 直接读取行 | 普通项目请求字节 | 高重名项目请求字节 | 高重名项目搜索扫描的文件次 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 搜索后就近批读 | 24 | 48 | 427,422 | 469,560 | 186 |
| 只知道入口，再按导入读两份文件 | 24 | 72 | 414,216 | 414,216 | 0 |
| 已知所有精确位置 | 18 | 48 | 318,168 | 318,168 | 0 |
| 查询已发布导航，`transfer` | 24 | 48 | 440,121 | 440,121 | 0 |
| 查询已发布导航，`adaptive` | 24 | 48 | 436,707 | 436,707 | 0 |

高重名场景中，新模式相对直接搜索少传 32,853 字节，约 7.00%。普通项目多传 9,285 字节，约 2.17%。两组均没有减少模型请求数。与旧导航相比，新模式在六次稳定调查中少发六张重复导航提示。只知道入口的策略虽然读了更多行，总请求体却更小。

### 从首次定位算到入口切换之后

每组都包含首次定位、六次稳定调查和一次换版调查。导航组额外包含发布者的更新回合，分别完成两次任务笔记写入和两次批准发布。首次定位时只保留位置，答题仍需检索和读取。每个规模合计 42 个回合。

| 策略 | 请求 | 直接读取行 | 普通项目请求字节 | 高重名项目请求字节 | 高重名项目最后一次请求的字节合计 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 直接搜索 | 32 | 118 | 572,894 | 629,078 | 175,700 |
| 已知入口 | 32 | 146 | 557,495 | 564,518 | 153,937 |
| 已知精确位置 | 25 | 118 | 445,458 | 452,481 | 154,522 |
| `transfer` | 41 | 184 | 813,517 | 830,365 | 199,292 |
| `adaptive` | 40 | 184 | 790,139 | 806,987 | 198,987 |

新模式比直接搜索多 8 次请求，高重名场景多传 28.28%，普通项目多传 37.92%。审批次数单列，未估算人工等待时间。表中按回合累加最后一次请求的字节数，脚本字段为 `review_bytes`。最后一次可能是复核，也可能直接交付，还含已有上下文和工具定义，不能把整段字节都当成复核的边际成本。

- 高重名场景中，首次定位并批准发布比直接定位多 56,601 字节。入口切换和更新的额外开销为 108,120 + 124,197 − 78,156 = 154,161 字节。与旧模式相比，换版后当前请求重新提供了可用的源码搜索，少一次显式加载工具。
- **敏感性估算。** 假设以后每次稳定调查都少传 5,475.5 字节，首次发布约需 11 次复用才能抵消，加上一次切换与维护约需 39 次。实测每组只有 6 次稳定复用。上述数字既没有计入真实价格和等待时间，也没有验证模型会按该路径使用导航。普通项目中每次查导航的平均字节数更高，在同一假设下无法靠增加次数摊平。

### 缓存与工具变化

[本地测量方法](../../../scripts/terminal_bench_pilot/credential_relay.py) 对相邻请求的序列化正文按 1,024 字节分块比较。成本脚本先按实际请求数和字节数对齐每个回合，再剔除跨任务的第一对。公共前缀是字节下界，不能换算为供应商命中 token。

- 高重名项目的六个稳定调查中，直接搜索与两种导航都有 18 对任务内相邻请求，其中 6 对的工具集合或定义发生变化。Windows 上直接搜索的公共前缀下界合计 67,584 字节，两种导航均为 43,008 字节。
- 搜索结果本身也会成为下一次请求的可重复前缀。更长的前缀和更小的请求体是两个不同目标。没有为了固定前缀而锁定工具、禁止换版或停用上下文回收。平台间字节数与分块下界分开保存。
- [脚本里的模拟用量](../../../scripts/inquiry_loopback.py) 只用于驱动预算和收尾。下文的实模用量由独立的响应账本核对。

## 长程任务和记忆边界

[会话对照](../../../scripts/adaptive_loopback.py) 经由原生 CLI 写入和恢复。每条轨迹把父方送出的上下文与实际消费回执逐一对齐。以下观测只表示在指定决策下实际可见的内容。

- 一次同时标记两份文件，第一份回执为等待，最终回执才生效。漏标、重复路径、成员读失败、越界、混合写法、片段冒充整页都没有获得越权保留。授权被拒后该笔记仍在任务本地，其他会话查不到。
- 导航指向第 3 至 5 行，当前只见第 4 行时，提示分成第 3、第 5 行。分次读完的相邻片段可以补齐初始缺行。另有 Rust 单测覆盖八行内全部 256 种组合，包括上界行号。
- 同一任务连续四次查询，分别执行精确补读、读整页、主动放下和检索前已经读全。下次查询看到两次补齐、一次扩大、一次放下、一次预先可见。消费的直接读取共五次、19 行，其中 6 行在导航以外。放下后再读的内容不会追加进这次统计。独立命名会话、不同修订、多个候选没有继承同一提示。

### 保留上限和实际重启

[历史耐久脚本](../../../scripts/adaptive_history_loopback.py) 独立运行本地短、长两个阅读任务。第一次开发预演在准备第 24 次决策时仍要求调用工具，脚本失败。事件显示第 23 次已经消费，第 24 次的工具列表为空，没有新的消费回执。修订后的短组保留原始 24 次初始额度，前七个回合使用了 22 次决策，第八个回合查询后只报告限制。没有提高已有任务的额度，也没有把打开新进程当作新预算。

另一个独立任务从首次创建即使用 48 次本地决策上限，共用了 39 次。四次扩大阅读后接八次精确阅读，再查询一次。每次重新启动 `agent-session`，同一任务的决策序号保持连续。重复使用相同问题是为了核验计数和淘汰行为，不能把十二次答对当作十二个独立的质量样本。

| 观察点 | 保留查询 | 补齐 | 扩大 | 直接读取行 | 范围外行 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 第五次查询前 | 4 | 4 | 4 | 44 | 24 |
| 第九次查询前 | 8 | 8 | 4 | 64 | 24 |
| 第十三次查询前 | 8 | 8 | 0 | 40 | 0 |
| 切换任务后首次查询前 | 8 | 7 | 0 | 35 | 0 |

第十三次查询后没有补读，切换任务时最近八次中有一次仅查询。发布者撤回后命中为零。两系统各检查 32 份含阅读任务历史的检查点快照，每份中该任务最多八条，历史数组紧凑编码最大 2,637 字节。这是该样本的字段观测值，不代表检查点总大小或项目存储上限。退出当前统计不删除旧检查点。

[独立的长上下文回归](../../../scripts/long_context_resume_native.py) 在两系统使用相同的固定种子。三组热阶段各使用 14 次请求。原件未变、恢复前换版、答复期间再次变化的冷阶段分别使用 1、2、3 次请求，三组均交付，均未取回归档背景。这个回归核对原有恢复行为，不证明新导航减少了这些请求。

## 父子研究和交付

以下是 Windows 原生会话里受控的父子请求。父方原件与子方核验过的短引用分开保留。父子既共用决策和供应商预算，也各自受工具权限约束。

| 选择 | 父请求 | 子请求 | 父方直接读取行 | 总请求字节 |
| --- | ---: | ---: | ---: | ---: |
| 两份原件都可见，要求独立复核 | 5 | 3 | 11 | 102,344 |
| 两份原件都可见，明确只查缺口 | 5 | 0 | 11 | 89,803 |
| 一份完整、一份局部，明确只查缺口 | 5 | 2 | 8 | 97,636 |
| 一条引用无依据，父方报告资料不足 | 3 | 3 | 0 | 61,266 |
| 同一报告，父方另读两行 | 4 | 3 | 2 | 81,130 |
| 同一报告，父方另读整份短文件 | 4 | 3 | 6 | 80,923 |

- 全部可见时，调用 `research.request` 本身仍占一次父方选择。模型也可以直接跳过委派。只有同版、当前完整可见且确实消费过的页能缩小子集合。故意在委派前改动父方已经看过的文件后，该文件仍被调查。恢复仅一份文件的交接时，没有新增子请求，父方过去的整页没有变成当前可见页。
- 子报告故意把普通分支猜错，第一份文件只读了第 1 至 2 行，却引用第 4 至 5 行。第二份引用有支持。脚本答题器只解析父方实际原文和已核实的子引文，两种补查都答对三个字段。补读两行比读六行少四行，却多发 207 字节。相对直接报告不确定，补两行多一次父请求、19,864 字节。不能将放弃回答和完整回答当作同等质量。
- [原有预算回归](../../../scripts/research_choice_loopback.py) 使用本地合成用量。24,200 的输入上限下父方得到共享预算不足的停止原因，四次请求全是父方。30,000 上限下两次子请求完成交接，四次父请求得到答复。子模型的成功读取、父模型看到交接、实际采纳、最终答对分别核算。

## 实模观察和停止原因

这里只记录修复首次文件读取失败之前的 Windows 二进制。程序摘要、初始合成源码、问题、判分规则、顺序和每条已确认响应的用量见 [LIVE.json](LIVE.json)。这轮使用全新的 `BeaconWindow` 项目，既没有转发此前受阻的请求，也没有拿开发用的 `RetryLane` 对照充当独立实模样本。

预先固定六组，每组最多八次真实请求。前面三组分别没有发布、已有同版发布、已有旧版发布。模型自行选动作。余下三组分别固定一次选行批次、仅查缺口的委派和独立复核的委派。后面四组只完成本地预演。脚本预置的发布在单独会话经批准完成。实际答题会话没有项目发布权限，文件修改和进程工具均关闭。首轮离线预演曾在独立调查后重复读取已看的入口，耗尽本地轮次。删去预演中这次冗余阅读后重新检查了全部六组。真实请求的额度和问题保持原样。

| 已启动的条件 | 已确认请求 | 输入 token | 缓存输入 token | 输出 token | 结果 |
| --- | ---: | ---: | ---: | ---: | --- |
| 无项目发布 | 5 | 35,202 | 18,688 | 287 | 三次文本搜索，一次收尾复核，交付 3/3 |
| 有同版发布 | 2 | 10,323 | 8,960 | 172 | 出现导航入口，未查询。未交付，按固定规则计 0/3 |

第二组第一次把工作区根目录 `.` 当成文件读取，参数错误后下一请求没有 `search.grep`。随后模型请求了未开放的 shell，并查找能力。shell 被拒，未执行。准备下一次请求时，失败调用的参数含本机路径，本地发送前检查将其拦截。这里没有存储路径或失败命令正文。没有证据表明导航被检索、采纳或者造成了失败。

停止时已按响应 ID 对齐第一组的五条。之后只核对现有网关账本，又匹配了第二组两条，合计七条，无切换和转交。网关模型 `opencode-zen-free/deepseek-v4.1-flash-free` 报告免费路由及金额 0。没有账户实际扣款证据。外层账本在被拦截处仍留有一次 `unknown`，输入预留 21,313、输出预留 3,072，未释放、未重放。它没有到达内层网关。模型首稿没有独立保留，无法与复核后的最终结果比较。两组完成状态不同，不能比较平均质量、缓存命中提升或节费。

### 根据失败补的本地回归

对首次错误和猜错路径分别用合成目录复现。修复前第一次能用搜索，失败后立即退出。修复后第二次请求仍可用，经脚本选择搜索，再批读两处原文，可以回答全部字段。失败调用中的路径和参数不作为建议的查询词。连续失败、多个标识符、没有标识符、搜索禁用、初始成功、混合批次和旧模式均有反向检查。Rust 单测检查审批拒绝、可变更工作区或缺少受信错误类型时不提供恢复。没有放宽本地出站检查，也未恢复受阻的会话。修复的实模效果仍待验证。

## 复验范围

源代码和运行程序均在本地核验。没有新建工作分支、推送或运行托管 CI。以开工时主线为基线，分别导出到两个系统的独立临时目录，只叠加本次代码。保留共享工作树中的其他改动。Rust 使用 `1.97.1`，`RUST_MIN_STACK=8388608`，关闭增量、开发和测试调试信息。Ubuntu 为 WSL，使用 Node 22.22.1 和 `AGENT_PYTHON=/usr/bin/python3`。先核对 Git blob、源码摘要和与最终代码一致的 Rust 文件，再检查实际程序和结果。第一次实模观察、后续修复和脚本校验分别记录。

### 运行方式

以下命令中的程序和输出位置是占位变量。所有本地会话都使用新的空目录。为了检验同会话的任务切换，构建时只在临时源码树内把已有 `scripts/fixtures/verification_cycle.rs` 放入 `crates/agent-tui/examples/`，编译后去掉该测试副本。该程序通过 Runtime 的公开接口切换焦点并写检查点，所有实际回合仍由 `agent-session` 驱动。

```sh
cargo build --locked --offline -p agent-process -j 1
cargo build --locked --offline -p agent-tui --bin agent-session -j 2
cargo build --locked --offline -p agent-tui --example verification_cycle -j 2
python -B -X utf8 scripts/adaptive_loopback.py --binary "$binary" --adapter "$adapter" --output "$run/core"
python -B -X utf8 scripts/adaptive_cost_loopback.py --binary "$binary" --decoys 13 --output "$run/busy"
python -B -X utf8 scripts/adaptive_cost_loopback.py --binary "$binary" --decoys 0 --output "$run/small"
python -B -X utf8 scripts/adaptive_history_loopback.py --binary "$binary" --adapter "$adapter" --output "$run/history"
```

Ubuntu 执行 `python3`。Windows 将 CLI 和测试例子合在一条 `cargo build` 命令中构建。工作区检查使用既有命令，程序测试先单独编译并核验可执行文件，再整仓运行。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -j 1 -- -D warnings
cargo build --workspace --locked --offline -j 2
cargo check -p agent-host --all-targets --locked --offline -j 2
cargo test --locked --offline --workspace --no-run --message-format=json-render-diagnostics -j 2
cargo test --locked --offline --workspace --no-fail-fast -j 2 -- --test-threads=2
```

Windows 的定向命令如下。最终结果只汇总每个未过滤目标的输出，排除聚焦测试和子进程重复打印的统计。

```sh
cargo test --locked --offline -p agent-contracts -p agent-runtime -p agent-workspace --lib -j 1 -- task_notes::plan project_memory::ranking guide_history guide::usage first_read_recovery research::findings read_view project_memory::learning project_memory::calculation --test-threads=2
cargo test --locked --offline -p agent-contracts -p agent-workspace -p tool-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --lib -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-compose --lib --test coding_revision_completion --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-runtime --test file_revision_resume --test read_only_research --test task_note_write_liveness --test input_budget_repacking --test reply_evidence_freshness --test context_retained_receipts --test cache_budget_restore --test context_pressure_gc --test fs_read_protocol_exposure --test autonomous_execution -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-conformance --test builtin --test dependency_boundaries -j 1 -- --test-threads=2 --quiet
cargo test --locked --offline -p agent-tui --bin agent-session --test named_sessions -j 1 -- --test-threads=2 --quiet
```

Python 单测和文档检查在仓库内运行。另用离线 Ruff 检查五份本次改动的脚本。

```sh
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/package_endurance_v3/tests -v
python -B -m unittest discover -s scripts/package_endurance_v4/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
uv tool run --offline ruff check --no-cache scripts/adaptive_loopback.py scripts/adaptive_cost_loopback.py scripts/inquiry_loopback.py scripts/transfer_loopback.py scripts/adaptive_history_loopback.py
uv tool run --offline ruff format --check --no-cache --line-length 110 scripts/adaptive_loopback.py scripts/adaptive_cost_loopback.py scripts/inquiry_loopback.py scripts/transfer_loopback.py scripts/adaptive_history_loopback.py
python -B -X utf8 scripts/doc_consistency.py
python -B -X utf8 scripts/ci_shard_consistency.py
git diff --cached --check
```

### 结果与重放材料

[CONTROL.json](CONTROL.json) 记录本地程序和源文件的 SHA-256、脚本摘要、逐项结果、平台字节差异、初始预算失败和本地回归结果。成对的值依次为 Windows、Ubuntu。实模观察单独使用 [LIVE.json](LIVE.json)。没有把实际工作区路径、未开放工具的命令参数、账户凭据、会话存档或原始网络请求提交到仓库。

新模式的 64 条原生轨迹包括选行 16 条、导航 11 条、分段 4 条、委派 13 条、恢复和授权 10 条、首次读取 10 条。每个系统 63 次按计划交付、1 次按计划拒绝。另有 84 个成本对照回合和 25 个历史与预算回合。Windows 与 Ubuntu 的工作区路径编码和请求字节可能不同。上述回合使用本地响应器，不能按真实模型答题数量汇总。

另跑了以下原有脚本。全部使用同一份最终 Rust 实现和本地响应器。

```sh
python -B -X utf8 scripts/long_context_resume_native.py --binary "$binary" --context dynamic --seed a65de974e91ac63b --output "$run/long"
python -B -X utf8 scripts/research_choice_loopback.py --binary "$binary" --output "$run/research"
python -B -X utf8 scripts/task_handoff_loopback.py --binary "$binary" --output "$run/handoff"
python -B -X utf8 scripts/context_evidence_native.py --binary "$binary" --pressure --work "$run/pressure"
python -B -X utf8 scripts/review_recovery_native.py --binary "$binary" --work "$run/reviews"
python -B -X utf8 scripts/inquiry_loopback.py --binary "$binary" --output "$run/inquiry"
python -B -X utf8 scripts/investigation_lesson_loopback.py --binary "$binary" --output "$run/investigation"
python -B -X utf8 scripts/transfer_loopback.py --binary "$binary" --output "$run/transfer"
python -B -X utf8 scripts/learning_loopback.py --binary "$binary" --adapter "$adapter" --output "$run/learning"
```

- `transfer`、`learn`、`inquiry`、`investigate` 各 62、54、27、10 条。逐项核对原有响应器的动作和结果。这里不把任务 ID、平台字节数或整个请求正文视为跨平台恒等值。
- 25 个答复恢复场景中，8 次交付、17 次预期拒绝。9 个证据压力场景含 2,000、2,500、3,000 三档合成子方输入，三档都保留了最后一次父请求的原文。交接和独立调查仍按实际回执判断。

### 最终验证

| 范围 | 通过 | 失败 | 忽略或跳过 |
| --- | ---: | ---: | ---: |
| Ubuntu 本地 Rust 全工作区 | 4,802 | 0 | 33 |
| Windows 本地 Rust 定向目标 | 2,236 | 0 | 14 |
| Windows Python 四个套件 | 753 | 0 | 22 |
| Ubuntu Python 四个套件 | 738 | 0 | 37 |

Ubuntu 的 Rust 结果来自 149 个测试程序和 18 组文档测试，包含千轮对话回收与冷恢复、千个已完成任务检索、万轮任务工作集上限。Windows 包括契约、工作区和工具 941 项，Runtime 单元 979 项，Compose 和缓存 175 项，恢复与交付 108 项，一致性与依赖方向 8 项，会话入口 25 项。格式、全工作区 Clippy 严格警告、Ruff、文档与分片检查通过。

修复首次读取失败之前，另一次独立回归的 Rust 结果为 Ubuntu 4,801 项、Windows 2,235 项。仅该版参加实模观察，后续新增的失败恢复在本地完成验证。两版计数不相加。

## 下一次验收

在新的调查中检验模型遇到目录读取错误时是否主动恢复，是否根据工作量决定检索或放下导航，以及能否在子报告不充分时选择成本合适的复核。优先比较同样问题、相同交付质量下的实测请求、判断依据和实际用量。未安排自动外部调用。
