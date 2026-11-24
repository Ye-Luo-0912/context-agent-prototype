# TB270 Windows 验证沙箱和任务笔记写入活性

2026-11-19 在共享工作树 `codex/tb194-bounded-continuation` 上完成本地实现，开工 HEAD 为 `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。范围取自 TB264 的验证隔离和任务笔记慢写入缺口，并复验 TB268 的同题离线夹具。

## Windows 验证进程

`windows_offline_read_confined` 接入验证工具、宿主证明和独立交付。宿主使用已有的句柄绑定及内容校验复制项目和声明输入。每次运行按专用 SID 给副本附加读取权限，临时区可写。AppContainer 省略网络能力。原生命名管道保留进程输出与错误输出，句柄白名单和终止 Job 在 `CreateProcessW` 时生效。[复制机制](../../crates/agent-workspace/src/isolation/delivery.rs) [Windows 进程后端](../../crates/agent-process/src/windows_offline.rs) [AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer) [启动属性](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute)

Windows 原生探针打开授权源文件和临时文件，对原件写入、宿主私有文件和本地网络访问均被拒绝。Job 使用单进程上限、256 MiB 提交内存上限和一个逻辑 CPU 的硬速率，探针读取内核额度，并验证 512 MiB 提交和第二个进程的创建被拒绝。Windows 的磁盘字节配额留待独立实现。选择相关 Linux 配额字段的 Windows 配方在启动前明确拒绝。[原生探针](../../crates/agent-process/tests/windows_verification.rs) [Job 速率](https://learn.microsoft.com/en-us/windows/desktop/api/winnt/ns-winnt-jobobject_cpu_rate_control_information)

资源保留记录先于创建 Job 和 AppContainer 落盘。进程退出清理和重启回收沿用同一份记录，并等 Job 结束和镜像文件句柄释放后移除暂存。强杀两个验证宿主中的一个，再调用启动时的回收入口，实测只回收了该宿主的资源。同一状态根下另一个配方继续存活并保留暂存。复验也检查了标准输出和错误输出均能完整读回。[资源记录和回收](../../crates/tool-runtime/src/verification_sandbox/windows.rs) [异步输出句柄契约](https://doc.rust-lang.org/stable/std/process/struct.ChildStdout.html)

## 任务笔记

在真实 Runtime 加门控 `EventJournal`，将 `TaskNoteRecorded` 的刷写停住。改动前，同一门控占住状态查询和取消命令通道。改动后，任务笔记在已准入的工具操作中核验证据并等待日志，Runtime 继续服务状态查询。开始刷写前的中断阻止写入。刷写开始后，控制入口可以查询提交状态。低层中断请求在收到确认时安装笔记，再结束原回合。注入刷写错误会进入恢复围栏，后续模型请求被阻止。已接受的笔记正文由原任务检查点保存。[慢盘与失败实测](../../crates/agent-runtime/tests/task_note_write_liveness.rs) [提交边界](../../crates/agent-runtime/src/actor/task_notes.rs)

## 同题离线预检

原 Ubuntu WSL 的 `/bin/true` 探针超时。用原 Ubuntu 24.04.5 客机镜像的同版内核启动隔离客机，在来宾执行本轮 Linux 构建。程序摘要为 `a173cef20ac9a019a935a197f39ef5a3d475d95ffe7f4299798f8b7c8bace075`。自动参考对照通过原题、初始源码、独立裁判、配方、顺序和预算检查。三个查询均从失效首屏继续到有效记录，独立裁判在初始源码上失败，在标准修复上通过 8 项检查。真实供应商推理请求为 0。工作目录和取回的证据位于 `C:\Users\Ye_Luo\.cache\codex-tb270`。[同题入口](../../scripts/terminal_bench_pilot/run_project_memory_pair.py)

每个查询的首批都有 4 条已失效记录、0 条当前记录以及可直接调用的续页参数。下一批返回 1 条当前记录。实际模型是否采用续页，以及真实缓存命中和用量变化，要在单独授权的双组对照里测量。

## 复验命令

Windows 限额探针通过 1 项，验证子系统通过 16 项，三入口集成通过 1 项，命名会话、跨文件任务、笔记写入和依赖边界组合通过 31 项。两项验证回收夹具与两项跨文件夹具按原标记单独启动或跳过。

```text
cargo test --locked --offline -j 2 -p agent-process --test windows_verification
cargo test --locked --offline -j 2 -p tool-runtime --lib verification -- --test-threads=2
cargo test --locked --offline -j 2 -p tool-runtime --lib windows_read_confined_recipe_is_shared
cargo test --locked --offline -j 2 -p agent-runtime --test task_note_write_liveness -p agent-compose --test coding_revision_completion -p agent-tui --test named_sessions -p agent-conformance --test dependency_boundaries -- --test-threads=3
cargo clippy --locked --offline -j 2 --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```
