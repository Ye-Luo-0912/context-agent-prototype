# 同任务真实 Redis 与持续客户写入

用户目标为仓库 agent 长期自主执行任务，本片监督 agent 修复和验证，未安装人工解题补丁。
本报告记录新的独立诊断，不改写 TB56 正式结果或先前冻结窗口。

**最终状态：本片有界在线迁移验收通过，长期目标仍未完成。** 原偶发候选的失败反例保持；
监督优化后同任务新11/11结算、两次独立PASS，再只读冷复验3/3在线PASS和全部既有迁移回归。
当前无运行中的测试容器或供应商窗口。下文“未通过/待收取”是本片先前阶段的事实。

## 触发与接线

此前模型生成的 migration.py `e7d69c00bcf1d063501c916a8a179687ac5c260d209ace9e2dde5510aacf7bcb`
通过缩减数据、直接 `_snapshot`/实际 binlog 重放及模拟 Redis 的手动进度切换检查。
本片补充此前未执行的真实 `OnlineMigrator.start/run`、真实 Redis、三个独立生产
DatabaseRouter 客户进程、100,000 源订单与 200,000 明细。源账号没有 RELOAD。

新增 `agent_online_migration_probe.py` 与 `run_agent_online_migration.py`。
检查器每次用固定只读 SQL 重建有界源库，客户事务更新六表、插入订单和明细，
只在数据库 commit 和 lease release 后记录回执。预期目标内容由冻结 MySQL 源与
切换后的 PostgreSQL commit 回执形成；六表按主键流式 SHA-256 比对，检查生成身份、
每个客户的两侧提交、零客户错误、draining/active counters 与 leader 释放。
原路由代码只读，未用人工修复作为参考实现。

每个检查进程有独立 110 秒总截止，终止整个进程组；模型调用必须给 process.run
120,000 ms，防止默认 30 秒中断此检查。已提交客户回执保存在各新窗的
`agent/online-probe-receipts/`，各回执字节数和摘要出现在 probe 输出。
真实数据库无主机端口，只在独立 Docker network 中访问，结束删除本窗容器及网络。

## 零供应商发现与启动修正

`target/agent-online-tb56-preflight-20261001/baseline.txt`：客户已提交 2,869 个 MySQL
事务、客户错误 0；65 秒观察期没有切到 PostgreSQL，迁移线程仍在运行、leader 未释放。
复制完成六表日志不代表在线切换完成。本检查进程及容器已终止，旧模型产物不变。

`agent-online-tb56-live-20261001` 的首次启动误用系统 Python，缺少 Harbor 的
`exec_as_agent`，在模型启动前退出；供应商调用 0，三个容器/网络清理 exit 0，
原来源证据逐文件摘要未变。其客户循环到 1,000 次即结束，被单列为夹具限制，
没有把该次提前结束作为独立迁移质量结论。新检查将每客户上限延至 2,000 次，
覆盖观察期，并在 runner 入场前检查实际 Harbor 能力。

## 同任务续跑预算与入场

来源 `target/agent-migration-tb56-live-20261001`：26/26 请求全结算、unknown/预约/活动调用 0，
容器和网络均停止，原 event 摘要、TaskId、开放终态、checkpoint、只读依赖及固定夹具一致。
runner 拒绝 unknown/预约/活动调用、事件或依赖漂移、关闭任务、Core 拒绝及未清理来源。
只复制到新目录，保留原字节与原授权。Runtime 仍是任务权威，检查结果不是持久完成授权。

新身份 `agent-online-tb56-live-r2-20261001` 恢复 TaskId
`51020c70-3428-4553-8dc8-46048c68ead6`；预算 21 决策、30 上游尝试、1.5M input、
196,608 output、每请求 8,192 output、30 分钟。加上本 TaskId 已结算历史为最多
47 决策/56 尝试，input 1,787,970/output 216,315（实际旧用量 + 新窗上限），
这不是全会话预算或会员总额度。新 grant 仅写 migration.py <=128 KiB 与固定 probe
最多 10 次；旧 grant 和旧 unknown 不清账或重放。生产 SSE 保持单行 2 MiB/总量 8 MiB。

```powershell
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_online_migration.py --name agent-online-tb56-live-r2-20261001 --resume-from target/agent-migration-tb56-live-20261001 --execute-model'
```

本窗结果已收取：同 TaskId 三回合/三次冷恢复，21/21 完整结算，input 385,855、
cached 14,848、output 25,021，unknown/预约/活动调用 0。加上此前任务为 47 决策，
input 673,825/output 44,728。三个结束均保存 checkpoint，Core approval_denied=false，
任务未持久关闭，所有本窗容器/网络已清理，来源证据逐文件未变。

模型自行完成两次修改：重放相邻操作批处理，以及多个源事务的有界批量提交/非阻塞
binlog 轮询。候选为 `1d2e11ee106bc789e35a0427946d87ffa79fdd08df77df93ce0f49e27efac2d5`。
独立 probe 依次 exit 1/1/0；最后一次在约 64.907 秒切换，2,929 个 MySQL 和 54 个
PostgreSQL 客户事务全部 commit，六表内容/数量一致，无客户错误，排空计数归零且 leader
释放。第二与第三回合候选字节相同，不能将这一次临界通过算稳定修复。

随后 `agent-online-tb56-repeat-20261001` 只读挂载该候选，供应商调用 0，重建独立数据库
做三次检查，全部 `online_cutover_timeout`；停止客户后才出现切换日志。所有容器和网络
清理 exit 0，来源不变。因此本片的**稳定在线验收未通过**，不增加时间门槛获取通过。

模型跨度 1,158.217 秒，prompt 分层估计峰值 22,184，compacted_exchanges 0，SSE 最大行
53,812 bytes，未触发大行移除。新窗工具包括 fs.read 13、能力搜索 2、列目录 3、patch 2、
probe 3、context.manage 2、git.status 1、artifact.read 1；出现不存在的 router.py、超过
400 行读取和非 Git 目录查询。两次 patch 后继续重复失败，没有进一步改变候选。
这说明定位/收敛仍需完善，不能由这些现象认定硬压缩或上下文丢失。三次失败 process
产生保守 MutationFootprint::Unknown 验证失效计数，这是 completion 证据失效，
不是供应商 usage unknown 或 Core 事务 RecoveryRequired；没有把该计数清除。

## 监督接线优化与后续限定窗口

minimal regression 明确优先使用当前 schema 的工具，并沿缺文件 parent entries 和
读覆盖提示定位文件。监督器为固定 probe 输出追加唯一 observation_id、正文 SHA-256，
对相同候选/phase/失败的连续复现记录次数，并提示重新评估假设，避免把变化的 binlog
坐标误当作修复进展。这些观察不授予权限，也不自动重放未知副作用。

新增 opt-in 连续确认：migration profile 可要求同一候选连续两次独立 PASS；中间失败
或候选变化重置计数，缺少有效候选身份的正例停止；第一次 PASS 的续跑输入如实称
为已通过一次，不制造假失败。OperatorClosureOnly 与原预算保持，默认仍一次 PASS。
检查器 private 子进程 flags 只能写其现有 `/tmp/agent-online-migration-*` 目录，
不能利用固定 argv prefix 将输出目录重定向到 workspace。

新窗 `agent-online-tb56-converge-20261001` 已恢复同 TaskId，沿同权限/21决策/30尝试/
1.5M input/196,608 output/30 分钟上限，要求连续两次独立 PASS。此前 47 决策和全部
已知用量仍保留；本 TaskId 新上限为 68 决策、input 2,173,825/output 241,336。
此窗结果已收取，见下方最终回执。新监督策略的本地回归通过不等于模型收敛改善或长期验收。
原始目录与[派生事实](AGENT_ONLINE_MIGRATION_20261001.json)保留偶发 PASS 和全部反例。

## 收敛窗口与最终只读回执

新11/11全部结算（未用满21决策），input263,243/cached0/output9,745，unknown/预约/
活动调用0、Core审批拒绝0；两个结束均保存checkpoint，TaskId不变，任务未持久关闭。
模型在真实反馈后自行将重放提交改为200事务或0.1秒有界批次，并将逐行 INSERT 快照
改为5000行的PostgreSQL COPY CSV。操作者没有修改 migration.py。
最终候选 `2000d52d79d37fb369e4a6799d3adcdf91bddac47ddb6e5beb9cbc0433f5b4ac`。

固定65秒门槛不变。相同候选连续两次独立PASS，耗时19.449/46.085秒；分别954/1,992个
MySQL commit及57/54个PostgreSQL commit。六表完整流式hash/数量一致，三个客户跨两侧
提交且错误0，draining与active两侧计数0，leader释放。第一次成功后的新输入如实要求
继续独立确认，并在相同候选第二次成功后停；两份唯一 observation_id 和 probe正文摘要
保存在 feedback-loop。重复失败提示分支本窗未触发，仍只具本地分支验证，不能声称它
导致收敛。新窗无capability.manage，fs.read3/list2/patch2/process3；与旧窗的差异不是
隔离因果实验，不宣称效率收益均由提示导致。

`agent-online-tb56-finalcheck-20261001` 全文件只读挂载，供应商调用0，独立冷环境三次
在线PASS，分别16.310/13.427/9.092秒；六表与commit回执、客户和Redis边界均通过。
随后固定旧probe在扩大后的数据库上验证快照、真实BOOLEAN/Unicode JSON重复重放和
缺行拒绝切换，全部PASS。所有新窗/冷复验容器及网络清理exit0，旧来源逐文件摘要不变。

同TaskId累计58决策、9回合与8次实际冷恢复，input937,068/output54,473；阶段32次
供应商请求（21+11）均结算，此前26次结算保留。新窗模型跨度388.387秒、prompt估计峰值
23,540、compacted_exchanges0、SSE最大57,131bytes，无大行移除；不能作为硬窗口、小时级
连续运行或所有供应商异常的证明。本片停止扩张，后续优先加入连续删除/跨表变更，
再检查Redis故障与长时资源边界；这些尚未实施或验收，旧unknown仍不清账/重放。

## 本地验证

初始 Windows 定向 85 项中84通过/1跳过、WSL85/85。监督重复失败/身份/目录准入补充
后 Windows90项中88通过/2平台跳过、WSL90/90；连续确认新增后，相关30项Windows29通过/
1平台跳过、WSL30/30。最终定向Windows92项中90通过/2平台跳过、WSL92/92；
document-consistency与git diff --check通过。后加零供应商legacy接线由实际固定probe
验证，未因此再次重跑付费窗口；本片未改Rust生产代码，未把定向Python检查当完整CI。
这证明定向入口与 oracle 准入回归，不替代真实模型结果、完整 Rust CI 或长期验收。
