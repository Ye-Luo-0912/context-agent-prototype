# TB277 Runtime 纠正与提交边界复查

起始 HEAD 为 `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`，工作树位于 `codex/tb194-bounded-continuation`。本次延续 [TB276](TB276_RUNTIME_DUPLEX_DELIVERY_20261120.md)，完整检查输入控制与收件箱生产代码，对回合开始、模型结果、效果与笔记提交、任务关闭和检查点恢复读取直接调用路径，并在正常宿主入口复验。RuntimeActor 串行决定下一步工作，Core 保有审批、效果和恢复权威。

## 复现与修复

| 场景 | 修复前观察 | 修复后边界 |
| --- | --- | --- |
| 两条纠正都绑定指令修订 1 | 首条应用后，第二条的过期回执取消修订 2，任务停在重新请求模型之前 | 在中断、模型和工具派发、效果提交及终态处理前按当前任务判定。过期队首按顺序结算为 `Rejected`，修订 2 正常继续 |
| 指令保留容量已满 | 不能应用的纠正一直排队，任务进入恢复围栏 | 使用与正常指令采纳相同的保留规则。拒绝当前不可应用的纠正，控制式继续仍能使用已有原文 |
| 效果提交期间入队并撤回打断 | 提交成功后，旧的延迟打断仍取消回合 | Worker 保持原操作所有权，Actor 在收到结果后按当时有效的待办决定是否切换。独立取消、截止时间和关停保留原有语义 |
| 新任务尚无指令，暂停后解除 | 解除本身成功，缺少可续跑的指令却把任务送进恢复围栏 | 返回 `Resumed`，可继续接收这项任务的第一条指令 |
| Core 持有任务笔记的刷盘屏障 | 纠正等待排队事件写入，回执和后续命令超时 | 收件箱先确认投递，Core 持有写入期间暂存排队事件。提交退出后补发，模型看到的是原笔记结算及仍有效的纠正 |

[指令校验](../../crates/agent-runtime/src/directive_history.rs) · [回执与检查顺序](../../crates/agent-runtime/src/actor/steering.rs) · [工具边界](../../crates/agent-runtime/src/actor/tools.rs) · [笔记提交](../../crates/agent-runtime/src/actor/task_notes.rs)

同一时刻最多检查到首条可应用指令。它可能改变后续排队项的修订或保留容量。此前已确定不能应用的项通过一次原子更新结算，遇到收据结算写入失败时保留恢复围栏。排队事件延后期间也可按输入 ID 查询及撤回。命名会话强杀时，以持久收件箱和检查点为恢复依据，补发前退出可能留下排队观察事件的空缺。

## 行为验收

- 实际宿主通过本地流式 HTTP 响应进入旧计划。在同一轮投递两个绑定同一修订的纠正，供应商夹具只看到首条有效纠正，旧写入没有启动。覆盖正常运行和应用检查点已落盘后故障退出，另一次重启确认拒绝回执仍可查询。[宿主回归](../../crates/agent-host/tests/host_process_variant/duplex.rs)
- 模型请求、效果提交和任务笔记刷盘使用可控屏障。停住笔记刷盘后，在释放前拿到 `Queued`、`Withdrawn` 和状态快照。释放后看到原笔记落盘、排队通知和正常回合结束。效果提交测试同时覆盖保持打断与撤回打断，核对提交只发生一次。[效果回归](../../crates/agent-runtime/tests/turn/completion/steering.rs) · [慢笔记回归](../../crates/agent-runtime/tests/task_note_write_liveness.rs)
- 执行已有的 32 条历史指令和字节边界回归，核对超容拒绝后，历史和当前来源能继续供模型使用。空任务解除暂停后在原任务上完成首条指令。[容量回归](../../crates/agent-runtime/tests/turn/directive_capacity.rs) · [Actor 回归](../../crates/agent-runtime/tests/actor/steering.rs)

## 验证命令

Windows 首次联测有 1 项失败。权限回收测试的就绪探针也是一个连接，探针清理有时晚于注册表归零断言。测试改用 70 次实际连接中的第一条确认就绪，保留断连后的归零检查。宿主集成目标以同一生产构建连续三轮通过 11/11。按测试目标合计 1,361 项通过、3 项跳过。千轮指令历史与冷恢复回归通过。[断连测试](../../crates/agent-host/tests/host_e2e.rs)

Ubuntu 客机的 25 项定向测试通过，1 项延迟测量跳过。宿主测试覆盖 8 个交付场景，实际观测到 SIGKILL 后进程退出及后续恢复。严格 Clippy、改动文件的 Rust 格式和文档一致性检查通过。

```text
cargo test --locked --offline -j 3 -p agent-runtime -p agent-host -p agent-compose -p agent-core --lib --test actor --test turn --test task_note_write_liveness --test host_process_variant --test host_e2e --test host_t7_journey --test crash_resume --no-fail-fast -- --test-threads=3 --quiet
cargo test --locked --offline -j 3 -p agent-host -p agent-runtime -p agent-compose -p agent-core --test host_e2e -- --test-threads=3
cargo clippy --locked --offline -j 3 -p agent-runtime -p agent-host --all-targets -- -D warnings
python -B scripts/doc_consistency.py
```

Linux 验证使用隔离的 Ubuntu 24.04 客机和 UDS。经 `cargo zigbuild --target x86_64-unknown-linux-gnu.2.39` 生成的六个程序在客机按 SHA-256 核对。设定 `AGENT_TEST_HOST_BINARY` 为客机内同版宿主的绝对路径，执行以下测试。

```text
./host_process_variant duplex:: --test-threads=1 --nocapture
./host_e2e duplex:: --test-threads=1 --nocapture
./actor steering:: --test-threads=2
./turn completion::steering:: --test-threads=2
./turn directive_capacity:: --test-threads=2
./task_note_write_liveness --test-threads=2
```

本机日志保存在 `C:/Users/Ye_Luo/.cache/codex-tb277`。

## 剩余边界

输入回执文件仍按整表原子替换，最多 8,192 条、4 MiB。此轮覆盖提交期间的事件锁等待。收件箱自身的存储延迟、长期回执轮换和供给端延迟需要独立测量。验证使用本地流式供应商和可控模型，真实供应商的指令采纳和费用没有实测。
