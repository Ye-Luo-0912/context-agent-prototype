# SSE 真实分支与两类服务修复后的冷恢复

2026-10-01。按用户连续推进及可恢复操作无需重复询问的授权，完成两个有界验证。
基线仍为 main `50bccd2086bb7a6cce6adb7638635bb74440f027` 的共享工作树，未提交/暂存其他改动。
上一阶段完整服务修复见 [SSE 接收修复及服务闭环](SSE_REASONING_REPAIR_20261001.md)。

## 单请求真实 SSE 分支

新增 `scripts/terminal_bench_pilot/probe_sse_compaction.py`。它使用同一
EasyCLI loopback/gpt-6-luna/Responses/max/standard 路由；新请求无工具、store=false，
不发送应用源码，仅发送一个有限诊断输入。仅本窗口的行门槛为 4,096 bytes；
生产 service 的 2 MiB 行配置和 8 MiB 总响应上限不变。
最多 1 请求、16,000 input/2,048 output、上游 180 秒、重试 0。

实际命令：

```text
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/probe_sse_compaction.py --name sse-compaction-live-20261001 --execute'
```

结果为 `pass_real_compaction`，1/1 请求完整结算，input 371/output 35、unknown=false、预约 0。
完整原始 `response.completed` 行为 4,121 bytes，其中 reasoning.encrypted_content 为
1,464 bytes；移除一次后行长 2,634 bytes。文字 marker、终态及用量保持，观察到 standard。
新增 `max_compacted_sse_line_bytes` 数值诊断，不保存响应正文或加密字符串。

这验证了真实供应商字段经过兼容处理的生产路径。它通过降低独立诊断门槛触发，
不是原 2 MiB 故障的自然复现，不能用它回填旧 unknown、确认旧超限字段，或证明异常的上游根因。

## 服务任务冷恢复

`run_agent_service_regression.py` 增加 `--resume-from`：只允许来源为已停止、
所有供应商请求结算、公开 probe PASS 且任务仍开放的隔离 service 目录。
验证事件摘要、typed session TaskId、checkpoint_saved、应用产物和 probe 摘要；
unknown/预约、身份不一致、迟来的文件修改、probe 改变、原窗口未停止或符号链接均拒绝。
恢复和 Core fencing 仍由既有 Runtime/CheckpointStore/权限 gate 处理，harness 不清除它们。

来源为 `target/agent-service-tb57-ssefix-live-20261001`。
新身份复制原 workspace、runtime-state 和原 events 前缀到新目录；原目录不被续写。
新数据库从同一冻结 dump 重建，沿用模型自行生成的 schema/main 两个产物。
恢复同一 TaskId：`23c361ce-ae33-4890-8c46-2a74b40e0282`。

新窗口最多 3 决策/4 请求、200,000 input/24,576 output、每请求 8,192、30 分钟。
仅新建 `service-cold-fixed-probe` ProcessExecution grant、最多运行 2 次；没有应用写 grant，
所有应用文件逐个只读挂载。原 grant 不更新；通过后不消费剩余额度。

预检命令与实际结果：

```text
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_service_regression.py --name agent-service-tb57-cold-preflight-20261001 --resume-from target/agent-service-tb57-ssefix-live-20261001 --max-decisions 3'
```

`cold_service_artifact_verified_no_model_calls`，供应商 0、清理 exit 0；四 worker 成功，
queue p95 0.634 ms、六类边界一致。

实际模型窗口：

```text
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_service_regression.py --name agent-service-tb57-cold-live-20261001 --resume-from target/agent-service-tb57-ssefix-live-20261001 --max-decisions 3 --execute-model'
```

`supervision_finished`，2 决策、2/2 请求为 response.completed 并结算：
input 26,485/output 210/cached 0，unknown=false、预约 0，清理 exit 0。
真实 runtime_restored 由原 run `a24e15c5…` 链接到新 run `4a32dd36…`，TaskId 不变。
新事件只有一次 process.run，模型直接运行固定 probe，无工具发现/加载和应用修改。
监督器独立 probe 四 worker 成功、queue p95 **0.694 ms**、冻结数据和六类边界一致。
原两个模型产物在冷窗口前后字节相同；原目录选定的状态、workspace、events、监督回执
及 grants/provider/result/preflight 共 **73 个文件**摘要不变，原 events 是新日志的逐字节前缀。
新 checkpoint 保存成功，task_completed=false，等待 operator。

这补足了“两类服务修复后的同任务冷恢复再验证”。不是新正式 Harbor 迁移成绩，
也不是跨数小时压力、供应商在飞 kill 或全部副作用崩溃恢复验证。

## 定向验证与证据

Windows 和 WSL 分别实际执行 relay 32、service resume guard 6、feedback loop 9，
各 **47/47** 通过。恢复 guard 测试覆盖 unknown/预约、事件/产物漂移、身份或保存状态错误、
probe 改变、活动来源和越界目录；这是入口负例，不冒充真实进程恢复。
`git diff --check` 通过；没有修改 Rust 源码或重跑 workspace/远端 CI。

原始证据位于上述三个 target 新身份目录；派生事实和摘要见
[JSON 回执](SSE_AND_SERVICE_COLD_20261001.json)。原旧 unknown 与冻结证据保持。
