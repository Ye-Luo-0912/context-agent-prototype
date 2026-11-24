# TB242 活跃仓库全量审查与执行者试跑

2026-11-13。工作树分支 `codex/tb194-bounded-continuation`，基线 HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。审查对象为启动时的共享工作树和本轮修复，起始 `git status --short` 有 1,139 项。分支和 HEAD 用于定位基线，发布包的 `SOURCE.txt` 另外标明工作树是否有改动。

## 范围和证据

从 Cargo 工作区、.NET 项目、当前脚本和两个 CI 工作流建立清单。机械读取覆盖 **906 个文件、511,326 行、20,522,828 字节**，读取错误 0。记录包含活跃 Rust、C#、XAML、项目清单、Python、PowerShell、Bash 和构建配置。人工阅读聚焦生产入口、直接调用方、权限和恢复路径、测试配方及可运行的验证目标。逐文件清单记录在本机证据目录 `C:\Users\Ye_Luo\.cache\codex-tb242-audit\active-source-files.txt`，汇总为 `source-inventory.json`。逐行语义审查覆盖下列关键路径。归档与冻结实验结果保留原口径。

| 活跃范围 | 人工阅读与审查重点 |
| --- | --- |
| `agent-contracts`、`agent-platform-protocol`、`agent-conformance` | 工具 Schema 限定、稳定任务和操作标识、公共 IPC 边界及实际生产依赖图。 |
| `agent-core`、`agent-runtime`、`agent-storage` | 审批、effect、WAL 和恢复围栏，任务结束与检查点提交，自主派发回执及预算原子落盘。 |
| `context-simple`、`context-baselines`、`context-contextcore`、`agent-context-service` | 装包、证据保护根、搜索覆盖和冷读，压缩与删除时机，替换引擎启动和请求超时。 |
| `agent-workspace`、`tool-runtime`、`agent-process`、`agent-capability-process` | 路径和隔离、修订绑定的读取与补丁、配方与验证、子进程归属、能力启动与未确认清理。 |
| `provider-openai`、`agent-compose` | 最终 wire、传输恢复、供应商缓存路由、Web 出站约束、读图及生图的宿主接线。 |
| `agent-host`、`agent-tui`、四个 .NET 项目 | 命名会话、离线交付、JSONL/IPC 有界传输、桌面 Host 定位和真实 Host 联调。 |
| `agent-replay`、`agent-eval`、脚本、工作流 | 证据回放、试验任务和判定边界、代理派发与账本、干净构建及制品检查。 |

## 复现与修复

| 发现 | 复现与交付 |
| --- | --- |
| P1 自主预算违反生产依赖边界 | Windows 和 Ubuntu 的全工作区基线均在 `production_dependencies_preserve_the_agent_os_boundary` 失败。通过 Compose 注入原有同步发布函数，Runtime 继续负责预算阶段与记录。缺少持久发布能力时拒绝启用。保留文件写穿、目录同步和未知用量恢复围栏。[Runtime 服务](../../crates/agent-runtime/src/services.rs)、[预算存储](../../crates/agent-runtime/src/autonomous_budget_store.rs)、[Compose](../../crates/agent-compose/src/lib.rs) |
| P1 干净的发布包缺少日常使用入口 | 用空 target 的构建夹具重现只有 TUI 和 Host 两个二进制。发布脚本现在在同一次锁定构建中明确构建并打包 `agent-tui`、`agent-session`、`agent-host`、`agent-context-service`。暂存区先完成清单与校验和，再发布完整目录。现有包可留作回退，构建失败可继续使用原包。实际 Windows PowerShell 还暴露了本机缺少 `Get-FileHash` 的问题，校验改用 SDK 无关的系统 SHA-256。Host 的 `--help` 可离线调用，桌面启动器能定位发布目录内的同包 Host。[Bash](../../scripts/dist.sh)、[PowerShell](../../scripts/dist.ps1)、[CI](../../.github/workflows/package.yml)、[启动器](../../apps/Agent.Desktop/Infrastructure/AgentHostLauncher.cs) |
| P1 基准代理关闭后仍发送排队请求 | 本机上游夹具原先收到两次请求，第二次发生在 `close()` 返回之后。现在停止接收和关闭派发门共用同一把锁，关闭时唤醒限速等待。复测上游仅收到第一次请求，排队方收到 `429 closed`。账本记录 `closed_before_dispatch` 并保留一笔预留，关闭后的账本校验通过。[Relay](../../scripts/terminal_bench_pilot/credential_relay.py)、[回归](../../scripts/tests/test_terminal_bench_relay.py) |
| P2 Windows 共享路径被变成相对路径 | 提取旧函数实跑时，`\\?\UNC\server\share\project` 被剥成 `UNC\server\share\project`，`is_absolute()` 为 false。现在按 Windows 路径前缀分类并保留原 UTF-16 数据。普通 UNC、盘符和其他设备路径由 Windows 回归覆盖，实际 SMB 服务访问待验。[路径规范化](../../crates/agent-workspace/src/lib.rs) |
| P2 普通修订补丁多一次模型回合 | 现有解析器接受缺省的 `replace`，对外 Schema 强制要求 `op`，基线收到类型化 `argument_schema_repair` 后又调用一次模型。修复后的受限 Schema 允许缺省 `op` 并保留文字说明。首次实现加入了受限 Schema 不接受的 `default` 关键字，实际包试跑在发出模型请求前拒绝了工具。已删掉该关键字并在测试中直接编译生产 Schema、验证缺省参数。修订、唯一锚点和写入审批继续由原入口检查。[补丁定义和测试](../../crates/tool-runtime/src/tools/patch.rs) |
| P2 Ubuntu 验收夹具依赖调度时机 | 基线 Python 的未观察崩溃用例因很短的时间窗口内未执行目标故障，最终访问空记录失败。现在直接驱动同一个故障边界，断言调用次数、未触发结果和保留义务。[控制器回归](../../scripts/tests/test_package_endurance_v5_controller.py) |
| P2 Windows 本地编码使通用任务裁判报错 | 在默认 GBK 的 Windows 环境，四条活动流程裁判回归读到 UTF-8 输入时报 `UnicodeDecodeError`。JSON 读取显式使用 UTF-8。Windows 禁用 Python UTF-8 模式和 Ubuntu 的 C locale 各复验五条原有用例，裁判计算及已封存的输入字节沿用原定义。[裁判脚本](../../scripts/general_agent_event_flow.py) |
| P2 .NET 联调样例在 Ubuntu 硬用 Windows 管道 | `InteropSmoke` 对真实发布 Host 联调时因 `NamedPipeTransport` 抛平台错误退出。样例改为按平台选择 SDK 已有的本地传输，并沿用 SDK 默认端点。相同的任务提交、重试幂等和取消响应由实际 Host 提供。[联调样例](../../clients/dotnet/InteropSmoke/Program.cs) |

## 执行者试跑

用本地 Chat SSE 夹具驱动真实的 `agent-session`。任务是在隔离副本把 `retry_cap` 从 3 改到 5，用声明的项目配方核对实际返回值和报告内容，然后离线导出、核对结果树、重建并独立运行配方。实际使用了符号导航、修订读取、补丁、验证和 `task.complete`。宿主分别对 `edit.patch`、`verify.run` 作逐次批准。检查原始工作区字节、独立交付树、最终 `TaskCompleted` 事件和验收回执。

基线路径依次是发现能力、载入能力、定位符号、读出修订、接收缺参修复、应用补丁、运行验证、持久完成。首次请求包含 12 个工具定义，载入符号工具后为 13 个。首轮 Runtime 分层估算中，工具定义为 2,348 token，约占已记录层的 63%，历史正文为 0。最后一轮工具定义和回合帧估算分别为 2,463 和 1,006 token，历史正文为 180。这个样本的输入优化首先可以减少重复回合，并保持协议和所需工具的前缀稳定。

| Windows 同目标试跑 | 模型请求 | 请求体字节 |
| --- | ---: | ---: |
| 旧 Schema，模型按类型化反馈补 `op` | 8 | 152,142 |
| 修复后的 Schema，保留搜索和载入步骤 | 7 | 129,060 |
| 从首轮目录直接载入已知的 `code.symbols` | 6 | 110,286 |
| 用现有 `required_tools` 指定 `code.symbols` | 5 | 91,417 |

四条 Windows 路径均达成同样的功能结果、两次审批和离线验收。Ubuntu 的 7、6、5 轮结果分别为 129,072、110,296、91,425 个请求体字节。只设置 `always_loaded_tools: ["code.symbols"]` 的对照将首轮工具数降到四个，下一步缺少 `fs.read`。显式列出整套常驻能力再加入符号工具也完成五轮工作流。项目文档已标明该字段的替换语义和现有的任务要求入口。模型和用量由本机夹具提供。真实模型的独立质量、供应商缓存命中、计费和长任务效果待验证。

## 最值得补齐的执行能力

1. **让模型开局就拿到正确的定位工具和项目约束。** 已知项目可以用现有 `required_tools` 明确任务必备能力。通用入口仍需按可信项目配置和任务线索优先推荐少数只读工具。当前 `code.symbols` 给出词法匹配，实跑仍需用 `fs.read` 获取编辑所需的真实修订。下一步为语言索引提供定义、引用和诊断以及覆盖状态，按工作树修订校验，索引缺失时回退到现有文本和词法搜索。用跨文件任务比较首条有用证据、定位正确率、模型请求数和工具定义字节。[工具表面](../../crates/agent-runtime/src/surface.rs)、[项目设置](../../crates/agent-tui/src/operator_settings.rs)、[代码工具](../../crates/tool-runtime/src/tools/code.rs)
2. **把验证反馈变成下一步可消费的证据。** 当前准确完成依赖操作员事先声明可运行的项目配方。复用 `verify.run` 已有的退出状态、覆盖和制品，将受支持日志中的路径、修订和失败断言投影为有界诊断，按需展开原日志。验收回执已绑定源码树和配方。需要独立判定时，把宿主持有的验收输入、解释器和相关依赖锁纳入回执。用一次失败、修正、再验证的完整回合检查旧回执失效和正确诊断是否留下。[验证](../../crates/tool-runtime/src/tools/verify.rs)、[交付验收](../../crates/agent-tui/src/delivery_acceptance.rs)
3. **让进程权限覆盖文件、网络与资源。** 静态检查确认命名隔离负责源码副本，验收执行使用宿主账户和配置后的子进程环境。普通配方和离线验收主要提供工作目录、进程组或 Job 归属与清理。面向不受信任的项目，需要为这些入口提供可核验的 OS 级文件、网络及资源策略，并报告实际启用的限制和宿主不可用状态。可复用现有进程能力沙箱的接口经验，按平台验证规定的读写根、网络和整组退出。[配方执行](../../crates/tool-runtime/src/tools/verify.rs)、[离线验收执行](../../crates/tool-runtime/src/delivery_check.rs)、[进程资源](../../crates/agent-process/src/command_child.rs)
4. **让中断、待审批和用量待对账可直接处理。** 当前安全边界保留了未知调用预留，并在有限次授权的冷恢复中回到逐次审批。操作员需要看见已知未发送、已提交待结算、用量未知三种独立事实，才能决定同任务的下一步。继续在 Core 持久记录授权消费和 effect 身份，在现有 Runtime 任务和检查点上展示剩余额度、原 deadline、阻塞项与证据。验证在派发前、派发后、审批和清理阶段中断并重开，检查已发请求和有限授权各自只结算一次。[Core 权威](../../crates/agent-core/src/authority.rs)、[自主恢复](../../crates/agent-runtime/src/actor/autonomy.rs)
5. **缓存优化按完成一次任务的成本验收。** 模型开局的协议和工具定义已占据显著输入。优先保持稳定前缀，把随目标、进展和证据版本变化的部分放在动态尾部，减少能用一次短工具结果解决的重复回合。Compose 注入路由，Provider 记录最终 wire。后续在固定路由、固定裁判的冷热交替对照中记录前缀字节、覆盖状态、供应商报告的缓存 token、首 token 延迟、每项任务总用量与完成质量。要按已验证版本和作用域复用，现有必需证据、工具可用性和权限继续各自校验。[缓存路由](../../crates/agent-compose/src/cache_routing.rs)、[模型装包](../../crates/agent-runtime/src/prompt.rs)
6. **让 Web、图片和交付在目标环境可验证。** Web 搜索、网页和图片作为原生工具，由 `tool-runtime` 声明契约，Compose 注入网络与图片适配，Core 核对权限和副作用，Context 接收观察及制品引用。面向操作者的就绪检查可显示当前路由支持的搜索、视觉和生成能力，以及超时、配额和未配置状态。真实 Web/Magpie/图片生成的端到端验收和跨主机交付仍需在相应环境取得证据。[原生适配](../../crates/agent-compose/src/native_services/mod.rs)、[配置和权限](../AGENT_RUNTIME_SESSION.md)
7. **把项目和会话搜索接到宿主的项目目录。** 目前命名会话按工作区定位，离线查询按页匹配名称、任务目标和保留的指令。跨项目继续工作时，需要一个由宿主维护的项目目录，以及可按任务、会话和回合筛选的版本化索引。返回命中所在范围和不可读页，便于模型确认是资料尚未读到还是该范围确实没有结果。[命名会话查询](../../crates/agent-compose/src/sessions.rs)、[使用说明](../AGENT_RUNTIME_SESSION.md)

首个产品切片选一个有依赖调用、失败测试和冷续跑的真实项目任务。固定目标、权限、模型配置和验收，记录定位、正确修复、原任务完成与可复核交付四个结果，同时对比模型请求次数、上下文准备时间、实际审批数和请求体。这样能定位时间消耗具体发生在导航、审批、恢复还是生成。

本机基线的 Rust 测试二进制报告耗时合计约 22 分钟每平台，耗时集中在长回合、Context 长程、工具和评估目标。项目配方应能提供快速的局部验证和明确的覆盖信息，便于执行者在一轮修改后得到定位反馈。合入仍使用既有全量检查。

## 本机验证

Ubuntu 启动到根目录仍报 `Wsl/Service/E_UNEXPECTED`。按本会话已有授权终止并重启 Ubuntu，`/bin/true` 重新成功。Windows 验证期间持续执行。

日志与夹具在 `C:\Users\Ye_Luo\.cache\codex-tb242-audit`。Windows 使用本机 Python，Ubuntu 使用 Python 3.12.3 和 Node v24.14.0。两个平台使用 SDK 10.0.301 的现有独立安装。直接调用外部供应商 **0 次**。

| 检查 | Windows | Ubuntu WSL |
| --- | --- | --- |
| Rust 全工作区基线 | 4,134 通过、1 失败、20 忽略，另 3 项 doctest 通过。 | 4,168 通过、1 失败、20 忽略，另 3 项 doctest 通过。 |
| Rust 全工作区最终复验 | 139 个单元、二进制和集成目标，4,136 通过、0 失败、20 忽略。另 3 项 doctest 通过。 | 139 个单元、二进制和集成目标，4,169 通过、0 失败、20 忽略。另 3 项 doctest 通过。 |
| Rust 严格 Clippy | 全工作区及所有目标通过。 | 全工作区及所有目标通过。 |
| Python 主套件 | 595 项，22 项跳过，0 失败。关闭 Python UTF-8 模式覆盖本地编码。 | 595 项，36 项跳过，0 失败。 |
| Python endurance v3 / v4 | 40 / 31 项，0 失败。 | 40 / 31 项，v3 跳过 1 项，0 失败。 |
| .NET 与真实发布 Host | 145 项非付费测试通过。独立 `InteropSmoke` 通过显式命名管道确认同一任务幂等重试。 | 145 项非付费测试通过。独立 `InteropSmoke` 通过显式和默认 Socket 确认同一任务幂等重试。 |
| 发布制品 | 验证 81 项 SHA-256 清单、四个原生入口、桌面发布和包内 Context 服务。 | 验证 81 项 SHA-256 清单、四个原生入口、桌面发布和包内 Context 服务。 |

Rust 基线日志保留为 `rust-windows-baseline.log`、`rust-linux-baseline.log`，最终日志为 `rust-windows-verified.log`、`rust-linux-final.log`，严格静态检查为 `clippy-windows-verified.log`、`clippy-linux-final.log`。Python 最终日志为 `python-windows-complete-scripts-tests.log`、`python-linux-complete-scripts-tests.log`。发布、联调和本机执行原始证据见同目录的 `package-*-verified.log`、`dotnet-test-*-verified.log`、`interop-smoke-*.log` 和 `operator-loop-*/`。原 8 次路径记录在 `operator-loop-uud7sl__/`，5 次配置路径记录在 `operator-loop-zn5c2joo/` 和 `operator-loop-pal1we4n/`。关闭代理的前后记录为 `relay-close-reproduction.json` 和 `relay-close-verified.json`。

`validated-source-digests.txt` 保存本次 19 个实施文件的 SHA-256，用于在共享工作树继续修改后核对本次源码版本。

```text
cargo build --locked --offline -j 2 -p agent-process
cargo test --locked --offline --workspace --no-fail-fast -j 2 -- --test-threads 2
cargo clippy --locked --offline --workspace --all-targets -j 2 -- -D warnings
cargo fmt --all -- --check
python -B -m unittest discover -s scripts/tests
python -X utf8=0 -B -m unittest discover -s scripts/tests
dotnet test clients/dotnet/Agent.Client.Tests/Agent.Client.Tests.csproj --no-restore --filter 'Category!=PaidProvider'
python -B scripts/ci_shard_consistency.py
python -B scripts/doc_consistency.py
```

本机打包和运行验证使用独立 target、包目录、工作区和日志。CI 变更按脚本和本机发布产物验证，远端 workflow 结果待验。
