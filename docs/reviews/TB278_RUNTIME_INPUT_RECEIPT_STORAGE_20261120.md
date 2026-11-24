# TB278 Runtime 长会话回执存储与恢复复验

起始 HEAD 为 `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。本次承接 [TB277](TB277_RUNTIME_STEERING_BOUNDARIES_20261120.md) 的回执存储缺口。核对范围覆盖回执存储、Actor 命令与回合边界、检查点恢复和命名会话的宿主接线。

## 存储与可见性

- 命名会话按每页 128 条保存回执。普通变更只复制受影响的页，再发布含页摘要、记录总数和 Core 日志身份的选择文件。多页变化在同一次选择文件发布时提交。已结算回执保留输入 ID、目标、原序号、请求摘要、处置与应用证据。撤回或结算后更新的页清除待办正文。[耐久发布与迁移](../../crates/agent-runtime/src/actor/steering/store/disk.rs)
- Actor 按输入 ID、任务、待办和暂停索引已确认的投影。按 ID 重试沿用原回执，列表仍优先显示等待输入与暂停，并返回历史总数。保留同时等待的 16 条待办和每条输入的字节边界。[回执索引](../../crates/agent-runtime/src/actor/steering/store.rs)
- 等待存储 Worker 时，Actor 继续应答状态、单条回执和列表。查询使用已经安装的版本，发出修改的调用在选择文件确认后才返回相应收据。此时新输入可能暂时显示为 `Unknown`。所有修改仍由同一个 Actor 串行推进，审批、效果和恢复继续由 Core 管理。[Actor 写入边界](../../crates/agent-runtime/src/actor/steering.rs) · [只读投影](../../crates/agent-runtime/src/actor/commands.rs)
- 首次打开时从已校验的 v1 整表迁移。v2 选择文件确认后，在旧路径留下升级标记，旧版宿主会拒绝打开已升级会话。迁移中断后只有旧文件与来源摘要吻合时才继续升级。选择文件或已选页缺失、校验不符时停止恢复，并保留现场。[兼容回归](../../crates/agent-runtime/src/actor/steering/store/tests.rs)

冷恢复校验当前选中的页和检查点水位后，清理本会话中未被选中的候选与旧版本。已确认的历史身份保留为去重依据。若选择文件发布后的确认丢失，当前进程进入恢复围栏，重启核对所选版本后可按原 ID 查询。

## 可重复测量

Windows 本机未优化构建。有 8,192 条相同初始回执，两路交替测量 20 次同类型准备证据更新。字节数是一次更新序列化并发布的文件大小，含 v2 页和选择文件。

| 路径 | 写入字节 | P50 毫秒 | P95 毫秒 |
| --- | ---: | ---: | ---: |
| v1 整表 | 2,948,833 | 229.88 | 293.93 |
| v2 受影响页与选择文件 | 52,747 | 11.57 | 13.28 |

单次读盘校验中，v1 为 223.47 ms，v2 构建投影为 176.83 ms。一次性迁移为 760.67 ms。这个夹具衡量回执存储开销，样本量与平台环境限定了延迟结论。

主动停住选择文件发布。在 Windows 与 Ubuntu 客机分别取得状态、单条回执和回执列表，一次合并查询分别用时 0.19 ms 和 14.30 ms。新输入在发布解除前保持未确认。[慢盘回归](../../crates/agent-runtime/tests/actor/steering.rs)

## 崩溃与长会话验收

从旧版上限 8,192 条迁移后继续写入至 8,458 条，选中页的合计大小达到 4,895,472 字节。冷打开后核对旧暂停、旧准备证据、序号和待办正文。撤回 8 条长待办后降至 2,798,360 字节，页数仍为 67。

在 Windows Named Pipe 与 Ubuntu UDS 实际宿主上执行 128 条满页、外部强杀、恢复与以下确定性退出窗口。故障点退出码为 9，无析构清理。Ubuntu 同时实测外部 SIGKILL 并确认进程退出。

| 退出窗口 | 重启后的回执 | 页文件数变化 |
| --- | --- | --- |
| 第 129 条新页已发布，选择文件处于旧版本 | 候选仍为 `Unknown` | 2 → 1 |
| 第 129 条选择文件已经发布，客户端未收到回执 | 原 ID 为 `Queued` | 2 → 2 |
| 旧页上的撤回已提交，尚未删除旧页 | 原 ID 为 `Withdrawn` | 3 → 2 |

三次均查询此前已应用回执和原暂停。旧 ID 同请求返回原序号和准备证据，改正文触发冲突。恢复后只把已确认的新纠正送给本地流式供应商。[宿主回归](../../crates/agent-host/tests/host_process_variant/receipt_pages.rs)

另在 Ubuntu 用 TB277 构建写入真实 v1 命名会话，包含已应用指令、暂停和待办。用 TB278 在选择文件发布后、写升级标记前强制退出，原 v1 文件的 1,246 字节保持一致。再次升级保留了原任务 ID 和回执，解除暂停后应用旧待办。旧宿主尝试重开升级目录时拒绝启动，之后再用新宿主确认两条应用回执。

## 核验命令

Windows 四个库及七个集成目标合计 1,365 项通过、4 项跳过。上表测量单独执行。Ubuntu 客机校验同一源码构建的程序 SHA-256 后，执行 22 项定向测试，另有 1 项延迟测量跳过。严格 Clippy、改动文件格式及文档一致性检查通过。原始日志和可重复的旧版探针位于本机 `C:/Users/Ye_Luo/.cache/codex-tb278`。

```text
cargo test --locked --offline -j 3 -p agent-runtime -p agent-host -p agent-compose -p agent-core --lib --test actor --test turn --test task_note_write_liveness --test host_process_variant --test host_e2e --test host_t7_journey --test crash_resume --no-fail-fast -- --test-threads=3 --quiet
cargo test --locked --offline -j 3 -p agent-runtime --lib actor::steering::store::tests::measure_near_legacy_capacity -- --exact --ignored --nocapture
cargo clippy --locked --offline -j 3 -p agent-runtime -p agent-host --all-targets -- -D warnings
cargo zigbuild --locked --offline -j 3 --target x86_64-unknown-linux-gnu.2.39 -p agent-host -p agent-runtime --bin agent-host --test host_process_variant --test host_e2e --test actor --test turn --test task_note_write_liveness
python -B scripts/doc_consistency.py
```

## 运行限制

为保持精确去重，已结算回执的身份会随历史增长。冷启动仍需校验全部已选页并重建索引。选择文件有 16 MiB 的读写上限，磁盘空间也会限制总历史。进程内非耐久组合沿用原容量。一次修改仍等待自身的存储确认，慢盘期间可用的是上述只读操作。供应商采用率和线上费用不在这些本地存储测量中。
