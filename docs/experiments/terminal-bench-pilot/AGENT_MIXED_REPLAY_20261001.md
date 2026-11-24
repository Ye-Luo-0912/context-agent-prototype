# 完整混合事务重复重放的同任务监督

本片按 NEXT_TASKS 继续，模型自行修迁移，操作者只提供真实故障和独立检查。
共享树保持 main/HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027` 的现有未提交改动。
读取当前 runner、固定 binlog probe、反馈入口与本片捕获/检查代码；不是全仓源码审查。

**2026-10-02 最终状态：本片有界混合事务重复重放验收通过。** 新10/10结算，同任务模型
自行修复；同候选两次独立PASS，三次只读冷复验及三次原删除/重挂回归均PASS，旧迁移
回归PASS，所有本窗容器已清理。长期目标未完成，后文“已启动/待收取”是开窗时点。

## 新检查与实际失败

来源是上片只读确认结束的 `agent-online-tb56-delete-cold-live-20261001`，模型候选
`8194fff8ca525f7ff53644d5b7166ac10b4826182709ddafaaf7103fb30c55b5`，TaskId
`51020c70-3428-4553-8dc8-46048c68ead6`，83个决策、账本已结算、checkpoint仍开放。

新增只读 `agent_mixed_replay_probe.py`，使用既有100k订单/200k明细夹具、真实MySQL/PG。
先按模型现有快照初始化目标，再从实际binlog捕获一笔已提交事务：4个WriteRows、
4个UpdateRows、1个DeleteRows、1个Xid，包含JSON/BOOLEAN更新、订单插入、明细重挂、
主键移动、临时父节点删除与保留明细。没有启动在线复制线程，隔离整段重放语义。

整段operations每次deepcopy后交候选执行，三次执行必须六表流式hash/数量相等，旧明细
主键及已删除父节点不存在。再执行一笔“有效修改user2→非法订单FK”的负例，预期23503
并保持整个目标指纹不变；不能仅检查行数或无变化的重复操作来证明事务回滚。

`agent-online-tb56-replay-preflight-20261001` 供应商调用0，捕获实际Xid54/9个候选操作。
首次应用六表内容/数量全等；第二次重放触发23505，order_items新PK60000001已存在。
重放首先通过INSERT重新创建旧身份，再UPDATE到已存在的新身份冲突。失败重复事务
完整回滚，目标仍等于第一次结果。此片幂等边界未通过，旧BOOLEAN/JSON更新双重重放
的PASS保持，但不能替代混合事务。原始baseline、清理和来源摘要位于对应target目录。

## 同任务限定窗口

`agent-online-tb56-replay-live-20261001` 已启动，沿原TaskId、任务目标/检查点/累计历史；
只写api/migration.py<=128KiB，固定probe模型最多10次。21决策/30请求/1.5M input/
196,608 output/每请求8192/30分钟，要求同一候选连续两次独立PASS；unknown、Core拒绝
或恢复失败即停，不自动重放旧不确定副作用。此前83决策与所有已知用量保留，本TaskId
新增上限104决策、input3,109,961/output271,367；不是会员或全会话额度。

```powershell
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_online_migration.py --name agent-online-tb56-replay-live-20261001 --resume-from target/agent-online-tb56-delete-cold-live-20261001 --workload replay --required-passes 2 --execute-model'
```

runner/监督均使用实际摘要执行入口与兄弟导入路径，replay JSON按migration固定协议校验。
源账号无RELOAD，验证和依赖只读，SSE单行2MiB/总8MiB不变。未知账本、Core权威和
OperatorClosureOnly不变；普通final/独立probe PASS不是持久完成授权。

## 已执行验证与限制

Windows本片/feedback/admission/delete/service定向43项中42通过、1平台跳过。
零供应商预检完整执行且清理所有本窗容器/网络，来源逐文件摘要未变。真实窗口结果
已收取；以下记录实际结果。Redis故障或小时级资源测试未运行，不虚构任何通过/费用。

## 模型修复与同任务回执

模型自行改 `_apply_transaction`：UPDATE按binlog顺序单独执行；若主键已在目标移动完成，
删除重复INSERT重建的旧身份，再刷新已存在的新身份，不删除重插最终行，以保留引用。
否则执行普通按旧键UPDATE。没有操作者提供迁移代码或修改目标数据获取通过。
候选SHA `700932052cefc923716ca1268eebf2441871a15f8ee6176098e3e007a54f3e45`。

新窗实际10/10全部结算，input277,583/cached20,992/output12,496，unknown/预约/活动调用0。
两个回合7/3决策，TaskId保持，两个checkpoint保存、无Core拒绝、任务未持久关闭。
同候选两次独立PASS，每次都真实捕获四WriteRows/四UpdateRows/一DeleteRows/一Xid，
整段三次应用六表全等、旧身份和临时父节点缺失；早期有效user写入后的晚期23503 FK
失败拒绝且目标完整指纹不变。失败初始23505/已回滚状态仍冻结保留。

工具统计capability.manage1、fs.list1、fs.read4、search.grep1、patch1、process3；一次错误
搜索续页参数被拒绝并提供纠正提示。这是工具参数使用问题，未放宽旧cursor所属边界。
模型跨度354.178秒、prompt估计峰值31,052、compacted_exchanges0、SSE最大66,655bytes；
不能由本窗推断硬压缩问题或小时级长期稳定性，也不把cached值当供应商降本因果。

## 2026-10-02 冷复验及原场景回归

`agent-online-tb56-replay-finalcheck-20261002` 无应用写grant、全文件只读、供应商0，三次
独立新进程捕获/整段三次重复应用/旧键/晚期失败回滚全部PASS；旧快照、BOOLEAN/Unicode
JSON双重重放及完整目标/缺行切换正反例PASS。

`agent-online-tb56-replay-deletecheck-20261002` 同样只读/供应商0，以最终候选运行三次
100k订单/200k明细、真实Redis和三个生产router客户的持续删除、重挂、主键变化检查，
六表/未触及seed指纹/commit推导行数/旧键/客户/FK/排空和leader释放均PASS。
全部本窗容器和网络清理exit0，旧来源逐文件摘要保持。完整回执和指纹见
[派生证据](AGENT_MIXED_REPLAY_20261001.json)。

累计同TaskId93决策、16回合、15次实际冷恢复，input1,887,544/output87,255。本片达到
上述验收后停止扩张；只验证一个实际混合事务形状，任意交错/崩溃后的已存在目标重放
和Redis故障仍未验收，下一片先验证复制/协调故障边界，再安排小时级资源压力。
普通final和probe PASS不替代Core持久完成权威，长期目标仍active。

## 最终本地检查

混合replay/delete/source admission/feedback/service resume/relay/pilot共105项：Windows
103通过/2平台跳过，WSL105/105。文档一致性与git diff --check通过。未改Rust生产代码，
没有将定向Python或此诊断夹具PASS当作全仓CI或正式Harbor分数。
