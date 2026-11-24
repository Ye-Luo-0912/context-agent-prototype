# 连续删除、跨表重挂和主键变化的同任务监督

本片来自 NEXT_TASKS 的下一选定范围，继续监督仓库 agent。模型产物由 agent 修改；
操作者只构建独立夹具、收取真实失败和检查结果，不安装人工迁移修复。

**最终状态：连续删除/重挂/主键变化这一有界切片验收通过。** 业务旧键残留由agent自行修复，
监督加载/错误分类由仓库接线修复；3次零供应商冷复验及修复入口后的同任务两次独立PASS。
任务仍开放，长期目标未完成；下文“已启动/待收取”只属于开窗时点。

## 范围与已读代码

核对 main/HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`、共享树原有差异与当前入口。
读取了在线 probe、runner、删除 oracle、直接调用的反馈监督器，以及模型候选
`_row_event_operations`/事务重放相关源码；这不是完整 Rust 源码审查或全仓 CI。

上片通过的模型候选为
`2000d52d79d37fb369e4a6799d3adcdf91bddac47ddb6e5beb9cbc0433f5b4ac`。
新增只读 `agent_delete_migration_probe.py`，复用有界在线 fixture；真实 MySQL/PG/Redis、
100k订单/200k明细、三个生产 DatabaseRouter 客户进程、65秒切换门槛和110秒检查总截止。

每个客户事务删除上一明细/订单，再创建两个订单、重挂明细、改变明细主键并删除临时
父订单；另保留一条主键变化后的明细，父节点是不会被客户删除的 seed 订单。
真实 FK 保持，不以禁用约束替代工作负载。源库仍无 RELOAD。

提交回执只在数据库 commit 和路由 lease release 后记录。最终预期为冻结 MySQL 加
PostgreSQL commit 回执：包含删除 tombstone、保留明细和低于某些源身份的新 ID，按主键
流式归并，六表完整 SHA-256/数量比对。每个客户须在两侧确实执行删除、重挂和主键改变；
同时校验未被客户触及的 seed 行指纹和由固定夹具/commit数量决定的总行数。

## 零供应商预检与控制

首个 `agent-online-tb56-delete-preflight-20261001` 通过，但该初版在后继父订单删除时，
PG CASCADE 能清理误留的旧行，未充分覆盖主键变化。这份 PASS 原样保留，不作为加强
场景的验收。检查器随后增加持久保留的主键变化明细，防止此覆盖漏洞。

加强预检 `agent-online-tb56-delete-preflight-r2-20261001` 复现 `online_cutover_timeout`：
2,846个MySQL commit，客户错误0，观察期没有PG commit；停止客户后出现切换日志。
静态候选仅将 UPDATE 的 after_values 转为 upsert；实际旧键是否残留另由真实前缀诊断
和完整内容检查确认，不能由源码推导代替实证。

独立 `agent_delete_migration_control.py` 仅在零供应商预检进程中执行，未挂载到 model
workspace/verification；不运行或修复 binlog worker，不改变候选代码。以原模型已有的
快照及本地原生事务建立15个已提交操作的正确数据状态，oracle正常接受；加入多余身份
拒绝、恢复后再接受、删掉已提交明细拒绝，均通过。这是检查器控制，不是 agent 成绩。

新探针还输出前30个已提交 MySQL 保留明细的原身份是否存在于目标；这只是复制前缀
诊断，不能作为完整验证或 PASS。error cause chain 有界保留，帮助模型区分协调超时
和真实数据库错误。单次普通和 helper 输出目录仍限独立临时目录。

两份预检供应商调用0；容器/网络清理exit0，来源逐文件摘要未变。原始材料分别保存在
`target/agent-online-tb56-delete-preflight-20261001/` 与 `...delete-preflight-r2-20261001/`。

## 限定模型窗口

`agent-online-tb56-delete-live-20261001` 已启动，来源为上片结束的
`agent-online-tb56-converge-20261001`，沿同 TaskId
`51020c70-3428-4553-8dc8-46048c68ead6` 的开放 checkpoint。既有58决策与结算历史不清除。
入场拒绝 unknown/预约/活动调用、未停止来源、身份/事件/只读依赖/固定夹具漂移或关闭任务。

上限21决策/30上游尝试/1.5M input/196,608 output/每请求8,192/30分钟，只写
api/migration.py<=128KiB，固定 probe 模型最多10次；要求同一候选连续两次独立PASS。
本TaskId新上限79决策，已知用量+新增上限为input2,437,068/output251,081；不是全会话
预算或Plus会员总限额。SSE单行2MiB/总8MiB保持，unknown/Core拒绝/恢复失败即停。

```powershell
wsl -d Ubuntu -- bash -lc 'cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype && /home/ye_luo/.venvs/harbor-0.23.0/bin/python -B scripts/terminal_bench_pilot/run_agent_online_migration.py --name agent-online-tb56-delete-live-20261001 --resume-from target/agent-online-tb56-converge-20261001 --workload delete --required-passes 2 --execute-model'
```

该窗正常结束，20/20请求全部结算，input557,162/output18,512，unknown/预约/活动调用0。
模型两次自行修改：UPDATE按before主键执行真实UPDATE（包括主键移动），以及在复制距
源坐标不超过1M bytes时先排空客户，再等待最终barrier，避免持续写入追逐移动末尾。
最终候选 `8194fff8ca525f7ff53644d5b7166ac10b4826182709ddafaaf7103fb30c55b5`。

## 实际业务失败与监督入口缺陷

本次live首次独立baseline已经完成切换，但只有order_items不一致：应200,783行、
实际201,509行，多726行；30个前缀旧键中27个仍存在。其他五表和未触及seed指纹一致，
客户错误0。这是UPDATE只upsert after_values导致旧主键行残留的真实证据，不是超时推导。

模型侧普通脚本检查修复后通过，监督侧按摘要compile执行却未把probe父目录加入
sys.path，导致兄弟模块online_probe加载失败。旧监督器把exit1 traceback当业务失败回送，
错误累计三次，最终feedback_turn_cap；这些独立失败不能作为应用质量结果。
原窗未中断在飞请求，20次完整结算、三次checkpoint均保存、无Core拒绝且任务未关闭，
全部容器/网络清理exit0。原始trace/模型产物/账本保持，未修补冻结probe伪造通过。

修复 `pinned_probe_command`：仍先验SHA再执行同一份字节，并按普通脚本语义插入父目录，
让独立检查支持只读兄弟模块。runner的baseline/重复预检共用该入口，提前验证真正的
监督执行方式。migration profile现核对固定JSON schema、布尔passed/exit一致性与候选
身份；import traceback/无效协议即保存输出、以infrastructure停止，不再要求agent修应用。
真实Python子进程回归覆盖异地cwd兄弟导入，以及摘要改变时exit78、导入/副作用未执行。

新增显式 `--resume-settled-failure`：只允许已结算、已停止、checkpoint开放且未拒绝的
有界失败窗口续跑，默认仍只接受PASS来源；unknown/预约/活动调用、字节或身份漂移仍拒绝。
这是用户授权下的同任务继续，不清旧围栏或自动重放不确定副作用。

## 修复入口后的真实确认

`agent-online-tb56-delete-loadercheck-20261001` 全文件只读、供应商0；共用新摘要执行入口
的三次删除场景全部PASS，耗时6.260/6.091/6.020秒，旧键诊断均0、六表/seed指纹/由commit
推导行数/客户/FK/Redis边界全通过。旧快照、BOOLEAN/Unicode JSON双重重放及缺行拒绝
也PASS。这个旧重放检查没有覆盖整段主键移动混合事务重复执行，不能扩展该结论。

`agent-online-tb56-delete-cold-live-20261001` 从该已结算失败窗口复制同TaskId和checkpoint，
提供仅固定probe最多4次的grant，应用全文件只读。上限6决策/8尝试/400k input/49,152 output/
20分钟；实际5/5全结算，input115,731/output1,774，unknown/预约0。模型直接执行固定probe，
两个回合分别3/2决策，独立连续PASS耗时6.179/6.457秒，候选保持同SHA，两个checkpoint保存。
新入口没有把第一次PASS伪装失败，第二次同候选PASS后停止，任务未持久关闭。

本片25次供应商请求（20+5）全部结算，input672,893/output20,286；同TaskId累计83决策、
14回合、13次实际冷恢复，input1,609,961/output74,759。所有本窗容器及网络已清理、各来源
逐文件证据不变，无人工迁移补丁。两窗模型跨度832.735/132.484秒；修复窗prompt估计峰值
30,380、compacted_exchanges0、SSE最大60,866bytes，不能证明数小时连续运行或硬窗口。
完整业务反例、初版遮蔽、监督trace与最终回执见[派生证据](AGENT_DELETE_MIGRATION_20261001.json)。

本片达到上述验收后停止扩张。下一片优先检查完整混合事务重复重放，尤其主键移动与
已存在目标身份的幂等边界，再安排Redis故障、binlog丢失和长时资源压力；这些尚未验证。
普通final不关闭持久任务，probe PASS不是Core完成授权或正式Harbor成绩。

## 本地验证

online/delete oracle、source admission、feedback、service resume、relay/pilot：Windows98项
96通过/2平台跳过，WSL98/98。新增真实控制正反例通过；局部前缀诊断后定向36项Windows
35通过/1跳过。加载/协议分类/失败窗准入修复后最终Windows102项中100通过/2平台跳过，
WSL102/102；文档一致性与git diff --check通过。未改Rust生产代码，不把这些检查当完整CI。
