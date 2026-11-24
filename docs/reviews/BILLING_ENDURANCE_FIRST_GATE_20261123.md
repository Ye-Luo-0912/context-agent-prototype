# 单 Task 计费长跑本地准入

2026-11-23，在基于 `ca9a83af` 的共享工作树执行首个切片。真实原生宿主的 1,024 次本地回环已全部通过。16 个阶段保持同一 Task，15 次冷恢复保留了原截止时间和已用决策账本，最终 32 个来源均通过独立裁判。最后一次答复在原生历史中分页查得一份。[逐阶段证据](billing-endurance-20261123/local-evidence.json)

## 第九次输出超限

先用旧二进制重复九个阶段。每阶段都做实际文件修改，运行当前源码的可信验证，然后由回环返回带已知用量的截断编辑。前八个阶段均发布了答复。第九个阶段的独立配方通过，宿主累计恢复额度触顶，停止在第 44 次请求。修复后以同一夹具运行，跨九个原生进程执行 45 次请求，每阶段都发布答复。截断工具调用均未执行。[第九次的对照](billing-endurance-20261123/local-evidence.json)

输出恢复保留累计计数。同一 Task 出现更新的工作区版本，且已有当前、只读、确切的原生 `verify.run` 通过证据时，才开启新的八次局部恢复窗口。原来的三次连续上限继续生效。在普通读取、同版本复验与仅有未验证写入时沿用已有计数。合并历史检查点时保留已经使用的次数和验证过的工作区版本高水位。恢复窗口只改变受拒模型响应的再生成机会，任务的派发和整体截止时间仍由原有预算准入处理。[恢复窗口实现](../../crates/agent-runtime/src/execution/output_limit.rs)

初版扩展了 Actor 持有的恢复状态，原生 Windows 工作线程在启动首轮时触及栈上限。把恢复状态放到堆上并保留 checkpoint 的 JSON 形状后，原生二进制默认工作线程配置通过九阶段复验和完整长跑。[ExecutionState 的存储](../../crates/agent-runtime/src/execution/state.rs#L240)

## 夹具、工具与验证

`scripts/billing_endurance` 生成可运行的 32 来源计费夹具。第一阶段修复旧 CLI，第二个进程恢复时加入撤回规则和新数据。每阶段完成两个来源。回环提供有确定顺序的决策，原生宿主实际查读 64 个数据文件的行窗口，写入候选代码和配置，调用受保护的真实验证配方，并提交答复。编排复用同一个命名会话和 Task。末段在冷启动后替换一条同路径的观察记录，使用 `context.manage search/fetch` 查回早期证据，再从磁盘读取替换后的当前记录。审计与答复分别引用 OBS-A2P9 和 OBS-FEED-R2。[输入和独立裁判](../../scripts/billing_endurance/fixture.py) · [回环与原生会话驱动](../../scripts/billing_endurance/run.py)

| 检查 | 结果 |
|---|---:|
| 已转发到回环端点的请求 | 1,024 |
| 从发包到原生用量再到持久预算的匹配 | 1,024 |
| 独立 Run ID 和冷恢复次数 | 16、15 |
| 原生验证通过及答复提交 | 16、16 |
| 实际工具结果 | 1,009 |
| 最终独立验收 | 32 个来源、4 项旧 CLI、2 次重放、审计通过 |
| 最大显式检查点字节数 | 3,059,271 |
| 史料分页命中、包含最后的完整覆盖 | 4 页，唯一助手答复序号 1041 |
| 新增供应商请求 | 0 |

实际发包有受控的脚本决策、真实文件与验证副作用、原生提交、持久预算确认和跨进程上下文恢复。统计中的用量由回环报告，供应商经济性和自由模型完成率需要实跑。回环审计保留关联的请求散列以及原生用量和确认记录。最终回合是预算边界的纯文本提交路径，Task 仍可查回。[历史与最终回执](billing-endurance-20261123/local-evidence.json)

## 真实预试

已接入单组最多 128 次的两阶段 Magpie 自动路由入口。真实阶段使用只读隔离验证器，独立判分来自受保护的 `billing.acceptance`。Windows 原路径在暂存时返回错误 5。短路径进入暂存后，整个 Python 安装目录触及单文件快照上限。缩小到解释器及标准库后，隔离中的 Python 进程以 `0xC0000022` 退出。随后在 WSL Ubuntu 用同一源码离线重建宿主，Linux 只读隔离的同题 64 次预检通过，旧 CLI 4 项、首批 2 个来源及两次重放均通过。[隔离预检与真实回执](billing-endurance-20261123/pilot-evidence.json)

128 次上限的真实组在第 13 次请求停止，13 笔均有已知用量。Agent 进行了 10 次文件读取、6 次文件列表和 3 次能力管理。首次写入和独立验证尚未发生，模型连续四次触及输出上限，宿主按原来的连续恢复边界结算。没有提交答复或启动第二阶段。原 Task 和截止时间写入检查点，已用决策为 13/128。这条轨迹暴露了首次验证之前的推进缺口。[原生终态和按笔用量](billing-endurance-20261123/pilot-evidence.json)

总输入 97,060 token，输出 12,653 token。8 份 OpenCode Go 回执合计 allowance 为 0.00551318，另外 5 份 WorkBuddy 回执合计 credit 为 3.99。两路额度分别计量。本地长跑和隔离预检没有供应商用量。真实组独立验收未到达，后续长程比较以这条轨迹为未交付样本。[逐笔额度](billing-endurance-20261123/pilot-evidence.json)

## 验证命令

```text
cargo build --locked --offline -p agent-tui --bin agent-session
python -B scripts/billing_endurance/run.py --binary target/debug/agent-session.exe --out <new-local-directory>
cargo test --locked --offline -p agent-runtime --lib execution::output_limit
cargo test --locked --offline -p agent-runtime --test model_output_limit_recovery
cargo test --locked --offline -p tool-runtime --lib windows_read_confined_recipe_is_shared_by_tool_proof_and_delivery
cargo test --locked --offline -p agent-tui --test named_sessions a_sent_request_with_unknown_usage_stays_fenced_after_repeated_reopens
cargo clippy --locked --offline -p agent-runtime --lib -- -D warnings
cargo check --locked --offline --workspace --all-targets
```

四项恢复计数单测、五项输出恢复集成、Windows 隔离共用路径和未知用量多次重开围栏回归均通过。原生记录在 `target/prompt-behavior/billing-endurance-20261123-171051-182`。
