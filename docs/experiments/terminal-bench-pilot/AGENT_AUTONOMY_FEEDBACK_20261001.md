# Agent 同任务失败反馈与自主执行：第一阶段

用户的总目标是仓库 agent 能长期自主执行任务。本阶段使用已有真实 TB57 失败，
检查“失败反馈进入上下文 → agent 自己修复 → 独立再验证 → 同一任务继续”，
不把人工题目补丁当成 agent 自主质量。

**后续次序监督已完成冷恢复及四回合失败反馈。** 找到并修复只读 headless 普通 final
缺少 checkpoint 的生产缺口，同一 TaskId 三次检查失败后由 agent 续跑修复、独立
检查通过；本轮 19 请求全结算。详见[后续回执](AGENT_FEEDBACK_SEQUENCE_20261001.md)
和[数值证据](AGENT_FEEDBACK_SEQUENCE_20261001.json)。本报告下方阶段状态保留原时点。

**最新结果：用户批准的 diagnostic-live 已通过真实最小公开检查。** 7/7 完整结算，
agent 自行读取、修改并运行固定 probe，监督器随后独立检查四 worker 全成功。
同一 TaskId、Core Applied/Durable，unknown/预约/拒绝均为 0；按 PASS 等待 operator
停止。多回合及真实冷恢复仍未验收。详见[执行回执](AGENT_FEEDBACK_DIAGNOSTIC_LIVE_20261001.md)
和[派生 JSON](AGENT_FEEDBACK_DIAGNOSTIC_LIVE_20261001.json)。下方“尚未通过”保留原时点。

## 已确认的问题及生产改动

| 问题 | 证据 | 本阶段改动 |
| --- | --- | --- |
| 外部裁判在 agent 退出后执行，失败没有回送 | 原 Harbor adapter 只有一次启动；TB57 回合 completed、任务未完成、13/18 | 新 opt-in `ContextAgentFeedbackTerminalBench` 运行固定公开 probe，将真实失败作为数据回送 |
| 原入口只会新建 goal，重启日志会截断 | 原 `build_agent_argv` 总带 `--task-goal`；JsonlWriter 创建输出文件 | 反馈阶段 `--restore=latest --prompt=-`，不重设 goal，追加同一事件流 |
| 监督器缺少可信任务身份 | 原 session_end 只有 task_state 显示字段 | headless 输出类型化 TaskId、开始 TaskId、是否确实取得快照；跨任务或未知身份停点 |
| 分段容易获得新预算或在失败前丢掉计数 | CLI 每进程 max_rounds；异常提前抛出 | 以实际 ModelStarted 累计；失败也保留 TaskId、决策计数，unknown/非结算不重放 |
| 本地接入地址错误 | 第一次真实准备请求指向容器内 `0.0.0.0`，relay 收到 0 次请求 | 使用 Docker 实际 gateway，先作零供应商连通检查 |
| 容器结束会丢任务状态 | 初版 state_dir 只在临时容器 | checkpoint、Core 账本和 workspace 持久挂载；原 Core grant 不暗中续期 |
| 过度切段使模型无法完成连贯动作 | 6 次真实决策中 5 次主要是能力查询，第 6 次才读取文件 | 不将一次决策后的冷恢复作为长期运行默认；同任务新窗口可连续行动 |
| Workspace rename 后保留旧句柄，目标验证 ENOENT | agent 实际修改已落盘，Core 记 Unknown/RecoveryRequired；真实 NTFS/WSL OS 及生产 Workspace 红例一致 | Unix 缓存 rename 前对象身份，释放 staging 句柄，受限重新打开目标并验证原对象、长度、SHA-256 |
| 新回归在反馈前遇 relay 单行上限 | 第 4 次上游尝试累计收到 1,066,912 bytes、未完成行达到 1,057,511 bytes，`sse_line_bytes_limit` | 显式 `max_sse_line_bytes`、有限整数校验及收据记录；默认 1 MiB、总响应 8 MiB 保持，2 MiB 候选仅经本地合成与无供应商预检 |
| 大行原因不可区分 | 原记录没有该行事件类型和字段大小，不支持推断加密推理或压缩造成 | 新记录最大 data 行的允许列表事件类型、已知字符串字段 UTF-8 大小和换行终止状态；越界行只记未解析状态及有限前缀提示，不存正文 |
| 首次模型请求没有收到已重现的失败 | fresh runner 虽执行 baseline，却只提示先读文件；前两次实跑第 1 轮均没有失败标记 | 首次输入和 restore 输入均附上真实 baseline 的有界 JSON 数据，保留截断事实；补 adapter 实际输入命令回归 |

`RuntimeActor` 仍是任务/回合唯一权威。监督层通过公共 headless 入口发送反馈；probe 是
operator 固定输入，不从模型输出构造命令，不改官方裁判。probe PASS 仅结束本阶段观察，
不能绕过 `OperatorClosureOnly` 宣布持久任务完成。

## 真实最小回归

种子是 TB57 原始 agent.patch 的 schema 模块，SHA-256
`daa4aa9119f6b0d204fcc5af8aaa2661e4ef78631492ba3ba451bfb7bbbf568b`，
没有安装人工修复。固定 probe 的四进程反例为 1 成功、3 次 SQLSTATE 23505，附带原
TB57 `httpx.ConnectError` 裁判记录。只允许 agent 修改 `api/schema.py` 和执行固定 probe。

1. `agent-feedback-tb57-preflight-20261001`：原失败稳定重现，供应商调用 0。
2. `agent-feedback-tb57-live-20261001`：本地地址错误，供应商调用 0，已保留失败；
   原临时容器状态没有持久保存，不能伪称恢复了该 TaskId。
3. `agent-feedback-tb57-live-v2-20261001`：6/6 请求完成结算，input 54,868、output 930，
   unknown=0。实际发送的第 1 次请求不含失败，第 2–6 次包含真实失败标记；
   TaskId 始终为 `bdce9bdf-c880-4792-9ca5-a3227f13ca54`。没有应用修复，窗口预算结束。
4. `agent-feedback-tb57-resume-20261001`：恢复上述同一 TaskId、checkpoint、workspace
   和原 grant，不续期不扩权。3/3 请求结算，input 56,562、output 1,049，unknown=0。
   agent 自行提交 `edit.patch`，将初始化串行化；实际文件 SHA-256 变为
   `4e9830f70838e72c3fe36c49cee116304078469de147c7b50b414a195193c4b3`。
   但 Workspace 提交验证触发真实 ENOENT，Core 保留 Unknown 并进入 RecoveryRequired。
   此任务原围栏和原账本不清除，不重放该写入，不能报告闭环已通过。
5. `agent-feedback-tb57-fixed-io-20261001`：用修复后的 Workspace 和原未修复 schema
   另开独立回归，最多 7 决策/10 上游/500k input/65,536 output/30 分钟，已停止。
   TaskId `88a2067d-f3c6-4cb7-9b68-bcb7e7875759`，前三次完整结算 input 5,700、output 282；
   第 4 次触发默认 SSE 行长限制，保留 input 18,772、output 8,192 预约，usage unknown。
   Runtime exit 1、`provider_transport`、`task_completed=false`、Core denial=false；
   supervisor 保留 4 次 ModelStarted 计数后 failed_closed。四次 wire 均未含失败标记；
   candidate 仍为原版 SHA-256，没有应用修复。此槽未进入反馈，不能验收自主修复或
   Workspace 修复的真实模型效果。原大行正文未持久化，不能推断其事件类型、有效性或
   最终 usage；合成大行通过不是本次响应已确认有效。未知请求未重放。
6. `agent-feedback-tb57-sse2m-preflight-20261001`：显式 2 MiB 配置、同一 ELF、原版 schema
   和固定 probe 的独立容器预检完成；原失败仍为 1 成功/3 次 23505，供应商调用 0。
   此预检未执行真实模型，也未证明完整闭环。
7. `agent-feedback-tb57-sse2m-live-20261001`：用户明确批准后执行，已按新 unknown 停止。
   TaskId `7091d763-ede1-4662-ad88-2398dbf82df4`，4 次 ModelStarted/4 次上游尝试；
   前三次均 `response.completed`、standard，完整结算 input 5,782、cached 1,536、output 319。
   第 4 次累计收到 4,729,313 bytes，未完成行达到 2,112,871 bytes，超过显式 2 MiB 上限，
   `sse_line_bytes_limit`，无终态/usage；保留 input 10,523、output 8,192 预约。
   relay 本地拒绝后续请求一次（423），没有第 5 次上游；关闭后 active_calls=0，容器已退出。
   Runtime exit 1/failed，`task_completed=false`、`approval_denied=false`，checkpoint 已持久化。
   三次工具均为 capability.manage（搜索、加载 process.run、重复加载已有 fs.list）；
   没有 schema 读取或修改，候选 SHA-256 仍等于原版，工作区/进程 effect journal 为空。
   四次最终 wire 都不含两个失败标记，supervisor 未执行回合后 probe，未进入真实反馈。
   第 4 次确实是 `decision_budget_finalization` 轮，工具 surface 为空；这是定位线索，
   不是“收尾导致大行”的因果证明。无大行正文，不能判定其事件类型、有效性和真实扣额。
   2 MiB 配置没有解决实跑问题，本最小自主闭环仍未通过。数值和源文件摘要见
   [派生证据](AGENT_FEEDBACK_SSE2M_LIVE_20261001.json)。

各原记录保留在忽略目录 `target/<identity>/`。API 诊断只记录最终 wire 中的布尔标记，
不存提示正文或凭据；不是用缓存命中推断因果。token 等价价格仅为用户先前给定报价，
不冒充 10 月重新核实的收费表或 Plus 账单。

## 后续本地验证（不追加模型请求）

`agent-feedback-tb57-candidate-verify-20261001` 对上方第 4 项 agent 自行生成的
`4e9830f7…` 文件作独立只读检查：四 worker 全成功，`idx_items_order(order_id)` 正确，
源文件 SHA-256 未变，容器清理 exit 0，供应商调用 0。原 Runtime/Core 状态未挂载，
原 Unknown/RecoveryRequired 未结算；此结果证明该候选解决最小反例，不证明原任务闭环完成。

`agent-feedback-tb57-telemetry-preflight-20261001` 使用带无正文诊断的当前 relay，
显式 2 MiB 的独立预检再次重现原版 1 成功/3 次 23505，供应商调用 0；没有真实模型。
可复核材料汇总见 [本地证据 JSON](AGENT_AUTONOMY_LOCAL_20261001.json)。

`agent-feedback-tb57-shape-preflight-20261001` 验证新增最终请求形状诊断后的 relay 与
同一夹具，仍为 1 成功/3 次 23505、供应商调用 0。新收据仅记录工具数、允许列表内的
tool_choice/推理强度、store 布尔值及是否显式请求加密推理字段，不存工具名或提示。
“显式请求”不代表响应中该字段一定存在，也不代表缺省不返回该字段。
其后补齐首次失败输入的接线，经本地 adapter 命令回归验证；未追加真实模型验证。

## 零供应商行为验证

- 使用真实 Runtime/SimpleContextEngine 和真实失败文本，完整反馈到下一次 ModelRequest；
  冷恢复保持原 goal 和 TaskId，普通 final 不完成任务，continue 不重复接纳反馈。
- 监督回归覆盖同任务恢复、跨任务拒绝、累计预算、失败计数、固定 probe 变更拒绝。
- 实际生产 Workspace 在 NTFS/WSL：修复前 `Unknown`、目标已经改变；修复后 `Applied/Durable`。
- Unix 回归：错字节以及相同字节但不同 inode 都继续拒绝，保留身份和内容检查。
- Windows Workspace 118 单测、5 条 abrupt-prepare 集成、3 条 disk-full 集成通过；
  agent-tui 107 单测、2 条真实二进制启动集成通过。Unix 两条 post-replace 定向检查通过。
- Windows Python relay/pilot/feedback 最新共 63 项：62 通过、1 POSIX 专属项跳过。
  WSL/Ubuntu 同组三个测试模块 63/63 全通过（包括 POSIX SIGINT watchdog）。
  合成与实际观测同大小的有效 SSE 行在默认配置下拒绝、显式 2 MiB 下传递并完整结算；
  超行长（含无换行终止）、总响应超 8 MiB 均冻结，下一请求 423、预约保留。
  收据不含合成响应正文；没有原第 4 次响应的内容或使用量证据。
- 合成大 `item.encrypted_content` 事件：默认上限仍冻结，显式 2 MiB 完整结算并只记录
  字节大小；缺事件分隔符的串联 JSON 仍报 malformed、冻结并保留预约。任意未知类型值
  和字段名不进入诊断；最多扫描 128 个字符串、每数组最多 64 项，并明确记录截断。
  该字段大小是解码字符串的 UTF-8 大小，不是精确 JSON 序列化字节归因。
- 首次输入包含完整真实失败，restore 输入也保留该失败；超 12,000 字符明确标为截断，
  保留首 8,000/尾 4,000。该输入进入公共 headless 命令的 user 正文，不改变 system 或权限。
- 本轮新增供应商调用 0。fmt、受影响三 crate 的 all-targets clippy 和文档结构检查通过；
  这些不是完整 workspace CI 或长期自主质量验收。

本轮实际命令（Windows/PowerShell，Unix 项明确列出）：

```text
python -B -m unittest scripts.tests.test_terminal_bench_relay scripts.tests.test_terminal_bench_pilot scripts.tests.test_terminal_bench_feedback_loop
cargo test -p agent-runtime --test turn real_tb57_failure_reenters_context_on_the_same_task_after_final_and_restore
cargo test -p agent-workspace
cargo test -p agent-tui
cargo fmt --all -- --check
cargo clippy -p agent-workspace -p agent-tui -p agent-runtime --all-targets -- -D warnings
python -B scripts/doc_consistency.py
git diff --check
wsl -d Ubuntu -- bash -lc '/mnt/d/Users/Ye_Luo/APP/context-agent-prototype/target-debian12-agent-feedback/x86_64-unknown-linux-gnu/debug/deps/agent_workspace-8994a551b7e3dc63 post_replace --nocapture'
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B -m unittest scripts.tests.test_terminal_bench_relay scripts.tests.test_terminal_bench_pilot scripts.tests.test_terminal_bench_feedback_loop'
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_feedback_regression.py --name agent-feedback-tb57-sse2m-preflight-20261001 --max-sse-line-bytes 2097152'
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_feedback_regression.py --name agent-feedback-tb57-telemetry-preflight-20261001 --max-sse-line-bytes 2097152'
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_feedback_regression.py --name agent-feedback-tb57-shape-preflight-20261001 --max-sse-line-bytes 2097152'
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/verify_agent_feedback_candidate.py --candidate target/agent-feedback-tb57-resume-20261001/agent-schema.py --sha256 4e9830f70838e72c3fe36c49cee116304078469de147c7b50b414a195193c4b3 --name agent-feedback-tb57-candidate-verify-20261001'
```

两次检查调用已纠正：Runtime 测试初次带 `--exact` 未匹配模块名，实际执行 0 项，去掉后
明确执行目标 1 项并通过；`cargo test -p agent-tui --lib` 因该包无 library target 拒绝，
改用上列包级命令并通过。没有将这两次调用当作验证成功。

读取覆盖：本轮读取了反馈 runner、probe 和监督测试，完整检查 relay 的响应接收、
结算与冻结路径；Workspace commit/reopen、headless task identity 和直接相关测试为
局部源码读取与执行验证，未宣称仓库整体源码审查。

## 用户已授权的新模型窗口

2026-10-01 用户明确回复“同意”，身份 `agent-feedback-tb57-sse2m-live-20261001` 已创建并启动；
本窗已按上方第 7 条的新 unknown 停止。启动前再次核对 ELF 和 probe 与预检摘要相同。
只在 relay 中显式选择 2 MiB 单行上限，总响应仍 8 MiB；不把旧 unknown 请求迁入新窗。
原未修复 schema、probe、镜像和 ELF 沿用预检摘要。新窗创建独立 Runtime TaskId，随后
每次反馈沿用该窗同一 goal、workspace、checkpoint 和 TaskId；不会清除旧任务的
RecoveryRequired 或未知预算。只授权 `api/schema.py` 写入（每次至多 65,536 bytes）及
固定 `python3 /opt/context-agent/verification/probe.py`（最多 8 次），有效期从新窗启动起
30 分钟；创建新 grant 不等于续期旧 grant。

预算：7 模型决策（每段最多 4）、10 上游尝试、500,000 input、65,536 output，
每请求 output cap 8,192、无 408 重试，模型监督最多 30 分钟。环境准备另有最多
900 秒 readiness 等待；准备阶段无模型调用。仍走此前 Plus/standard 接入，实际
账户扣额未由 relay 保证。任何 usage unknown、未结算或权限拒绝即停；probe PASS
只报告本最小案例通过并等待操作员，不等于持久任务完成或完整 Terminal-Bench 成绩。

获批后已实际启动的命令：

```text
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_feedback_regression.py --name agent-feedback-tb57-sse2m-live-20261001 --execute-model --max-decisions 7 --rounds-per-turn 4 --max-sse-line-bytes 2097152'
```

本次执行后只更新派生回执与入口文档，没有扩大接收上限、追加供应商请求、重放未知
请求或修改题目应用。原始 `target/<identity>/` 收据、事件流与 checkpoint 保留。
下一本地调查聚焦收尾请求/Responses 接收形状及重复 capability loading；先形成可
复核的数值诊断与零供应商反例，再决定模型复测方案。当前没有下一供应商窗口授权。

## 下一诊断窗口候选及授权执行

2026-10-01 用户明确回复“批准此限定窗口”。已核对下述候选、全部源文件及 ELF
摘要一致，按冻结候选命令启动 `agent-feedback-tb57-diagnostic-live-20261001`。
本窗已按公开 probe PASS 停止，7/7 用量结算，详细结果见上述执行回执。
候选 JSON 保留开窗前状态，不改写其已批准摘要，不自动追加预算或关闭持久任务。

新身份 `agent-feedback-tb57-diagnostic-live-20261001`。当前源文件摘要、夹具摘要及
可执行命令已固定到 [候选 JSON](AGENT_FEEDBACK_DIAGNOSTIC_PROPOSAL_20261001.json)，
SHA-256 `b9e6c964cc2bf7c97ec5c48eae228649e7bd8ff752b83b4623d5853bc0a2a080`。
执行前仍需核对当前源码和摘要一致；没有从共享树中的授权文字推导本窗授权。

保持显式 2 MiB 行长、8 MiB 总响应、既有 gpt-6-luna/max/standard/Plus 接入。
总额仍为 7 决策、10 上游尝试、500k input、65,536 output、每次 output 8,192，
模型监督最多 30 分钟；夹具 readiness 最多 900 秒，无供应商请求。改为单段最多
7 决策，减少短段内强制收尾占用；不增加总决策。首次请求接收真实 baseline 失败数据，
期望能观察 agent 自己读取、修改和验证，以及大行真实事件形状，未宣称质量会提升。

另开独立未修复 workspace/TaskId，窗内反馈和恢复保持该 TaskId，不导入旧 unknown。
两个窄 grant 只允许 schema 写入至多 65,536 bytes 和固定 probe 最多 8 次，创建起
1,800 秒到期，不续期旧 grant。任一 unknown/未结算、Core denial/RecoveryRequired
或预算耗尽即停；公开 probe PASS 只等待 operator，不等于持久完成或官方分数。

## 后续长期验收

最小案例通过后再验证有界长任务：多次真实失败/修复与独立检查、冷恢复后同任务继续、
上下文增长时关键信息可用、重复工具发现和无实际交付的停滞识别，以及权限/额度/unknown
停点。长任务可以在明确授权窗内连续执行；不能以无穷重试或清除恢复围栏冒充自主能力。
当前还未达到完整长期自主验收，也不从旧 V5 报告自动继承付费预算。
