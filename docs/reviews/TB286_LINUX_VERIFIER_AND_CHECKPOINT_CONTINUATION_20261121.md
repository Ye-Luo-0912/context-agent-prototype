# TB286 Linux 验证与原断点续跑

## Linux 原生验证

- 系统调用跟踪定位到 Cargo 启动编译器前的 `socketpair(AF_UNIX, SOCK_SEQPACKET)` 被拒绝。离线模式允许匿名 Unix 流式及顺序包式连接对。Linux 将顺序包的发送目标限定为已连接的对端。普通网络套接字、数据报连接对和进程组脱离仍受原规则限制。[进程规则](../../crates/agent-process/src/linux_group.rs) · [Linux 内核实现](https://github.com/torvalds/linux/blob/v6.6/net/unix/af_unix.c#L2178)
- 编译器将文件从临时子目录发布到结果目录时，Landlock 返回 `EXDEV`。修复只在单个验证临时目录内授予跨子目录发布权限，规则仍限制工作区和运行状态。构建脚本可将输出重定向到已校验的 `/dev/null`。系统 C 头文件目录 `/usr/include` 加入工具链只读范围。[文件规则](../../crates/agent-process/src/landlock.rs) · [原生配置](../../crates/agent-process/src/offline_command.rs)
- 使用锁定的最小 Rust 工程和实际 `verify.run` 回归，修复后编译及重定向退出码为 0。`cargo test --locked --offline -j 6 -p tool-runtime --lib offline_recipe_runs_with_the_same_boundary_in_all_verification_paths -- --test-threads=1` 通过，覆盖临时文件发布、设备边界及网络限制。封存的 TB284 交付包使用原 `rust.workspace-check` 配方通过，耗时 37,695 ms。以上是编译和验证环境证据，业务验收仍需原任务的实际交付。

## 检查点与额度

恢复前存在多份序号 18 的封存检查点。原运行的最终快照具有该组唯一最高事件水位 1280。两份状态检查的快照均为较低水位 3，旧扫描在遍历到原快照前就因并列报错。修复后的加载器继续校验所有保留快照，只在最终最高排序位置有冲突时拒绝。显式持久保存从 Actor 分配新的逻辑序号。[检查点实现](../../crates/agent-runtime/src/checkpoint.rs) · [宿主捕获接口](../../crates/agent-runtime/src/instance.rs)

`--resume-with-unknown-usage` 由操作者按精确 Task ID 启用。检查点与持久记录的派发身份和已用计数须一致，且宿主没有配置累计用量账本。对最新请求用量仍未知的情况，仅在同一运行的检查点覆盖可重试传输失败终态、每次物理请求均有结束记录且未接纳模型输出时准入。Runtime 记录授权事件，保留未知用量，下一轮分配新派发。检查点最高冲突定向测试通过。Linux 命名会话套件 14 项通过，1 项因需 cgroup v2 委派和用户命名空间而忽略。覆盖普通重开、强杀后在途拒绝、已接纳输出拒绝、明确失败后的继续、原截止时间及显式保存序号递增。受影响五包的 lib/bins 严格 Clippy 通过。[用量恢复](../../crates/agent-runtime/src/actor/autonomy.rs) · [启动配置](../AGENT_RUNTIME_SESSION.md)

## 原会话继续执行

`history-endurance-02` 在恢复时识别到原 Task `31f87ef7-23c7-4e44-911c-89a1dc214a98`、69 次已用决策和原截止时间。六次较早的未知用量保持原样。提交同一 Task 的 `continue` 后，第 70–94 轮新增 25 次实际请求，22 次有用量记录，3 次仍未知。Agent 自行调用原 `rust.workspace-check` 并通过。第 94 轮由 OpenCode Go 报告 8,192 个输出 Token 用于推理后没有可用输出，真实用量仍未知。宿主正常保存并退出，自动恢复次数达到原上限 8 次。

修复后的宿主核验第 94 轮的失败终态后，保留原 94 次已用决策、原 10,000 次上限、原截止时间和未知用量，第二次只提交同一 Task 的 `continue`。第 95–100 轮新增 6 次实际请求，其中 5 次有用量记录。Agent 再次通过 `rust.workspace-check`。第 100 轮约 120.029 秒时流中断，未收到首个有效载荷，耗时与宿主默认请求等待上限吻合。

第三次从同一检查点链继续，执行第 101–155 轮。该宿主进程通过现有 `OPENAI_REQUEST_TIMEOUT_SECS` 将单次等待从默认 120 秒调到 300 秒。供应商与系统提示词摘要、每次输出上限、已用决策、总决策预算、总截止时间和自动恢复次数沿用原值。55 次实际请求中，54 次有用量记录。第 113 轮在 121.475 秒完整返回，随后 Agent 自行写入首个源码改动。Agent 修改了会话检索、会话调用方、宿主的离线搜索入口及 `agent-session` 命令行入口。修改期间两次编译失败，后续 `rust.workspace-check` 两次通过，包含两个入口接线后的检查。第 155 轮再次收到输出上限耗尽且无可用结果的响应，宿主正常保存并退出。

第四次继续前封存第 155 轮源码，复核了五条变更及结果树摘要。隔离重建后重新编译两个原生入口，使用独立数据执行分页。两个入口交替启动，跨 17 个日志分卷和超过 8 MiB 的长分卷，用三页找齐 102 条唯一消息，包含旧格式用户消息和已提交的助手消息。非法游标拒绝及跨项目隔离通过。恰好第九个会话被首页漏掉，指定已知有效的尾部游标能找到它。删除游标指向的分卷后续查仍返回后继结果，缺失分卷未进入覆盖报告。

第四次运行执行第 156–251 轮，共 96 次实际请求，95 次有用量报告。Agent 补了检索边界及集成测试，修复一次新的编译失败后连续通过 `rust.workspace-check`。第 249 轮运行原 `rust.workspace-test`，其中 MCP 包 24 项通过、9 项失败。TB287 逐项复核后更正了原归因，其中 7 项找不到测试辅助程序 `mcp_mock_server`，另外 2 项明确报告子进程启动被拒。原配方只运行 `--lib`。第 251 轮供应商流未提供 `[DONE]`，宿主正常保存和退出。[原始输出与环境对照](TB287_HISTORY_ENDURANCE_ROOT_CAUSES_20261121.md)

第 251 轮的六条变更独立复核和重建通过，两个原生入口重新编译。独立分页检查复现第 155 轮的两项缺口。Agent 交付的 `history_endurance` 集成测试首次运行时 7 项通过、性能测试写报告路径失败。独立构建使用外部 Cargo 目标目录，测试硬编码写源码树的 `target/`。在重建副本创建该输出目录后，原测试全部 8 项通过。

第五次运行执行第 252–269 轮，共 18 次实际请求，17 次有用量报告。Agent 再次通过原编译检查，第 263 轮 Workspace 单元测试复现同一组 MCP 夹具缺失和进程启动拒绝。这一段未观察到源码写入。第 269 轮网关报告 8,192 个输出 Token 用于推理后缺少可用结果，宿主正常保存和退出。五次续跑合计 200 次实际请求，193 次带用量报告，7 次保持未知。操作者五次均只提交同一 Task 的 `continue`。自动传输恢复计数为原上限 8 次，仍保留 10,000 次总决策上限和 2026-11-22 00:58:01.634（UTC+8）的截止时间。Task 保持活动状态。

## 第 269 轮封存版复验

封存并重新构造交付树，六条变更与第 251 轮结果树摘要相同。原 `rust.workspace-check` 对这份最终交付通过。重新编译 `agent-host` 和 `agent-session`，使用新的测试状态执行两入口验收。17 个分卷的 102 条旧消息在三页全部找回，且无重复。跨项目隔离及非法游标拒绝通过。恰好第九个会话时首页错误返回 `complete=true` 且没有续查游标。删除游标所指分卷后，仍返回后继匹配，但覆盖状态未报告丢失的分卷。

`cargo test --locked --offline -p agent-compose --test history_endurance -- --nocapture` 在重建副本的预期输出目录下再次通过 8 项。单次首次查询为 5.545 ms。样本从 50,215 字节增长到 101,123 字节时，完整遍历从 11.040 ms 增至 22.431 ms。记录的是该次测试的进程内计时，缺少高频与操作系统冷缓存对照。整体独立验收保留两项失败。

本机证据保存在 `C:/Users/Ye_Luo/.cache/codex-tb284-long-session`。核心轨迹包括 `resumed-live-effective.jsonl`、`resumed-after-terminal.jsonl`、`resumed-with-transport-wait.jsonl`、`resumed-after-history-wiring.jsonl` 和 `resumed-after-integration-tests.jsonl`。最终复核包括 `round269-package-verification.json`、`round269-workspace-check.json`、`round269-independent-history.json`、`round269-agent-history-tests.log` 和 `round269-history-endurance-metrics.json`。
