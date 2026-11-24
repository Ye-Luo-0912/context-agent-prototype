# TB236 全仓库审查与回归

## 范围与方法

审查基于 `codex/tb194-bounded-continuation`、HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027` 和当时的共享工作树。以 Cargo 成员、.NET 项目和两个 GitHub 工作流为入口，盘点约 819 个活跃源码、测试、脚本和工作流文件，约 50 万行。该数量是文件清单与机械读盘统计。人工审查沿下表的生产入口、直接调用者、契约和相关测试展开。冻结评测、归档、生成目录和本机凭据未纳入源码审查。

| 模块 | 本轮源码核对范围 | 验证入口 |
| --- | --- | --- |
| Runtime、Core、存储、工作区 | 通读本轮所改恢复/宿主入口和预算相关回归，沿调用链抽查取消、Core 未知副作用、会话状态隔离、权威日志和工作区句柄 | Runtime/Host/TUI 测试、Core/Storage/Workspace 测试 |
| Context 和进程边界 | 抽查动态 Context 的冷根与回收接线、baseline 替换、ContextCore 客户端、服务启动及帧边界，核对进程沙箱与 MCP 适配入口 | 各 Context、Process、Capability Process 测试、服务端进程测试 |
| 工具、模型和缓存 | 抽查工具描述、选面与 Core 外部授权，阅读模型传输构造、HTTP 发送、缓存布局夹具、离线模型消息选择 | Provider、Compose、Tool Runtime、Conformance 测试和本机 HTTP 夹具 |
| Rust/.NET 公共协议和客户端 | 阅读制品分页、命名会话恢复、.NET 连接和恢复接线，抽查桌面宿主发现、权限与事件投影 | Rust 公共协议、TUI、Host、.NET 协议与桌面联调 |
| 评测、Replay、脚本和 CI | 抽查 Eval/Replay 入口、平台夹具发现、Python 转发准入与关闭、Harbor 启动及 CI 的 Windows/Linux 分片 | Eval/Replay 测试、三套 Python 回归、分片和文档检查 |

## 修复与发现

1. **自主预算可经普通恢复入口丢失。** 修改前，带有自主预算的检查点可在未配置自主策略的 Runtime 成功恢复。Windows 本机 demo 也复现了共享命名会话被普通 IPC 宿主接纳并开放监听。Runtime 在恢复准备阶段验证预算策略，Host 在共享和隔离命名入口统一提前拒绝。新增回归通过同一公开恢复接口验证。
2. **冷恢复仍需要可证明的预算接管。** TB235 测到原 Task、已用预算、PNG 和 steering 受理。TB236 进一步断言后续回合发出 `autonomous_execution_stopped / budget_recovery_required`。冷启动能够恢复这些持久信息和指令，缺少进程内预算所有权时会在模型发送前停止。后续须对账每次尝试、未知用量与剩余额度，并验证重复恢复无法刷新预算。
3. **旧工作区 Host 锁可被同进程重复获取，陈旧锁也有接管竞争。** `SingleInstance` 持有稳定文件上的 OS 排他锁，退出时清空提示 PID 并保留文件。回归覆盖同进程第二次获取被拒绝和释放后重开。
4. **供应商传输存在请求层之外的重发路径。** 生产 OpenAI HTTP 客户端关闭自动重定向和底层自动重试，系统代理与受控请求重试仍可工作。本地 307 夹具断言 POST 只到达一次。两组缓存夹具明确选择其需要验证的布局，普通默认布局和供应商能力协商照常走生产路径。该项验证的是发送和缓存路由的正确性。
5. **极端偏移可使制品窗口越界。** Rust 的 `offset + decoded_len` 可触发溢出。C# 在未检查运算下会回绕，某些伪造续页可通过原范围检查。两端先用文件剩余长度校验再计算窗口末端，回归覆盖 `u64::MAX` / `ulong.MaxValue`。.NET 将 JSON `null` 正文归为同一个类型化协议错误。
6. **Context Service 对无效命令行输入会 panic。** 缺少引擎名称、非法帧上限和非法冷分页参数改为返回用法错误，退出码为 2，协议 stdout 保持空。进程测试直接验证 CLI。
7. **离线 demo 和审批联调随本机配置失真。** demo 在新布局会把命名的 Runtime 状态数据当用户输入，因此漏发预期的 `fs.list`。现在按已定义的消息名称排除 Runtime 数据，保持提示角色语义。桌面联调检查实际工具事件与工具行。手动审批回归明确注入审批模式，按命令数的增减验证生命周期。本机保存的权限模式曾使首轮测试写入 5 条夹具审批记录，已按请求、目标和时间清除这些记录，保留原有 15 条记录。
8. **基准转发的最小间隔可能被前置等待压缩。** Windows 全套首轮在设置 80 ms 时观测到不足 60 ms。转发间隔改在发送阶段保留，收到响应头时校正随后发送的时间基准。故障注入延长首次持久准入，验证后续发包仍有间隔。发送阶段等待不占用账本锁。
9. **测试夹具依赖环境假设。** Eval 从运行二进制的构建 profile 旁找到 `mock_host`，继续接受显式路径及仓库默认目录。Unix Socket 的互斥回归覆盖当前所有权拒绝路径并继续确认既有宿主可用。.NET 单次失败连接测试注入连接拒绝，消除端口 1 必须立刻被拒绝的假设。指标采集测试等待第一次样本，避免用固定睡眠推断后台线程已经执行。

## 验证记录

```text
cargo build --locked --offline -j 2 -p agent-process --bin mock_host
cargo test --locked --offline --workspace --no-fail-fast -j 2 -- --test-threads 2
cargo test --locked --offline --workspace --doc --no-fail-fast -j 2
cargo test --locked --offline --no-fail-fast -j 2 -p agent-compose -p agent-context-service -p agent-platform-protocol -p agent-tui --lib --test service --test operator_session -- --test-threads 2
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -j 2 -- -D warnings
python -B -m unittest discover -s scripts/tests
python -B -m unittest discover -s scripts/package_endurance_v3/tests
python -B -m unittest discover -s scripts/package_endurance_v4/tests
python -B -m unittest discover -s scripts/tests -p test_terminal_bench_relay.py
python -B scripts/doc_consistency.py
python -B scripts/ci_shard_consistency.py
dotnet build apps/Agent.Desktop/Agent.Desktop.csproj
dotnet test clients/dotnet/Agent.Client.Tests/Agent.Client.Tests.csproj --filter Category!=PaidProvider
dotnet build clients/dotnet/InteropSmoke/InteropSmoke.csproj
```

- Windows 和 Ubuntu WSL 的 Rust 构建缓存各自独立，均显式预构建跨 crate 的 `mock_host`。Windows 首轮记录到缓存布局、Eval 夹具以及网关会话测试失败。Ubuntu WSL 首轮记录到缓存布局、Eval 夹具、Node 未安装、Unix Socket 拒绝断言及自主预算绕行。随后两平台的预算、缓存、Host 和模型传输定向批次分别通过 1107 和 1116 项。Windows 的 165 项协议、Context Service、Compose 与会话定向复测通过，包含首轮超时的网关会话用例。
- Windows 全工作区的 139 个单元、二进制与集成目标通过 4120 项，跳过 20 项。复用同一构建缓存时，同批 9 个 Rust 文档目标出现 `E0463`。独立重跑后 18 个文档目标全部通过，共运行 3 个文档示例。Ubuntu WSL 的 139 个单元、二进制与集成目标通过 4153 项，跳过 20 项，18 个文档目标和 3 个文档示例通过，全工作区命令退出 0。两平台均通过工作区 `--all-targets` 严格 Clippy，格式检查通过。
- Windows 三套最终 Python 回归分别运行 593 项（跳过 22 项）、40 项和 31 项。Ubuntu WSL 三套首轮回归通过，最终 Relay 模块复验 40 项通过。Windows 同样通过 40 项 Relay 模块复验。193 个活跃 Python 源码、4 个 PowerShell 脚本和 6 个 Shell 脚本通过语法解析。CI 分片覆盖 Cargo 20 个成员，文档一致性检查通过。
- Windows 和 Ubuntu WSL 使用已核对 SHA512 的仓库锁定 SDK 10.0.301。桌面构建通过，客户端各 143 项非付费测试通过，显式使用本地真实 `agent-host`。.NET 项目的还原与编译产物使用独立目录。 [Microsoft .NET 10 下载档案](https://dotnet.microsoft.com/en-us/download/dotnet/10.0)
- 独立的 `InteropSmoke` 在两端构建通过。该入口使用 Windows 命名管道，实际运行覆盖快照、提交、同一请求 ID 幂等返回和取消。Windows demo 有两次取消返回 `work.recovery_required`，另有 33 次返回 `NoActiveTurn`。切换到本机 HTTP 夹具后收到一次 `Cancelled`，持久日志确认 `turn_cancelled`，这次取消发生在夹具收到请求前。另一批 24 次本机夹具复测均返回 `Cancelled`。偶发围栏的具体清理阶段仍待复现。
- 两端的 debug `agent-tui` 在无模型配置时于工作区写入前拒绝，demo 的 `--doctor` 通过。

## 仍需处理

| 顺序 | 问题 | 已掌握的证据 |
| --- | --- | --- |
| 1 | 自主预算跨进程接管，以及审批、验证和待处理外部调用恢复后能否继续 | 本轮冷重启行为已验证。下一轮应对未发、已发用量已知、已发用量未知分别建立可重建记录，再做崩溃位置矩阵 |
| 2 | Windows 普通 IPC 的取消偶发恢复围栏 | 独立互通程序有两次实际失败，后续有空闲回合和活动回合成功。还需将失败绑定到具体清理阶段，保留已有的未知结果围栏 |
| 3 | 大型项目隔离入口的明确源码范围与最终交付 | TB235 在范围有限的夹具上完成会话隔离与重开。仓库自身超出默认快照数量上限，仍需可复现输入范围、封存基线的可审查差异和独立验收 |
| 4 | Windows UNC 工作区的规范路径 | 静态发现 `agent-workspace::normalize_canonical` 简单剥离 verbatim 前缀，可能将 verbatim UNC 路径变成相对路径。需验证共享目录的根句柄约束与跨客户端工作区标识 |
| 5 | 评测 Relay 关闭时尚未发送的尝试 | 静态发现关闭等待与发送前节流使用各自的锁，尚未发送的已准入记录可能和关闭超时交错。需用本机夹具区分未发送、发送中和用量未知后再调整终态 |
| 6 | 缓存冷恢复和供应商实际收益 | 检查点保存缓存预算账本，恢复后显式写入暂停，进程内的前缀候选会失效。跨进程对账需能确认可再写的额度。真实收益需用等量任务比较最终请求复用、供应商报告的命中 token 和账单，并核对任务质量 |
| 7 | 检索质量和原生 Web/图片供应商接入 | 本轮验证了本机请求结构、路由、授权和制品等链路。Web/图片仍按 Runtime 能力与 Core 授权接线，由供应商适配层翻译协议。真实搜索覆盖、引用质量、Magpie 视觉与生成端点需要分别验收 |

全量测试覆盖未跳过的本地目标。供应商配额、真实搜索与图片质量、供应商缓存账单、远端 CI 和发布工件是独立证据。本轮真实供应商请求为零。
