# TB276 Runtime 任务纠正、暂停与流式回复

本地工作树 `codex/tb194-bounded-continuation`，起始 HEAD `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。本次将 [TB275 设计](TB275_RUNTIME_DUPLEX_DESIGN_20261120.md) 的输入、执行与显示边界接入正常宿主。RuntimeActor 串行决定何时采用新要求，主模型继续使用普通请求与流式输出。Core 保持效果身份、批准、提交、回滚及未知结果的恢复权威。

## 使用

命名会话支持 `work/input` 与 `work/inputs`。`agent-session` 的 JSONL 命令分别是 `input`（带 `request`）和 `inputs`（带 `task_id`）。桌面忙时发送框投递有收据的纠正。明确使用 `/steer 内容` 可以给空闲的活动任务追加要求。`/interrupt 内容` 请求打断当前生成，`/status` 从快照读取进度，`/inputs` 列出当前任务的收据。`/pause` 返回暂停 ID，`/resume 暂停ID` 解除对应暂停。`/receipt 输入ID` 与 `/withdraw 输入ID` 分别查询和撤回指定待办。

以下是 `work/input` 的请求体。调用方创建稳定的输入 UUID，并在断线重试时沿用。可选的 `expected_turn` 约束接收时的活动回合，`expected_revision` 同时在接收和应用前核对。

```json
{
  "task_id": "8a1ad9a2-d18a-48a3-b530-8454e7b4d369",
  "input_id": "a7027bfa-971f-4028-b89c-5b93cc519857",
  "action": {"op":"deliver","instruction":"只解释，保留原文件。","interrupt":false}
}
```

在同一任务、同一输入 ID 下，重复的相同投递返回原收据，修改正文或前提条件会产生冲突。查询只需把 `action` 改为 `{"op":"query"}`。收据包含任务、输入、接收顺序和处置。`queued` 表示已收下，`applied` 表示已应用到任务，`prepared_operation` 标识第一份为该输入装配好的模型请求。供应商接收、主动采用，以及计费各有独立的证据。暂停期间可继续排队或撤回，普通消息不会解除暂停。运行中的旧版 `work/steer` 保留单槽拒绝契约，沿新路径参与决策切换。[协议](../../crates/agent-platform-protocol/src/input_control.rs) · [宿主授权](../../crates/agent-runtime/src/platform/work.rs) · [桌面入口](../../apps/Agent.Desktop/ViewModels/MainWindowViewModel.Input.cs)

## 崩溃与并发

- 命名会话使用现有宿主原子文件发布接口，把完整待办与摘要放在有界的 `input-receipts-v1.json`。发布前同步临时文件，校验和绑定 Core 权威日志身份。任务检查点保存应用水位。写入成功的待办从原 Task 恢复，已被检查点覆盖的输入不会再次 ingest。应用收据结算后只保留身份和处置，正文由原有任务指令存储保存。没有持久化服务的嵌入式组合返回 `durable=false`。[收件箱与恢复](../../crates/agent-runtime/src/actor/steering.rs) · [封存格式](../../crates/agent-runtime/src/actor/steering/store.rs)
- 主模型结果先结算费用，然后检查待办，再决定是否派发工具。已过时的未派发调用按批次记为拒绝。已预备的效果在尚未进入提交时可交由 Core 回滚。已经进入提交的效果由同一个操作持有，后台等待 Core 回执，Actor 同时可处理状态查询与纠正。真正结算之后才允许新决定推进。未确认回滚、用量或写盘沿用相应围栏。[结果接纳与效果提交](../../crates/agent-runtime/src/actor/tools.rs) · [检查点应用](../../crates/agent-runtime/src/actor/maintenance.rs)
- 连接保留有序的普通命令。可按请求 ID 配对的目标控制、状态和收据查询可以在长请求返回前收到响应。每连接最多持有一个正在执行的普通后台请求，共用原来的整帧写入和连接权限。桌面在流式文字合并前按运行、回合、操作及代际筛选，再依次显示终态与后续文字。[宿主连接](../../crates/agent-host/src/lib.rs) · [显示端](../../apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs)

## 复验入口

主场景通过真实宿主与本地 HTTP 流式供应商运行。第一条模型请求已流出可见文字，测试控制端此时投递纠正。若旧计划仍请求写文件，测试端会按普通流程允许，因此同时断言旧工具没有启动、文件没有写入、新请求携带纠正。覆盖默认决策边界、连续两条补充、明确打断、收到排队回执后原生强杀、应用检查点写入前和写入后进程退出。[原生宿主夹具](../../crates/agent-host/tests/host_process_variant/duplex.rs)

另有用例停住 Core 提交并核对在释放前收到状态与纠正，停住检查点并在同一连接先取得状态回复，验证定向纠正不会随被取代的完成提议转入另一任务，以及在同一连接注入迟到的旧代际文字。[Runtime 回归](../../crates/agent-runtime/tests/turn/completion/steering.rs) · [同连接检查点](../../crates/agent-host/tests/host_e2e/duplex.rs) · [桌面回归](../../clients/dotnet/Agent.Client.Tests/WorkbenchBackpressureAndIdempotencyTests.cs)

## 部署边界

每个会话最多 16 条待处理纠正，收据表上限 8192 条、4 MiB，满额时明确拒绝新身份以保留去重依据。已确认的磁盘收据与尚未结算的外部效果应随整个会话状态目录一起备份。该版在状态变化时原子替换收据表，接近容量时的磁盘延迟需要按部署环境测量。没有任务执行权限的进度查询直接使用宿主状态。真实供应商的响应延迟、费用和指令遵循仍需独立模型对照。

## 实测口径

延迟夹具为每个样本开一个新命名会话，使用本地 HTTP 流式响应。计时从客户端投递纠正开始，在收到耐久回执后立即释放旧请求。应用事件和首段新文字均由另一条实际订阅连接观测。Windows 未优化构建的 20 个独立样本如下，单位为毫秒。P99 在这个样本量下取样本最大值。

| 截止时点 | P50 | P95 | P99 |
| --- | ---: | ---: | ---: |
| 收到耐久回执 | 7.42 | 10.80 | 15.17 |
| 收到应用事件 | 41.41 | 48.12 | 53.79 |
| 看到纠正后的首段文字 | 62.64 | 70.00 | 74.77 |

Windows 使用本机 Named Pipe。Ubuntu WSL 启动探针超时，Linux 在独立 Ubuntu 24.04 客机使用 UDS 和本地 HTTP 服务复验，传入程序按 SHA-256 核对。收到排队回执后由外部进程强杀。检查点写前、写后另由指定故障点无清理退出。最后一个窗口中原检查点已覆盖输入，恢复端补齐收据，随后继续原指令。线上账务不在这些样本中。

Ubuntu 客机另跑同一批 20 个独立样本。耐久回执 P50/P95/P99 为 24.89/27.32/29.98 ms，应用事件为 219.65/248.02/259.50 ms，首段纠正后输出为 493.32/540.00/576.54 ms。该客机使用 QEMU 软件模拟，两组时间用于各自环境的机制基线。

Windows 最终构建通过六个 Rust 库目标的 1323 项和七个集成目标的 358 项。低层回归包含旧检查点恢复、自治预算、未知效果围栏和千轮指令历史。.NET 套件对本轮构建的宿主通过 146 项，另有 1 项真实供应商用例跳过。三条显示端时序用例连续独立复跑五次通过。Linux 另在来宾通过六种原生宿主交付场景、同连接状态查询、慢提交和原任务关闭前纠正。严格 Clippy、Rust 格式与文档一致性检查通过。完整日志位于本机 `C:/Users/Ye_Luo/.cache/codex-tb276`。

```text
cargo test --locked --offline -j 3 -p agent-host --test host_process_variant duplex:: -- --nocapture
cargo test --locked --offline -j 3 -p agent-host --test host_process_variant duplex::measure_input_delivery_latency -- --exact --ignored --nocapture
cargo test --locked --offline -j 3 -p agent-host --test host_e2e duplex::
cargo test --locked --offline -j 3 -p agent-runtime --test turn completion::steering::
dotnet test clients/dotnet/Agent.Client.Tests/Agent.Client.Tests.csproj --no-restore
cargo test --locked --offline -j 3 -p agent-runtime -p agent-host -p agent-compose --test host_process_variant --test task_note_write_liveness --test host_t7_journey --test host_e2e --test actor --test turn --test crash_resume --no-fail-fast -- --test-threads=3 --quiet
cargo test --locked --offline -j 3 -p agent-runtime -p agent-platform-protocol -p agent-core -p agent-storage -p agent-replay -p provider-openai --lib --no-fail-fast -- --test-threads=3 --quiet
cargo clippy --locked --offline -j 3 -p agent-runtime -p agent-platform-protocol -p agent-host -p agent-tui --all-targets -- -D warnings
python -B scripts/doc_consistency.py
```
