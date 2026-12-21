# 主线整合与长任务恢复

## 范围和取舍

以当前仓库的 RuntimeActor、Core、任务检查点及验证协议为准。工作在本地 `main` 进行。更新远端主线引用后，核对了 136 个本地分支和 141 个远端分支，排除符号引用。整合前的 `326f960b` 还缺少 43 个本地、43 个远端分支的完整历史。去掉互为祖先的提交后有 12 个独立端点。[分支记录](BRANCHES.json)列出原始分支头、共同祖先和逐个试合并的冲突文件数。

工作方式是用 `git merge-tree` 对每个端点独立计算合并结果，按当前协议选取文件和改动，先接入并验证子研究，再将外置存储、收尾和其他冲突的解决结果写成多父合并提交。原分支历史随父提交保留。表中的旧协议、未采纳的实验和旧验收记录可以从对应提交查阅。它们没有全部进入当前运行路径。审查包括全部分支的祖先关系和文件差异、相关实现与直接调用点，以及下列行为测试。没有逐行重审所有历史提交。

| 端点 | 主线采用的实现 |
| --- | --- |
| `ac29853e`、`7a6ecdf8` | 远端主线 #17 和旧 V5 测试修订。两者试合并所得文件树都与当前主线一致。 |
| `3754d622` | 引入只读研究交接、校验后的冷恢复、Rolling 正文外置、完整检查点枚举与显式回收。保留现行验证回执、累计预算、任务续接、隔离和客户端协议。旧场景验收、工期续签命令、配套桌面接口及专用评测路径保留在分支历史。 |
| `4833e20b` | 在当前验证回执旁按余量提供有来源的近期拒绝，冷恢复只使用同一工作区修订的任务续接事实。不可从历史读取路径推断拒绝目标。沿用当前验证范围和送达检查。 |
| `eade5ae1` | 延用已移植的工作区变化、历史答复定位、记忆维护和供应商适配。保留主线后续的证据检查、请求计量与[任务记忆偏好](../note-attention-20261221/REPORT.md)。冻结的评测及负面结果按原提交查阅。 |
| `2b6f6ca9` | 沿用主线已回移的 P0 答复新鲜度检查，见 `bce6c68a`、`5a4e7c4a`、`b2b21142`、`0a935e88`。不采用旧版按文件猜测的选择逻辑。 |
| `383e7ece`、`6b7a19d5` | 保留主线的历史修订对照和原始证据绑定。两个候选分支各自的 `docs/CURRENT.md` 均记录了质量反例。没有把旧的重写匹配、`condition` 与笔记间引文协议设为默认。 |
| `275447d4` | 沿用更新的无界面失败终态、用量结算和输出预算机制，保留主线的失败处理与工具租约修复。 |
| `e751fa5a`、`483c074b` | 沿用 #14 后的正式交付、缓存计量和打包流程。历史 CI 派发分支把打包流程固定为验证旧提交，不能用作当前打包入口。 |
| `bb9ec468` | 合入可选的 Cursor 云环境配置，工具链版本对齐当前 CI。安装脚本用独立临时文件并保留现有启动器。仅检查 JSON 和 Shell 语法，没有执行联网安装。 |

## 子研究交接

原主线已具备独立的只读研究子任务。恢复同一题目后，即使两个来源均未改变，仍重复发出三次子请求。新增[冷启动集成测试](../../../crates/agent-runtime/tests/read_only_research.rs)在修复前复现四次请求，修复后只需一次父请求。该对照使用脚本模型、实际 Core 日志、检查点序列化和重新启动的 Runtime。

- [研究状态](../../../crates/agent-runtime/src/actor/research.rs)只保留有成功读取、已选入父请求的交接。缓存不授予权限。恢复前核对任务、指令修订和摘要、模式与路径集合。先重新请求授权，再核对来源版本。相同文字的新用户消息仍需独立调查。文件改写或模式改变后重新派工。授权拒绝时不会提供旧建议。错误任务身份的检查点被拒绝。
- [交接内容](../../../crates/agent-runtime/src/research.rs)包含有界建议与观察范围。父请求仍按[当前预算与请求体报价](../../../crates/agent-runtime/src/actor/model.rs)择取完整、精简或省略。子决策达到上限时可交接复核过的读取范围。输出达到上限时，还须有匹配操作且物理尝试已结算的用量。中断后不启动父任务，晚到用量仍计入账本。
- 子研究仍由操作方显式启用。没有新增第二个调度器，也未开放任意子任务写入。已有选项和冷恢复规则见[配置](../../CONFIGURATION.md#read-only-research-child)。

## 冷历史与存储

[Rolling 引擎](../../../crates/context-baselines/src/rolling.rs)将非当前任务的历史写入[不可变正文](../../../crates/agent-workspace/src/context_checkpoint_files.rs)。大于 2 MiB 的历史仍内联。恢复时先读清单，重新聚焦才按任务加载并核对正文。新旧读取路径共用[归属与格式检查](../../../crates/context-baselines/src/rolling/checkpoint.rs)。备份要包含正文目录。无存储的独立引擎仍可产生自包含快照。

[实测记录](ROLLING.json)来自 Windows 调试构建的独立服务进程，采用标准输入输出协议。对同一份 128 任务快照，在任何切换任务或改写前重新捕获。逐条重建 127 个引用，核对长度、摘要和归属后，还原的完整 JSON 与原快照相同。

| 同一状态 | 字节 |
| --- | ---: |
| 内联快照 | 326,146 |
| 外置后的清单 | 27,023 |
| 清单引用的 127 份正文 | 323,380 |
| 清单和被引用正文合计 | 350,403 |

清单缩小 91.71%。这一份快照的总内容增加 7.44%，未含文件系统分配开销。未据此推算跨快照节约率、端到端提速或模型缓存命中。重新聚焦、正文缺失、同长度损坏、旧内联快照恢复均有对照。多次改写的样例单列在 `steady_rewrites`。

回收是操作者显式执行的离线操作。[命名会话](../../../crates/agent-compose/src/sessions.rs)和正文仓库均须持有排他锁。先完整枚举[保留的检查点](../../../crates/agent-runtime/src/checkpoint.rs)，再复核受保护文件摘要。显示列表的 64 条上限不用于回收。[宿主回归](../../../crates/agent-host/tests/host_restore.rs)覆盖至少 67 个清单、跨批次孤立文件、仍有旧版本引用、损坏清单、损坏正文和活跃进程。所有删除只发生在测试创建的临时项目内。

## 写入失败后的回合终态

Ubuntu 定向回归第一次在 `task_note_checkpoint_failure_does_not_report_success_or_dispatch_again` 报错，模型调用次数为三，预期两次。原测试收到 `RecoveryRequired` 就检查计数，单独执行 50 次有 3 次撞见后续请求。[改为检查直到回合终态](../../../crates/agent-runtime/tests/task_note_write_liveness.rs)后，检查点失败和单独调整偏好时的日志刷写失败都可以稳定看到多余的 `ModelStarted`。

[工具结果处理](../../../crates/agent-runtime/src/actor/tools.rs)现在把需要恢复的笔记操作留在原提交路径，给出失败回执，关闭工具作用域并完成输入和批次的失败处理，随后发出不可重试的 `TurnFailed`。一般版本冲突仍可让模型继续核对。修复后 Windows 和 Ubuntu 的七项测试通过。Ubuntu 对同一测试程序用 `--exact task_note_checkpoint_failure_does_not_report_success_or_dispatch_again --nocapture` 运行 50 次无失败，再以 `--test-threads=2 --quiet` 运行整组 12 次无失败。

## 验证记录

Windows 与 WSL2 Ubuntu 使用 `RUST_MIN_STACK=8388608`，Ubuntu 另设 `CARGO_TARGET_DIR=/mnt/d/cargo-target-linux`。最初两个 Compose 维护测试仍使用不存在的占位目录。已改用独立临时目录，实际会话仍使用工作区状态目录。检查范围如下。

| 目标 | Windows | Ubuntu |
| --- | ---: | ---: |
| Contracts 与 Runtime 库 | 323、934 通过，Runtime 2 忽略 | 323、937 通过，Runtime 2 忽略 |
| Rolling 等基线、上下文服务、宿主恢复、命令行 | 30、11、5、8 通过 | 30、11、5、8 通过 |
| Compose 编码和记忆场景 | 31 通过，4 忽略 | 31 通过，5 忽略 |
| Compose 库及三组本地缓存测试 | 87 通过，1 忽略，另 5 通过 | 88 通过，1 忽略，另 5 通过 |
| 工具参数、预算重打包、只读研究、新鲜度、笔记写入 | 3、16、9、6、7 通过 | 3、16、9、6、7 通过 |
| 内置组件、依赖边界 | 5、3 通过 | 5、3 通过 |

主要检查命令如下。没有运行付费模型、托管 CI 或全工作区 Rust 测试。缓存测试使用本机服务，无法证明真实供应商命中率、账单变化或模型自发选择。

```sh
cargo fmt --all -- --check
cargo clippy --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --offline -j 3 -p context-baselines --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-host --test host_restore -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-tui --bin agent-session -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-context-service --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-compose --test coding_revision_completion -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-contracts -p agent-runtime --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p tool-runtime --lib task_notes -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-runtime --test input_budget_repacking --test reply_evidence_freshness --test task_note_write_liveness --test read_only_research -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-conformance --test builtin --test dependency_boundaries -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-compose --lib --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-runtime --test task_note_write_liveness -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-runtime -p agent-compose --lib --test coding_revision_completion -- --test-threads=2 --quiet
python -B -X utf8 scripts/doc_consistency.py
bash -n .cursor/install.sh
git diff --check
```

独立服务对照在仓库根目录运行。下面以 `$BINARY` 表示编译出的 `agent-context-service`，以 `$RUN` 表示新建的空目录。

```sh
cargo build --offline -j 3 -p agent-context-service --bin agent-context-service
python -B -X utf8 scripts/rolling_context_scale.py --binary "$BINARY" --output "$RUN/resident" --tasks 1 32 128 --body-bytes 2048 --samples 3
python -B -X utf8 scripts/rolling_context_scale.py --binary "$BINARY" --output "$RUN/paired" --tasks 1 32 128 --body-bytes 2048 --samples 3 --rewrite-rounds 1 --hot-tasks 3 --legacy-checkpoint "$RUN/resident/rolling-128.json"
```
