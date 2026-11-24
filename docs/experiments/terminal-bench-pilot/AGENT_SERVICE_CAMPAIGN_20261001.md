# 同任务两类真实失败：可复核方案与零供应商预检

**执行更新：** 用户对固定候选明确回复“确认”，工具通道恢复后再次要求继续。
已核对候选 SHA-256 `9367dc0c1ff34831c08699b621d280aff9e7d682db462171415cf530e429abf0`、
全部 source/binary 摘要一致，按原命令启动 `agent-service-tb57-live-20261001`。
保留候选 JSON 的开窗前状态及摘要；实际结果将单独收取。下方拒绝/尚未启动为此前时点。

2026-10-01，选定已有 TB57 的初始化竞态和后续 fulfillment queue 延迟失败，
用于进一步观察同一 agent 任务在不同失败及上下文增长后的持续推进。
真实模型窗口尚未启动，供应商调用 0。自动审批审查拒绝了启动命令，理由是新服务
payload、两文件写入及显著扩大的预算没有得到明确授权；不换路径绕过拒绝。

## 已完成的本地准备

原始 API 从固定题目镜像与冻结 TB57 agent.patch 重建，独立目录
`target/agent-service-seed-20261001/api/`。patch SHA-256 为
`b62b43921595c5094925dab00bcc3998bdfd87718e08d5698729cb3a57fe05fe`；
schema 与此前原版 `daa4aa91…` 完全一致，main 的 Git blob identity 与冻结 patch 的
`4a7b860` 相符。没有安装人工修复。冻结 pg.dump 在独立新 PostgreSQL 容器恢复，
源文件 SHA-256 `8c69aed6f0a5a2d827c85fd1ca07cab31b047dcdef5c081f37592d6b5bb53fc1` 不变。

`agent-service-tb57-preflight-20261001` 的实际结果：

- startup：四 worker 为 1 成功、3 次 SQLSTATE 23505。
- queue：p95 55.191 ms，超过 20 ms；冻结数据的输出与原聚合定义一致。
- 六类语义检查均一致：空集、单队列、全部状态/并列、时间极值变化、状态移动、删除状态。
- 供应商调用 0，容器清理 exit 0。

另一个身份 `agent-service-tb57-staging-preflight-20261001` 只验证检查器的阶段接线。
它在完成原版反例后，安装此前 agent 自己生成的 schema（SHA-256 `b77fcbe9…`），
不修改原 main，也不调用模型。startup 随后通过，queue p95 54.562 ms 仍失败，
说明 startup 通过后会如实暴露下一类失败。该模型产物只用于这个一次性检查器
验证身份，真实 campaign 仍从原未修复 API 开始。不是人工修题成果或 agent 新成绩。

新检查器是固定输入，脚本摘要固定；相同 TaskId 上的检查失败以外部数据回送。
Main 的其他接口语义与 schema 定义都必须保持；queue 检查用原聚合含义作参照，
未把已有人工优化 SQL 或补丁提供给模型。性能检查直接调用端点函数及真实数据库，
不是新的正式 Harbor 全迁移或 HTTP 流量成绩。

Python relay/pilot/feedback 定向测试 66 项：65 通过、1 POSIX 专属项跳过。
新服务 profile 只声明两个可写文件、单文件 patch、固定 probe，其他辅助 API 文件
既无写 grant，也在容器中只读挂载。裁判和冻结 dump 只读。

## 外部实跑范围（待明确批准）

身份 `agent-service-tb57-live-20261001`，最多 21 模型决策，分段最多 7，最多 3 个
反馈回合；全任务共用一个 Runtime TaskId/workspace/checkpoint/relay 账本，不按回合
获得新预算。上游最多 30 尝试、1.5M input、196,608 output、每请求 output 8,192、
模型监督 30 分钟；准备 readiness 最多 900 秒，准备阶段零供应商调用。

只允许写 `api/schema.py` 与 `api/main.py`（每次至多 65,536 bytes，两个独立窄 grant），
只执行固定 `python3 /opt/context-agent/verification/probe.py`（model grant 最多 12 次）。
grant 创建起 30 分钟到期；不续期旧任务，不重放旧 unknown 或清除恢复围栏。
沿用既有 EasyCLI Plus/gpt-6-luna/Responses/max/standard，SSE 单行 2 MiB、总响应 8 MiB、
无 408 重试；任一 unknown/未结算、Core 拒绝/RecoveryRequired 或额度边界即停。

会向外部模型发送原 API 源码及有界失败观察；数据库 dump 保留在本地容器，
不会作为请求正文上传。原权限较此前 schema-only 窗口增加一个 main 文件，本任务
总体模型/请求额度也扩大，因此自动审批要求这一次明确授权。

[候选 JSON](AGENT_SERVICE_CAMPAIGN_20261001.json) 记录 source/binary/fixture 摘要、
预算、权限、实际预检摘要和完整命令。获批后仍先核对摘要一致，按固定方案执行。
当前 live 目录不存在，拒绝没有产生供应商调用。
