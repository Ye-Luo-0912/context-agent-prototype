# TB56 派生迁移故障的有界同任务反馈窗口

2026-10-01。用户要求开始下一项有界长任务；已完成零供应商夹具验证并启动
`agent-migration-tb56-live-20261001`。仍基于 main `50bccd20` 的共享工作树，未暂存/提交其他改动。

## 问题与来源

选定已有 TB56 的真实失败：受限 MySQL 账号没有 RELOAD，worker 在
`_snapshot` 的 `FLUSH TABLES WITH READ LOCK` 处返回 1227，尚未复制数据。
沿这个同一模块继续检查游标/BOOLEAN/JSON 转换、重复重放和缺行切换。
历史归因见 [TB55/TB56 比较](TB55_TB56_COMPARISON_20260930.md)，它不自动产生其他任务。

原模型产物来自固定 Harbor trial `live-database-cutover__UTsQvtu` 的 agent.patch，
SHA-256 `5218988932e3e4bcf47f02fd8c50e69326f680440c93d471ad6a7d33bcf77020`。
从原 environment 镜像复制 API 后应用原 patch，未安装此前人工修复。
原 migration.py SHA-256 为 `9e27fca99cbfd1fc20303e92adc162d95dbb3bf9f160cb3f75497f260a4a6e38`。
源码调查完整读取了 migration.py，以及直接调用的 schema、db、config、routing 相关部分；
没有把此副本当作仓库当前生产实现。

夹具使用固定 MySQL 8.0.36 镜像和原 PostgreSQL verifier 镜像，实际 image ID 在 preflight.json。
公共 MySQL 镜像通过任务独立空 Docker config 拉取，未修改用户配置或读取登录凭据。
数据库在新隔离网络/容器内创建，没有发布数据库端口或挂载用户数据库。
数据为确定性派生样本：users 1,000、products 500、inventory 500、orders 10,000、
order_items 20,000、reviews 1,000。账号仅有 fixture shop 权限及 binlog 读取权限，没有全局 RELOAD。
不是原数百万行数据库全量回放或正式 Harbor 分数。

## 检查与生产接线

新固定 probe 检查：六表所有行的规范化内容摘要与数量一致；读取两个真实已提交
users binlog 更新（BOOLEAN 与 Unicode JSON），连续应用两遍仍与源一致；
完整目标能切换，随后删掉目标一条 review，必须拒绝切换、维持 MySQL 并释放 draining。
快照和重放连接是真实数据库；切换分支的 Redis 状态使用固定 process-local probe 对象，
因此不宣称跨 worker/真实 Redis 的完整切换并发已通过。
本窗没有持续客户写入覆盖整个快照，也没有 binlog retention loss 注入。

`harbor_agent.py` 增加明确 migration profile：只有 api/migration.py 可写，固定 probe 执行。
沿既有 ContextAgentFeedbackTerminalBench/Runtime/TaskAnchor/CheckpointStore，
每段结束后的真实失败回送同一 TaskId；没有新增任务编排权威。
Core 仍验证每次写入/进程效果，模型输出与检查器结果均不能授予权限或关闭持久任务。

## 零供应商预检

`agent-migration-tb56-preflight-20261001` 真实重现 snapshot/OperationalError/1227，
供应商 0、两容器及 network 清理 exit 0。
`agent-migration-tb56-fixturecheck-20261001` 同样先重现原失败，再使用仅该预检进程
的独立 reference control 验证 reader/oracle：六表快照与重复重放全部一致，完整目标
切换与缺行拒绝的正反例通过。API 文件 SHA-256 保持原值。
reference control 位于忽略的 target 脚本，未复制到模型工作区/verification 或提供给模型；
该控制结果不是原候选通过，也不是模型修复成绩。

Windows pilot/feedback 共 38 通过、1 POSIX 跳过；WSL 39/39。
`git diff --check` 通过；没有新 Rust 源码改动、workspace/远端 CI 或冻结付费实验重跑。

## 固定预算、权限和命令

最多 35 模型决策，每段最多 7、最多 5 段；全窗共用最多 42 上游请求、
3,000,000 input/286,720 output、每次 8,192、模型监督 7,200 秒。
2 小时是上限，不预先宣称实际已运行数小时；通过后立即停止，不为消耗预算增加回合。
provider 沿用 EasyCLI/gpt-6-luna/Responses/max/standard；SSE 普通行 2 MiB、总量 8 MiB，
未请求加密推理兼容开启、408 重试 0。任一 unknown/预约未结算、Core denial 或
RecoveryRequired 即停，不重放任何旧窗口 unknown。

新 grant 仅写 `api/migration.py`、单次至多 131,072 bytes；其余 API 文件只读挂载。
只执行 `python3 /opt/context-agent/verification/probe.py`、最多 16 次；grant 新建起 2 小时到期。
probe/fixture 只读，未授予 MySQL 权限变更或其他宿主文件写入；单次 patch 只允许一个文件。
向外部模型发送这个原 API 的相关源码及有界故障观察，不上传数据库正文、账号凭据或控制实现。

```text
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_migration_regression.py --name agent-migration-tb56-live-20261001 --execute-model'
```

## 实际结果与长期目标边界

本窗完成，`supervision_finished`，两容器及网络清理 exit 0。
TaskId `51020c70-3428-4553-8dc8-46048c68ead6`，四回合分别 7/7/7/5 决策，共 26；
三次真实 runtime_restored，原 goal 和 TaskId 保持。前三次独立 probe 分别报告
snapshot/1227、snapshot/tuple indices、real_binlog_replay/bytes JSON keys；
第四次 probe 全通过。模型自身还遇到 no_exact_match 与 ambiguous_match，重新读取并
限定匹配后继续成功修改，不由监督器提供修复代码。

26/26 上游全部 response.completed 且结算：input 287,970/output 19,707/cached 0，
unknown=false、input/output 预约 0。工具调用为 capability.manage 1、context.manage 1、
fs.list 5、fs.read 13、edit.patch 6、process.run 4。
四次 session 都保存 checkpoint、approval_denied=false、task_completed=false。
六表完整内容及数量相等；两个真实 BOOLEAN/Unicode JSON 更新重复应用两遍仍相等；
完整目标切换及缺一条 review 的拒绝分支通过。
最终模型产物 SHA-256 `e7d69c00bcf1d063501c916a8a179687ac5c260d209ace9e2dde5510aacf7bcb`。

模型事件跨度 **478.367 秒**，prompt layer 估计峰值 15,771 tokens，
最大原始 SSE 行 55,624 bytes，真实大行兼容触发 0。
这证明多类失败反馈和三次同任务恢复后的持续修复；没有触及硬窗口或证明数小时资源稳定。
普通回合 final 仍不关闭持久任务，按公开 probe PASS 停止本窗，不消费剩余预算。
原始证据目录：`target/agent-migration-tb56-live-20261001/`。
[派生数值及摘要](AGENT_MIGRATION_CAMPAIGN_20261001.json)保留逐回合检查及事实边界。

用户进一步明确：目标是仓库 agent 长期自主执行任务，新窗口和预算由 Codex 自行安排。
该持续目标保持 active，本窗 PASS 不代表总目标完成。下一选定片为持续写入、真实 Redis
切换和更大工作集；先证明新失败/检查器边界，再沿同一 Runtime 权威与明确预算推进。
