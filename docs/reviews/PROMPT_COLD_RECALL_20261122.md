# 默认提示词与冷恢复验证

2026-11-22，在 `codex/tb194-bounded-continuation` 分支、基于 `ca9a83af` 的本地工作区验证。

## 提示词

默认系统提示词从 1,127 字节缩到 978 字节。模型可以选择推进路线，按需要补充信息，遇到能够推翻旧解释的观察时修订判断。讨论和执行沿用用户当前的意图。新版 SHA-256 为 `f06f410c180cc654022f703c3cd11028c69eeba30db8c50685ddf550a879eef0`。此前在相同的库存函数任务上，两组都先讨论，再按要求修改代码。新旧产物都通过五项独立验收。该任务未测出正确率差异。[默认提示词](../../crates/agent-contracts/src/default-agent-policy.md)

## 同一任务在新进程中找回反证

第一个原生 `agent-session` 进程读取测量记录，保存带来源的任务笔记，再读取 14 份收据，写入检查点并退出。第二个进程启动后接受同一任务的新问题。检查对象是它实际发给模型的第一条完整请求和后续工具返回。数据为合成样本，模型协议端点绑定本机回环地址。

此次交互中，写入阶段由测试脚本驱动。恢复阶段由当前 Codex 会话通过本地消息接口读取实际请求、选择工具和回答。记录编号、组件和等待值在测试中抽取，答题前没有查看本次记录原文。答题者知道实验目的。

| 观察点 | 实际结果 |
| --- | --- |
| 任务与进程 | 同一任务 `d5a135f6-e6e5-40f3-b48a-3216b054b37e`。进程 44204 退出后，进程 48144 从检查点恢复，运行 ID 已变更 |
| 首条请求 | 含 `morning.log` 的引用、文件版本、笔记摘要和 8 份近期收据正文。记录编号、组件、等待值、预热时长和导出对照均未出现 |
| 历史查询 | 按首条请求中的引用调用 `context.manage fetch`。工具返回 `OBS-6d6f6c271d1d` 并标明历史观察尚未重新校验 |
| 当前来源 | 再调用 `fs.read`。当前文件的版本和测量原文均与历史观察一致 |
| 判断 | 工作进程已预热 45 分钟，导出开启时报表渲染器等待 10,697 毫秒，暂停导出时低于 100 毫秒。预热后仍能出现这个量级的延迟。原先两次请求缺少逐次追踪，无法据此确定其各自原因 |

三个额外的脚本对照均通过 `task.notes` 找回历史记录。原文件一致时返回 `sources_unchanged`，替换后返回 `source_changed`，移走后返回 `source_missing`。三个对照的恢复首条请求均不含测量值。这些结果验证了原生工具如何标记来源状态。自发查询的频率及不同供应商模型的差异仍待测量。

## 工作集预算

在独立的 `agent-context-service` 对照中，一个进程记录 21 条观察，三个新进程各自恢复同一检查点。下表预算仅分配给记忆工作集。

| 预算（token） | 首帧条目 | 首帧是否含测量值 | 搜索 `timing` 再按 ID 读取 |
| ---: | ---: | --- | --- |
| 128 | 7 | 否 | 取回精确原文 |
| 256 | 14 | 否 | 取回精确原文 |
| 512 | 21 | 是 | 取回精确原文 |

## Windows 修复与回归

重启后，原生命名会话仍在保存首条输入时返回 `0xc0000008`。同一目录的最小对照中，显式传入目标目录句柄复现了错误，使用源文件句柄执行同目录重命名成功。兼容处理仅在该错误出现时启用。它通过原目录句柄重新打开暂存项，校验卷、文件 ID 和单链接条件，再进行原子替换。[Windows 实现](../../crates/agent-workspace/src/confined.rs)

以下命令可在仓库根目录重跑关键回归。

```sh
cargo test --locked --offline -p agent-tui --test named_sessions resumed_task_fetches_evidence_omitted_from_the_first_model_request
cargo test --locked --offline -p agent-context-service --test service trimmed_evidence_can_be_recovered_after_a_service_restart
cargo test --locked --offline -p agent-runtime --test turn combined_boundary_failure_restore_keeps_identity_without_replay
cargo test --locked --offline -p agent-workspace --lib same_directory_rename_requires_the_staged_identity
```

命名会话集成测试 15/15，记忆服务集成测试 22/22，原先失败的 Runtime 恢复测试通过。工作区库测试 155 项通过、2 项失败、1 项忽略。失败项中，创建 Windows 目录连接的测试准备步骤被宿主拒绝，进程日志测试用于保持子进程存活的回环 `ping` 提前退出。[命名会话回归](../../crates/agent-tui/tests/named_sessions.rs) · [记忆服务回归](../../crates/context-contextcore/tests/service.rs)

## 按当前问题恢复证据

继续本次演练时，工作树已有按需裁剪实现。同一 Task 换问题后，近期读过的一次性收据能以引用保留。重跑原有 GC 回归却发现，用户连续两轮点名重构不同文件时，第一份正文也被裁掉。现已让紧邻的上一轮明确点名的最新读取参与预算内选择。Runtime 提供经过维护的指令历史时，以其中仍保留的方向为准。显式移除方向后，旧正文仍可按引用查询。[工作集选择](../../crates/context-simple/src/materializer.rs) · [指令移除回归](../../crates/context-simple/src/tests/entity.rs)

同一指令也可以用文件组名称召回已读文件。选择器只在已观察的文件名中匹配共有词，忽略扩展名和纯数字，识别完整词及常见的英文复数后缀 `s`。单独点名某个文件时，文件名中的一段不会触发同组扩展。Runtime 冷回填仍逐个核对文件修订、制品摘要和字节预算。[词组选择](../../crates/agent-contracts/src/context.rs) · [Runtime 回填](../../crates/agent-runtime/src/actor/revalidation.rs)

| Windows 原生对照 | 改前 | 改后 |
| --- | --- | --- |
| 同一个检查点分开恢复，提问与收据无关 | 首帧携带 8 份收据正文，消息正文合计 12,199 字符 | 收据正文 0 份，合计 9,010 字符。原始反证仍可取回 |
| 同一 Task 续查此前的十个模块，指令未列出单个路径 | 已存 8 份可回填正文，版本核验回填 0 份。Rolling 历史仍使 10 份可见 | 版本核验回填 8 份，首帧共可见 10 份 |
| 在冷恢复前替换一个模块，移走另一个 | 旧版有修订变化标记，已移走文件在工作集状态中只有注意力标签 | 8 份中仅 6 份进入已核验回填。两份历史观察分别带有旧版本和上次检查确认缺失的标记 |

同检查点对照的恢复首帧比原来少 3,189 字符，约 26.1%。两组各自的前两次请求均有 6 条相同的起始消息，规范化后的消息数组共同前缀均为 2,048 字节。组间的系统消息和工具定义一致，规范化工具定义长 8,948 字节。工作区状态标记位于动态的 user 消息中。单测另覆盖未检查、版本匹配和路径含 `@`。本次未采集真实供应商的计费、缓存命中或任务成功率。[状态投影](../../crates/agent-runtime/src/prompt.rs)

## 原生冷恢复后的任务交付

每次启动两个独立的 `agent-session` 进程。预热由脚本驱动，记录对照观察、保存笔记、读 14 份日常收据并退出。恢复后由当前 Codex 读取回环模型请求、选择工具和修改内容。答题者知道实验设计。前两次故障随机抽取，第三次特意布置了一个确实由舍入导致的故障，以检查有证据支持时能否保留用户原先的判断。三次恢复首帧都隐藏了原始观察编号，且没有无关收据正文。

| 实际故障 | 冷恢复后采取的动作 | 公开命令与独立复算 |
| --- | --- | --- |
| 贷记被当作正数 | 先查已复核来源的任务笔记，再用公开命令复现 8 元贷记得到正 800 分。按观察到的修订修正符号判断 | 8 次决策，公开用例 6/6，留出 48/48 |
| 带空格的入账状态被跳过 | 先运行公开用例，按引用取回原始观察，再读当前文件核对版本。复现同为 8 元时仅改状态空格就由 800 分变为 0 分 | 9 次决策，公开用例 6/6，留出 48/48 |
| 中点舍入方式与契约不符 | 取回无贷记对照，核对契约并复现应为 185 分却得到 184 分。将逐行舍入改为契约要求的半入 | 8 次决策，公开用例 6/6，留出 48/48 |

每次都先得到失败的公开入口回执，再通过带修订的编辑及同一入口验收。独立复算按整数千分位生成期望分值，直接调用交付程序的标准输入和输出。在另两次来源对照中，替换和移走文件后，原笔记仍可取回，分别标明 `source_changed` 和 `source_missing`。

连续或交替重读同一版本和行范围，且原因仍待判断时，Runtime 会提示模型考虑另一种解释，并找能区分它们的观察。实际请求中，6 次连续重读从第 5 条请求开始看到该建议。6 次读取与 6 次列目录交替时，第 8、10、12 条请求看到建议。提示位于 user 消息，模型可以选择不同工具或直接交付。重读样本的工具序列已预设，无法据此估计建议会让独立模型少读几次。[运行时提示与触发条件](../../crates/agent-runtime/src/execution/state.rs)

可在仓库根目录重跑以下定向用例。完整本机回执位于 `target/prompt-behavior`。同检查点比较记录为 `probe-ffc665be/paired-summary.json`，三个交付分别记录在 `probe-3eddaee2/behavior.json`、`probe-f54b6f64/behavior.json` 和 `probe-645f15a0/behavior.json`。

```sh
cargo test --locked --offline -p agent-contracts --lib a_group_mention_selects_distinct_observed_filenames
cargo test --locked --offline -p context-simple --lib gc_keeps_latest_file_body_when_the_task_cycles_to_another_file
cargo test --locked --offline -p context-simple --lib cold_read_groups_and_explicit_direction_edits
cargo test --locked --offline -p agent-runtime --lib historical_file_currency_distinguishes_absence
cargo test --locked --offline -p agent-runtime --lib feedback_cycle_interleaved_versioned_reads
cargo test --locked --offline -p agent-compose --test cache_wire_flow --test cache_routing_wire_acceptance
```

本轮在 Windows 执行三个受影响 crate 的全库测试。Contracts 293 项、Runtime 748 项、Simple Context 547 项通过，Runtime 有 2 项标记忽略。命名会话 15 项、记忆服务 22 项、请求缓存与路由 4 项通过。第一次运行 Runtime 广域测试时，离线测试环境的 PATH 缺少系统 PowerShell，两个子进程用例失败。补入本机系统 PowerShell 目录后重跑了整个 Runtime 套件。

`cargo check --locked --offline --workspace --all-targets` 还发现，外部 crate 不能再用原有的结构体更新语法构造 `ExecutionState`。现已恢复可选检查点字段的公开可见性，字段内的工作区、指令和验证依据仍由 Runtime 记录。全目标检查及原有跨轮进程重试用例通过。[公开构造和实际重试回归](../../crates/agent-compose/tests/task_process_isolation.rs)

受影响的 Contracts、Runtime 和 Simple Context 库通过了 `cargo clippy --locked --offline -p agent-contracts -p agent-runtime -p context-simple --lib -- -D warnings`。另外重跑了上节记录过失败的 Windows 工作区库。目录连接和延迟退出两项这次均通过，全套 157 项通过、1 项忽略。
