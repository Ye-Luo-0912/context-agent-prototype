# Agent 冷恢复、多回合失败反馈与生产保存修复

2026-10-01，按用户“按次序持续监督，不再常规停下来询问”的指令，完成冷恢复、
多回合反例、生产修复和同任务续跑。发现并修复了普通只读 headless 回合没有保存
checkpoint 的真实入口故障。修复后，同一任务经历三次公开检查失败，在第四回合
由 agent 自行修复并验证成功，监督器独立检查四 worker 全成功。

本轮新增供应商调用 19，全部完整结算，unknown/预约/Core denial 为 0。
没有人工修改题目候选，没有重放旧 unknown，也没有自动关闭持久任务。

## 四个实际窗口

| 身份后缀 | 新决策/请求 | 实际结果 |
| --- | --- | --- |
| `cold-live-20261001` | 3/3 | 从前一成功案例的真实 checkpoint 冷恢复同一 TaskId；文件未变，监督 probe 继续通过 |
| `multiturn-live-20261001` | 3/3 | 首段只读，检查失败；没有 checkpoint，下一段无法恢复任务身份，正确 failed_closed |
| `multiturn-fixed-20261001` | 7/7 | 修复后的入口完成 3 个回合，分别 3/3/1 决策，检查均失败；同一 TaskId、每段 checkpoint_saved=true，按预算结束 |
| `multiturn-resume-20261001` | 6/6 | 新窗口恢复上行的同一 TaskId/原 grant/workspace，agent 读、改、运行 probe，独立检查通过 |

每窗口保留独立身份、请求账本和决策预算，冷恢复窗口上限 3，其余上限 7；
上游尝试最多 10、input 最多 500k、output 最多 65,536、每次 output 8,192，
模型监督最多 30 分钟。未增加单行 2 MiB/总响应 8 MiB 上限，未启用 408 重试。
只允许 schema 写入至多 65,536 bytes 和固定 probe，process grant 最多 8 次。
续跑使用仍有效的原 grant，不修改它的到期时间或累计执行次数。

第一个冷恢复窗口的模型只执行文件/目录读取与目录查询，监督器完成独立复验；
不能将它描述成“模型冷恢复后自己运行了 probe”。后续修复窗口才有模型自己的
process.run 成功及独立 probe 的双重检查。

## 根因与生产接线

原生产 main 在 headless 回合结束后直接 shutdown。Runtime 的副作用安全点会
保存 checkpoint，但仅有 fs.read/fs.list/能力查询的回合没有这个副作用安全点。
因此普通 final 虽表示回合结束、TaskId 仍 active，却没有可供下次进程恢复的文件。
初次多回合实跑证实 checkpoint 目录为空；第二段 `--restore=latest` 未发起模型调用，
监督器拒绝缺失身份，没有创建替代任务掩盖丢失。

修复位于 `crates/agent-tui/src/cli.rs` 的 retained headless 路径和 main 的生产调用：

- 只对已结算、仍 active、未持久完成且无拒绝的正常/round-budget 回合保存。
- 通过现有 RuntimeCheckpointPlane.capture 获取完整公开 checkpoint，再用现有
  CheckpointStore.write_atomic 的有界、带校验 envelope 写入；没有另建任务状态或调度器。
- 保存位于 session_end 之前，并受该 headless deadline 限制。
- 保存失败/超时返回 exit 1、stop=checkpoint_save_failed；成功才输出
  checkpoint_saved=true 与存储 artifact。不会以显示文字猜保存成功。
- Core 审批、effect 身份、WAL 和恢复围栏的权威不变；普通 final 仍不完成任务。

另修复 runner 的恢复检查：原逻辑要求 baseline 必须失败，会拒绝已经修好的任务。
恢复时允许真实的四 worker PASS，并作为通过观察输入；fresh 原版仍必须重现 23505。
没有伪造失败来维持循环。反馈添加固定编号，relay 只记录编号在最终 wire 中的布尔存在。

## 同任务持续推进的真实证据

TaskId `5054a1f8-befa-4df6-a478-643e39da5d29` 在四个回合的 session 起止、监督回执和
Core 操作身份中相同。前三回合公开检查为 1 成功/3 次 23505；第一份失败编号进入
第 4–7 次请求，第二份失败编号进入第 7 次及续跑的六次请求。编号仅是观察证据，
不会产生权限、提交或完成权威。

首窗口 7 决策预算耗尽后保留同一 TaskId、checkpoint、workspace 和原 grant，
明确用新有界窗口继续，没有将前 7 次请求重放或重记成新请求。累计 13 决策，
input 166,938、output 4,713，全部结算。Core 共 12 个 terminal 操作：
11 个 completed_value、1 个 Applied/Durable，没有未知副作用。

agent 生成文件 SHA-256：
`d8cc3c91c28956c04a595bb46da071adfeacbcf29ed4a683923db10234ac388b`。
与原版相比只在原 schema 事务中新增三行注释及事务 advisory lock，原定义保持不变。
模型自己的固定 probe exit 0，监督器随后独立 probe 四 worker 全成功、索引正确。
按 public_probe_passed_awaiting_operator 停止，task_completed=false。

## 验证与证据保全

真实二进制的“无写入普通 final → 冷恢复同一 TaskId”回归先失败（缺保存事实），
生产修复后通过；checkpoint 目录为文件的失败反例也正确 exit 1，不报告 session 成功。

- Windows agent-tui 单测 107/107、真实二进制集成 4/4。
- Debian 12 Linux 真实二进制集成 4/4，离线/demo，无供应商请求。
- Windows Python relay/pilot/feedback 63 通过/1 POSIX 跳过；WSL 64/64。
- 受影响 agent-tui all-targets clippy、全仓 fmt 检查通过；文档/diff 检查单独收口。
- 没有运行完整 workspace CI，没有将此前 main CI 用于证明当前工作树。

主要真实命令：

```text
cargo test -p agent-tui --test real_binary_startup ordinary_final_without_writes -- --nocapture
cargo test -p agent-tui --test real_binary_startup -- --nocapture
cargo test -p agent-tui --bin agent-tui -j 2 -- --test-threads=2
cargo clippy -p agent-tui --all-targets -j 2 -- -D warnings
python -B -m unittest scripts.tests.test_terminal_bench_relay scripts.tests.test_terminal_bench_pilot scripts.tests.test_terminal_bench_feedback_loop
```

四个实跑的参数、原文件摘要、逐回合状态和 wire 标记见
[数值证据](AGENT_FEEDBACK_SEQUENCE_20261001.json)。各命令为
`run_agent_feedback_regression.py --name agent-feedback-tb57-<上述后缀>`：
cold 使用 `--resume-from target/agent-feedback-tb57-diagnostic-live-20261001 --max-decisions 3 --rounds-per-turn 3`；
两条 multiturn 使用 `--max-decisions 7 --rounds-per-turn 3`；
resume 使用 `--resume-from target/agent-feedback-tb57-multiturn-fixed-20261001 --max-decisions 7 --rounds-per-turn 7`。
均带 `--execute-model --max-sse-line-bytes 2097152`，通过现有 WSL Harbor venv 执行。

续跑前将前一窗口原始文件按字节复制到忽略目录保存：
`target/agent-feedback-tb57-diagnostic-frozen-20261001/` 和
`target/agent-feedback-tb57-multiturn-fixed-frozen-20261001/`。
原 diagnostic 回执列出的全部 SHA-256 与第一份快照逐项相符；当前权威 Core 目录
在原路径继续追加，快照只作证据，从未另启动一个权威实例。

## 剩余限制与下一方向

13 决策/四回合证明了本最小任务的失败回送、冷启动恢复、agent 修复和独立验证，
不代表跨数小时、多种失败、异常杀进程或资源耗尽下的长期稳定性。
本轮没有复现旧 SSE 大行超限，其根因仍未闭合。

短段实跑仍重复 fs.read/fs.list/能力查询，前 7 决策没有交付修改；连贯续段才完成修复。
续段 process.run 再次按需加载，already_loaded=false；内置 catalog 生命周期和动态
capability checkpoint 是不同边界，不能把 capabilities=[] 当成所有上下文丢失的证明。
下一切片先用定向反例确定任务级工具需求/租赁恢复和必要证据的可用性，继而验证
任务运行中异常退出的持久性，再进入更长真实任务。不会为了降本永久固定全部工具
或从单次重复读取断言上下文压缩失效。
