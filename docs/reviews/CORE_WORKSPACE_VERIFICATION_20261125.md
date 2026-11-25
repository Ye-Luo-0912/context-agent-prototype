# 仓库核心验证审查 · 2026-11-25

**Core 权限与副作用、存储恢复和若干长程旅程有双平台实证。整个后端仍有可复现的行为缺口，当前达不到路线图的退出条件。** 远端主干的测试作业被编译门禁阻断。将该目标单独处理后，Windows 和 Ubuntu 仍有 10 条相同的回归用例在单独进程中稳定失败。[路线图退出条件](../ROADMAP.md#退出条件) · [逐模块计数、失败用例及对照数据](core-verification-audit-20261125/evidence.json)

## 审查对象与口径

- 全量测试冻结于 `358116e32891b8608ef3bd01667f89a1feba1c42` 上的共享工作树。冻结时有 20 个已跟踪文件带修改、2 份未跟踪报告。按 Git 路径、模式和检出原始字节散列冻结了 8,927 个文件，快照为 `aa32aaee3c174d16cfa2f3c2cd29f7e6ec41a2a4d6b1803fb209fcc0488afb23`。Windows 原生和 Ubuntu WSL2 各自使用独立目录、Git 索引和 Cargo 输出。
- 清点了全部 20 个 Rust 成员和 Cargo 登记的 111 个集成目标。对 623 个 Rust `src/tests/benches/examples` 文件做了字节、字面量编译输入和显式忽略标记检查，共 477,936 行，含测试和注释。另清点 214 个脚本和 70 个 .NET 源码、项目及界面文件。`crates/agent-eval/evidence` 下 6,032 个历史数据文件计入快照，单列为数据。
- 完整读取了仓库开发约定、Cargo 成员表、两份 Actions 工作流、双平台打包入口和关键失败夹具。手工追踪了 Core 受理与提交流程、Runtime 恢复及预算装箱、Dynamic 与进程适配器的消费归因、回放、Provider 逐次用量、Host 与 .NET 接线。下表给出实际执行范围。手工逐行阅读只覆盖上述重点路径。
- 审查期间有并行桌面开发。远端 `main` 核对到 `358116e3`。本地桌面补验覆盖 `5a4b377d` 上冻结至 `c21eedc7` 的工作树。两轮差异均限于 `apps/Agent.Desktop`，Rust、契约、脚本和客户端测试输入按原始字节复核。最新桌面快照在两端强制重建 Debug 和 Release，并用同源码的真实 Host 重跑 .NET 测试、发布和无界面自检。取证时本地 HEAD 已到 `7a967ef1`。截止快照之后的文件差异仅为桌面 UI 路线文档。[快照与补验记录](core-verification-audit-20261125/evidence.json)
- 本轮使用本地模型回环，新增供应商模型请求为零。`RUST_MIN_STACK=8388608`、`-j 2` 和 `--test-threads 2` 用于大套件。测试和开发构建关闭增量编译及调试符号以控制磁盘用量。另按默认线程栈运行了单独对照。

## 已确认的阻碍

**1. 干净检出无法进入完整 Rust 测试。** `agent-compose/tests/apk_reverse_long_task.rs` 在编译期引用 `experiment-evidence` 里的 `task.md` 和 `review-task.md`。该目录被 Git 忽略。双端干净副本的严格 Clippy 和 `cargo test --workspace` 都在此失败。把本机这两份原始输入只补入审查副本后，两端严格 Clippy 均通过，该测试目标的普通用例通过，真实供应商用例保持显式忽略。这解释了同一代码在开发目录和 CI 中出现不同结果。远端 `45536361942` 的两个 check 作业均报告相同文件缺失，依赖它们的 Rust test 作业显示 skipped。[编译引用](../../crates/agent-compose/tests/apk_reverse_long_task.rs#L25) · [工作流](../../.github/workflows/ci.yml#L104) · [GitHub Actions 回执](https://github.com/Ye-Luo-0912/context-agent-prototype/actions/runs/45536361942)

**2. 必需正文在可用预算内仍可能退出实际模型请求。** 用现有集成夹具运行真实 Actor、Core 和 `fs.read`，观察最终模型输入、`ContextDegraded` 和消费 ACK。在单正文同修订样本中，可用输入预算为 1,231，实际发包估算为 920，完整第二行、正文标志和对应 ACK 窗口均缺失，并记录 `BudgetExcluded`。同一材料在较宽窗口下的含正文请求估算仅为 1,153。同修订原协议、恢复正文和异修订对照共三条用例在两端单跑均失败。异修订负例记录了缺口，预期的有界重新装箱次数实际为零。问题涉及可用证据的保留与补装，当前观测到的 ACK 对缺失正文作了保守处理。[最终装箱入口](../../crates/agent-runtime/src/actor/model.rs#L1587) · [实际正文与 ACK 回归](../../crates/agent-runtime/tests/final_pack_body_coverage.rs#L359)

**3. 离线回放会把现代失败日志中的预览记为已消费。** 对真实 `agent-session` 连续两回合返回本地 HTTP 拒绝。持久日志中两次 `ContextPrepared` 的选择都为空，两次 `TurnFailed`，`ContextConsumed` 共零次。普通 `agent-replay` 仍将第一条用户消息标成“第 2 回合消费”。成功对照有三份真实 ACK。回放按整段日志是否出现过任意 ACK 来选择兼容模式，现代零 ACK 日志也会进入旧模式。该失败样本的 `--recover` 正确停在序号 2 的已提交屏障。建议将日志版本或显式能力标记用于兼容判定。[回放分支](../../crates/agent-replay/src/lib.rs#L288) · [完整原生失败日志](core-verification-audit-20261125/zero-ack.ndjson)

**4. 必需失败和探索失败并存时，交付停滞提示仍受顺序影响。** 必需检查失败一次后，探索检查失败六次，下一条实际模型请求同时显示必需覆盖 0/1 和探索命令是 `last blocker`。调换顺序，两个域的结果相同，提示不再点名探索命令。两组 Task 均正确保持 active。必需通过加六次探索失败的对照正确关闭。上一轮覆盖的是后者和对称重复失败，本轮新增了不对称的混合失败。交付提示采用全局最近停滞目标，恢复建议也仍从全体失败命令起选。[交付停滞投影](../../crates/agent-runtime/src/execution/state.rs#L2049) · [上轮已覆盖的组合](BILLING_SCOPED_CONVERGENCE_20261125.md)

**5. Windows 受限 Python 验收阻断长程交付。** 同一发布包在普通宿主配方下完成 1,024 次回环、15 次冷恢复和 16 份答复读回。在 `windows_offline_read_confined` 下，第 1 阶段第 62 次本地请求进入验收，暂存的 Python 3.12 以 `0xC0000022` 退出，无输出。同一解释器和确定性源码在隔离外的原裁判通过，在隔离内仅运行 `python -V`，有无资源限制都复现相同退出码。同样限制下的系统 `where.exe /?` 成功。这把故障缩小到暂存解释器的启动路径，具体 DLL 或权限项仍待定位。Ubuntu 受限发布包完成了全部 1,024 次。[解释器暂存](../../scripts/billing_endurance/run.py#L383) · [Windows 启动接线](../../crates/tool-runtime/src/verification_sandbox/windows.rs#L326) · [此前的同类现场](BILLING_ENDURANCE_FIRST_GATE_20261123.md)

**6. Windows 回归门禁还受临时目录、盘符和测试栈影响。** 远端 Windows Python 主套件为 601 项，报告 5 个失败和 14 个错误。独立干净目录复现了缺少 `target` 导致的 14 个子用例错误。对同一物理临时目录，长路径的五项断言通过，8.3 短路径的五项断言失败。该启动器还显式要求 D 盘。当前机器 C 盘副本的五个启动器失败与远端五个路径比较失败分别统计。本机 D 盘直接运行还遇到 10 个 Git 子进程初始化错误。单独对照确认 Windows 上 `patch.dict(os.environ)` 往返后，子进程隐式继承时丢失了原有空 Git 配置值。保持原内容、显式传递子进程环境后，D 盘 601 项中 579 项通过、22 项跳过。另外，Windows 默认测试线程栈单跑控制耐久性用例以 `0xC00000FD` 栈溢出，8 MiB 栈运行通过。Ubuntu 的相同默认栈对照通过。[Windows 夹具目录](../../scripts/tests/test_terminal_bench_profile_host.py#L476) · [路径断言](../../scripts/tests/test_terminal_bench_independent_host.py#L24) · [启动器盘符边界](../../scripts/terminal_bench_pilot/launch_independent_e2e.ps1#L12)

## 核心回归的红项怎样解释

| 稳定失败的回归 | 核对结果 |
|---|---|
| Runtime 最终装箱的三项用例 | 两端均复现。实际发包、预算缺口和 ACK 已单独取样，见上文第 2 项。 |
| Compose 的 KV 生产序列 | 真实本地 HTTP 捕获中，第 4 个请求的指定证据区只保留上一轮助手消息，整包没有先前读取的 alpha 正文。外部引用区仍有其路径。需要为该场景明确直接带入或按需取回的验收方式。本次观测覆盖 HTTP 请求中的直接可见性和引用。[生产序列回归](../../crates/agent-compose/tests/kv_production_sequence.rs#L1537) |
| Context/GC 的文件正文对照 | 引擎夹具在文件正文保留上限为 8 的条件下，GC 后选中文件正文为 0，断言要求至少 2。此处有待对齐夹具的观察输入、正文选择与重读归因。[引擎对照](../../crates/agent-eval/src/hygiene.rs#L356) |
| Runtime 的读取复用测试 | 测试在首轮系统提示的固定英文句子上中止。独立夹具保留工具 schema、读取、编辑和陈旧修订的原有断言，只去掉该句子匹配，其余断言全部通过。[读取复用回归](../../crates/agent-runtime/tests/read_reuse_feedback.rs#L61) |
| TUI 忙时追加输入 | 真实编排的测试观察到同一 Task 两次模型请求，第二次带有纠正。终态依次为 `TurnCancelled` 和 `TurnCompleted`，现有测试等待两个 `TurnCompleted` 超时。[TUI 回归](../../crates/agent-tui/src/session.rs#L2175) |
| 原生 Chat 格式恢复 | 供应商层格式重试关闭时，实际是 4 个 Runtime 决策、4 次物理请求并完成。启用时是 3 个决策、4 次物理请求并完成。两组全部用量都有回执、文件内容正确、传输恢复计数为零。旧断言仍预期关闭时仅发 1 次并失败。[原生会话回归](../../crates/agent-tui/tests/operator_session.rs#L627) |
| TUI 失败输出片段 | 模型收到的尾片段在 1,997 字节原文的 1,873 处结束，最后 124 字节是省略的尾部。直接按原始字节区间核对两份片段，并继续原来的冷恢复和读取断言，均通过。[片段生成](../../crates/agent-runtime/src/prompt.rs#L3402) · [端到端断言](../../crates/agent-tui/tests/native_fact_channel.rs#L2613) |
| Compose 的 exact 回执展示 | 实际验证退出成功、身份稳定，后继请求含 `Recipe "native.pass" @"v1" pass`。回归在旧的 `exact_host_pass=true` 字面量处停止，本条用例中的后续断言仍需重新对齐。[断言位置](../../crates/agent-compose/tests/native_fact_channel.rs#L460) |

另有一个独立兼容差异。在相同读取、物化、ACK 的正常流程下，按路径查询驻留，进程内 Dynamic 返回 `previously-selected`，进程适配器返回 `first-read`。两端按修订和区间查询均正确区分已选行与新行。当前 Runtime 实际调用精确区间接口。[接口默认值](../../crates/agent-contracts/src/context.rs#L3901) · [进程适配器](../../crates/context-contextcore/src/adapter.rs#L293) · [生产调用](../../crates/agent-runtime/src/actor/tools.rs#L2355)

## 全量验证矩阵

以下 Rust 数字按每个顶层测试程序的最终摘要统计。子进程夹具的内部摘要、单跑和 opt-in 检查分别留账。纯源码直接入口的结果与提供本机输入后的覆盖分别列出。

| 验证入口 | Windows 原生 | Ubuntu WSL2 |
|---|---:|---:|
| 纯检出 strict Clippy / 整体 Cargo test | 两者均在编译测试目标时失败 | 同左 |
| 不含该目标的 Rust 库、二进制、集成和文档测试，通过 / 失败 / 忽略 | 4,301 / 12 / 32 | 4,334 / 13 / 30 |
| 仅补两份本机编译输入后，合并 111 个已登记集成目标，通过 / 失败 / 忽略 | 4,302 / 12 / 33 | 4,335 / 13 / 31 |
| 补输入后的 strict Clippy | 通过 | 通过 |
| `cargo build --workspace`、格式、成员分片检查和文档一致性 | 通过 | 通过 |
| Python 包 v3 / v4 / billing，发现的测试数 | 40 / 31 / 19，均通过 | 39 / 31 / 19 项通过，v3 另有 1 项跳过 |
| Python 主套件 | 详见第 6 项 | 601 项中 565 项通过、36 项跳过 |
| .NET SDK 10.0.301，真实 Host 链路 | 146 通过，1 个付费用例跳过 | 146 通过，1 个付费用例跳过 |
| 发布包 | 81 个文件校验、入口冒烟、60 项桌面无界面断言通过 | 同左 |
| 受限资源的额外 opt-in | 3 项 Dokan 2.2 通过 | 3 项委派 cgroup v2 / 用户命名空间通过 |
| 发布包 1,024 决策 / 15 次冷恢复 / 16 份答复冷读回 | 普通宿主配方通过。受限 Python 在第 1 阶段停止 | 受限配方全部通过 |

与正常套件分开执行的附加用例、辅助子进程和复跑均不重复计数。

Windows 首轮另外两个隐藏命令进程树时序用例单跑通过。Ubuntu 的双宿主纠正旅程和陈旧首页项目记忆用例首轮失败、单跑通过。Ubuntu 的 JS 夹具在默认审查 PATH 中找不到 Node，显式选用本机 v22.22.1 后通过。这些结果与两端共同的 10 条稳定红项分别记录。19 项 billing 回归本地已执行，当前 Actions 的 Python 矩阵只登记另外三个目录。[工作流 Python 矩阵](../../.github/workflows/ci.yml#L32)

| 模块 | 本轮验证的主要边界 | 当前证据 |
|---|---|---|
| `agent-contracts`、`agent-platform-protocol`、`agent-conformance` | 契约、解析、生产依赖方向、工具与 Context 边界 | 两端分别通过 312、69、35 项 |
| `agent-core`、`agent-storage`、`agent-workspace` | 审批、effect 唯一提交、WAL、文件与恢复 | `agent-core` 两端各 194 项通过。组合层另通过准备后崩溃、应用后确认前崩溃、检查点撕裂、提交屏障前崩溃四项真实子进程测试。[崩溃恢复](../../crates/agent-compose/tests/crash_resume.rs) |
| `agent-process`、`agent-capability-process`、`tool-runtime` | 进程组、Job、能力适配、验证、暂存卷配额和回收 | 两端正常套件及六项额外原生配额/崩溃检查均通过。Windows 计费夹具的解释器有单独启动阻碍。 |
| `context-simple`、`context-baselines`、`context-contextcore`、`agent-context-service` | 冷页、GC、保留根、查回、跨进程窗口归因 | Dynamic 常规用例 Windows 547、Ubuntu 549 项通过。进程与直接引擎的路径级旧接口存在上述差异。 |
| `agent-runtime`、`agent-compose` | 唯一编排、证据装箱、回执、冷开同一 Task | 大部分旅程通过，必需正文、混合失败投影和跨回合 KV 证据仍需收口。 |
| `provider-openai` | 重试、取消、逐次用量、缓存字段 | 两端各 249 项通过、3 项忽略。上轮真实 CSV 两对都交付，基线 12 次、新版 14 次。该样本未观察到普遍降本。[此前的真实账本](BILLING_SCOPED_CONVERGENCE_20261125.md) |
| `agent-replay`、`agent-eval` | 重演、度量、裁判与基准 | 回放库两端各 63 项通过，新增零 ACK 原生日志揭示了现有断言之外的误归因。评测器的正文保留用例仍红。 |
| `agent-host`、`agent-tui`、.NET 客户端与桌面 | Named Pipe / Unix socket、命名会话、输入纠正、发布与可控制接口 | 主链路和 .NET 实际宿主测试有实证。时序失败、展示契约差异及受限 Python 长程限制见上。并行桌面增量在截止快照的两端复验，SDK 测试各 146 项通过、1 项跳过，桌面无界面自检各 68 项通过。 |

## 修复顺序与验收标准

1. **恢复干净检出的门禁。** 给普通回归提供仓库自有的最小输入，让显式付费任务在运行时读取自己的外部材料。修复 Windows 测试的临时父目录与路径身份比较，核对测试线程栈，并将 billing 夹具加入双端矩阵。退出标准为同一精确提交的两端 strict Clippy 与三个 Rust 测试作业实际运行。
2. **优先处理会改变模型或审计人员判断的问题。** 窄预算场景同时核对最终正文、版本、区间、预算和 ACK。验收范围的回归把 `1 次必需失败 + 6 次探索失败` 的两种顺序纳入真实发包。回放增加现代零 ACK 的正反样本。对其余稳定红项逐条厘清真实行为与断言，再更新契约。
3. **打通 Windows 的受限交付旅程。** 以隔离内的解释器版本探针和同组成功的系统程序作对照，定位访问拒绝，随后用受限配方重跑 16 阶段。真实模型质量与供应商费用继续按实际路由、任务和版本独立验收。

### 复核入口

```text
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo test --locked --offline --workspace --no-fail-fast -j 2 -- --test-threads 2
cargo test --locked --offline -p agent-runtime --test final_pack_body_coverage -- --test-threads 1
cargo test --locked --offline -p agent-compose --test kv_production_sequence production_trajectory_of_one_task_over_the_local_capture_server -- --exact
cargo run --locked --offline -p agent-replay -- docs/reviews/core-verification-audit-20261125/zero-ack.ndjson
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
```

完整测试命令、原生事件和复跑日志分别保存在 Windows 的 `C:\Users\Ye_Luo\.cache\context-agent-core-audit-cqwaisfg` 与 Ubuntu WSL 的 `/home/ye_luo/.cache/context-agent-core-audit-cqwaisfg`。仓库内的机器回执保留每个 crate 的计数、每个红项的名字和断言位置、隔离复跑结论、附加运行条件以及包级验收。
