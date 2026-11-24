# 任务工具需求与首次模型调用前的指令持久性

2026-10-01，按用户持续顺序监督的授权，完成当前两个切片：任务级验证工具需求的
生产入口，以及新指令在第一次模型调用之前的持久保存。零供应商反例、生产接线、
双平台验证和真实模型新建/冷恢复均已执行。本轮真实供应商 9/9 完整结算，
unknown/预约/Core denial 为 0；没有人工修改题目候选或重放旧 unknown。

## 观察与改动

### 验证工具反复发现/加载

原 `capability.manage load` 的内置工具状态是回合内租赁；内置目录与动态 capability
checkpoint 是不同边界。重复冷启动会从默认目录开始，不能把动态 capabilities=[]
解释成所有上下文丢失。已有任务拥有的 TaskToolRequirement 能在每次普通决策前
从当前目录重新加载必要 schema，并受 TaskAnchor/Runtime 的同一需求与预算投影控制。

新本地 headless 参数 `--task-require-tool=<name>` 只随新 `--task-goal` 使用。
名称/条数沿 contracts 的 96 字符/32 项上限校验，重复项拒绝；restore 不允许重新
声明这组需求，恢复使用任务已保存的 whole-set CAS 结果。
main 通过既有 RuntimeHandle.replace_task_tool_requirements 接线，没有新目录或调度器。

该参数声明 MustSurface，不启用被禁用的 capability，也不产生 Core grant。
真实二进制测试验证 process.run 在首次及冷恢复首次请求前出现，shell.exec 不被
顺带加入；另用实际 Core 拒绝验证“已声明 process schema、但无 grant”仍不可执行。
首次测试先因入口尚未支持参数失败，接线后通过。

这项入口是 opt-in。固定 schema/probe 回归通过 `--task-probe-surface` 声明唯一
process.run 需求；恢复 argv 不带新 task-goal 或需求声明。默认其他任务不永久 pin 工具。
预算文本收尾仍允许原契约中的无工具模式，不将所需工具错误转为额外执行权。

### 首次模型调用在飞时丢失新指令

实际二进制 + 本地门控 HTTP 模型先复现：首个请求已进入 provider、尚无任何工具或
普通 final，此时终止进程没有 checkpoint。普通回合结束的上一阶段保存不能覆盖
这一时间段。

新增 RuntimeHandle.enable_durable_turn_admission 作为 host 本地配置；SDK 默认保持
可选/临时语义，retained headless 生产路径默认启用。该配置不是模型工具、授权、
任务真相或 checkpoint 内容；恢复 host 自己启用，不从外部正文恢复配置权限。

新指令完整 ingest/维护成功并安装到既有 TaskRecord/TaskDirective 后，RuntimeActor
以 `DirectiveApplied` 债沿现有安全点保存，保存 durable 后才回复接纳并启动模型。
checkpoint prepare 使用现有操作通道/relay；旧 idle GC 占用通道时仅停车同一 Actor 的
接纳尾部，不覆盖旧 owner，不创建第二调度器。旧 artifact 的 ack 不得退休新指令债。
保存失败进入恢复围栏，不发送模型请求。headless deadline 也覆盖接纳等待，超时
请求取消，不把取消请求当作清理已完成。

实际终止复验通过：恢复同一 TaskId，`--continue` 的新模型请求仍含完整原指令，
任务没有持久关闭。两个实际 SimpleContextEngine 门控反例分别覆盖空闲通道和旧
idle GC owner：接纳回复等待存储；status/cancel 仍在期限内响应；取消后的迟到 relay
不启动模型；随后显式 continuation 能取回超出 preview 的完整指令。

## 两个真实窗口

| 身份 | 新决策/请求 | 结果 |
| --- | --- | --- |
| `agent-feedback-tb57-tool-demand-live-20261001` | 6/6，上限 7 | agent 自行读、改、运行固定 probe；独立四 worker 全通过 |
| `agent-feedback-tb57-tool-demand-cold-20261001` | 3/3，上限 3 | 原 TaskId/原 grant/原 workspace，文件不变；模型自己运行 probe，独立检查通过 |

TaskId 两窗相同：`36e9b3ad-af26-4622-9409-cb822bc15b8e`。
process.run 在两窗的首次请求均已提供，模型没有 capability.manage 调用；cold 的
预算收尾轮按既有规则不提供工具。仍有 fs.list/fs.read 重复，本轮不证明完整效率优化。

累计 input 74,295、output 1,909，9 次全部 `response.completed`；unknown/预约为 0。
Core 8 个操作均 terminal，其中一次 Applied/Durable，七次 completed_value。
agent 候选 SHA-256：`b77fcbe921ee271fe1e19374330e329bba576ebdc34f8da51e55eae25372cc09`，
cold 前后相同。两个窗口均按公开 probe PASS 等待 operator，task_completed=false。

每窗沿用既有 10 上游尝试、500k input、65,536 output、每请求 8,192 output、
30 分钟和两个窄 Core grant；续跑没有延长旧 grant 或刷新次数。SSE 单行 2 MiB、
总响应 8 MiB、无 408 重试。价格没有重新核实，不从 token 记录推导 Plus 实际账单。

命令分别使用已有 WSL Harbor venv：

```text
run_agent_feedback_regression.py --name agent-feedback-tb57-tool-demand-live-20261001 --execute-model --max-decisions 7 --rounds-per-turn 7 --max-sse-line-bytes 2097152 --task-probe-surface
run_agent_feedback_regression.py --name agent-feedback-tb57-tool-demand-cold-20261001 --resume-from target/agent-feedback-tb57-tool-demand-live-20261001 --execute-model --max-decisions 3 --rounds-per-turn 3 --max-sse-line-bytes 2097152 --task-probe-surface
```

## 验证与限制

- Windows TUI 109 单测、真实二进制 6 条（startup 5、inflight 1）通过。
- Debian 12 Linux 真实二进制同 6 条通过，离线构建，本地假模型，不调用供应商。
- Runtime failure_resume 15 通过、1 已有 endurance 控制项忽略；含两条新门控取消回归。
- Windows Python 64 通过、1 POSIX 跳过；WSL 65 全通过。
- 受影响 runtime/tui all-targets clippy、全仓 fmt、文档/diff 检查完成；完整 workspace CI 未运行。

测试夹具曾因 timeout=20 违反已存在的 30..660 参数范围而未到 provider；改为 30 后
明确复现无 checkpoint。预览不是全文，门控测试也改用 body_ref/bytes 和下一请求
完整文本判断，不能把截断预览当丢失。无 grant 模型夹具的预算收尾已改为普通 final，
没有将先前夹具 panic 的退出当成干净验证。

[数值证据](AGENT_TOOL_DEMAND_ADMISSION_20261001.json) 包含源文件摘要、逐窗 TaskId、
工具顺序、首次 surface、Core 终态和原始回执 SHA-256。live 原始字节在 cold 续跑前
保存到 `target/agent-feedback-tb57-tool-demand-frozen-20261001/`。
上一 ELF 已保存在 `target/agent-feedback-foundation-20261001/previous-agent-tui`，
SHA-256 `d77589f231a5d9f18df1d45cae6f49b0d1382b6cfa5ee20d234651cfb861bb32`。

本轮没有实际供应商在飞时杀进程的付费测试，不能证明那类请求没有未知用量；
也未覆盖所有工具副作用在飞时的崩溃、机器掉电或跨数小时资源压力。现有未知效果
恢复和供应商账本仍保留原围栏。下一阶段进入更多实际失败类型、上下文增长和有界
长任务，区分重复读取、工具目录生命周期与真实上下文证据缺失。
