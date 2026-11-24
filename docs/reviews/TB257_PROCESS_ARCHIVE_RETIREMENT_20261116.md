# TB257 进程效果归档裁剪与冷启动

2026-11-16。工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。

## 裁剪条件与恢复顺序

- Core 启动时从完整持久 WAL 提供进程类 `CompletedValue` 的原操作身份、effect ID 和 WAL 身份。热操作表淘汰历史终态之前就能取得证明。新完成回执保留进程预留的 effect ID。未知结果和持久性未确认的终态继续占用恢复身份。[Core 证明入口](../../crates/agent-core/src/kernel/mod.rs) [终态与热表](../../crates/agent-core/src/operation.rs)
- 已封存段中的每个效果都必须有精确 Core 完成回执和本地绑定的退出回执。跨段 spawn 与 exit 按依赖一起处理。活跃段、未结算记录、缺少 effect 身份的旧终态及有旧 PID-only 退出的身份链保留原证据。[候选选择](../../crates/agent-workspace/src/process_journal/retirement.rs)
- 先同步并原子发布裁剪清单，再清理与清单摘要一致的旧段。首段缩成一个使旧读取器拒绝恢复的字节，原 inode 继续承担排他锁。冷启动按清单跳过已裁剪段的数据，同时验证剩余段的连续序号和后继身份。清单列出的每个裁剪效果都由同一 Core WAL 再次核对，包括 Core WAL 压缩后的代际。残留旧文件在通过核对后继续清理。[分段跳读和清理](../../crates/agent-workspace/src/process_journal/segments.rs)

## Windows 实测

- 同一份包含 8,192 个精确结算进程效果的夹具，清点进程日志及裁剪清单文件字节，从 9,928,228 降至 829,829 字节，减少 91.6%。旧格式中有绑定退出却缺少 Core effect ID 的独立保护段保留。每组启动五个新进程，计时从打开工作区到 Runtime 启动完成，使用本机正常文件缓存。裁剪前为 3,223、3,045、3,066、3,005、3,023 毫秒，裁剪后为 1,908、1,979、1,996、1,963、2,016 毫秒。中位数从 3,045 降至 1,979 毫秒，减少 35.0%。首次执行裁剪的启动为 3,377 毫秒。
- 换用外部 WAL 身份提交证明时，原清单不被接管。有效 Core WAL 压缩到第二代后，同一份清单仍可接管，新 `process.run` 通过原生链路记录退出并留下包含精确 effect ID 的终态。
- 裁剪清单落盘、首段已缩减、第二段仍在磁盘时，父进程强制终止宿主。正在运行的夹具进程有此前已记录的原身份。重开补齐第二段的清理，受保护的未结算段逐字节一致。两次重开都保留同一操作、effect ID、`Executing` 和 `RecoveryRequired`。夹具进程按旧身份回收。[运行时验收](../../crates/agent-compose/tests/process_journal_rotation/archive_pruning.rs)

## 验证范围

- Windows 相关库目标通过 1,090 项，裁剪、轮换、崩溃恢复、进程隔离和依赖边界通过 14 项集成验收。
- Windows 使用实际 OS 强制终止。Ubuntu WSL 执行 `/bin/true` 仍在有界等待内无响应。Linux 的 Workspace、Core、存储和 Runtime 目标通过交叉检查，Linux 原生 SIGKILL 仍待补验。
- 旧终态缺失精确 effect ID 的段继续保留。裁剪清单有独立大小上限，满时保留更多原段。Core WAL 仍保留原有耐久终态与恢复规则。外部供应商请求为零。

```text
cargo test --locked --offline -j 2 -p agent-compose --test process_journal_rotation -- --test-threads=1 --nocapture
cargo test --locked --offline -j 2 --lib -p agent-workspace -p agent-core -p agent-storage -p agent-runtime
cargo test --locked --offline -j 2 -p agent-compose --test crash_resume --test task_process_isolation -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-core -p agent-workspace -p agent-storage -p agent-runtime -p agent-compose --all-targets -- -D warnings
cargo check --locked --offline -j 2 --target x86_64-unknown-linux-gnu -p agent-workspace -p agent-core -p agent-storage -p agent-runtime --all-targets
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

原始日志保存在 `C:\Users\Ye_Luo\.cache\codex-tb257-runtime`。
