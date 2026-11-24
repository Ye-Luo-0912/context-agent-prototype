# TB82 失败原因与执行轨迹复核

已核直接失败原因及 agent 未收敛的具体链条。本次只读诊断，不改生产代码/候选，不调用供应商，不新开付费窗或恢复旧Task。冻结最终审计、197旧历史和上次修复代码/报告保持。

## 直接失败链：已知依赖 → 配置修改拒绝 → 未重试落地 → 冷启动崩溃

原题明确要求未来fresh deploy不再使用MySQL，此完整原句仍在401份逻辑请求中。第4轮seq68就读到api/config.py强制MYSQL_HOST依赖；第113轮seq2503任务进度也明确保留fresh startup待验证事项。因此不能把根因说成要求被压缩掉或模型从未看到文件。

第240轮seq5940唯一一次修改api/config.py，seq5942被edit.patch以no_exact_match拒绝。原文件末尾1个换行，old末尾2个换行，完整old匹配0；只移除old的最后1个换行就匹配1。所有非空old行均存在。这是只读字符串诊断，没有应用修改；exact matcher正确拒绝，不应靠模糊替换放宽。

全部37次配置读取都是同一SHA；失败后又读15次，没有第二次配置修改。最终agent.patch仅db.py/main.py/models.py/requirements.txt，无config.py。db.py虽在路由标记缺失时默认PostgreSQL，并只在mysql路由创建MySQL engine，但仍在模块导入时from . import config；mandatory MYSQL_HOST读取先于选择PostgreSQL分支执行。因此“默认PG”的代码不能消除冷启动MySQL依赖。原裁判新容器实际KeyError MYSQL_HOST，90秒未健康，pytest/CTRF未生成，reward0；不虚构失败测试数量。

## 失败恢复与计划的缺口

no_exact_match实际进入第241/242/243/244/245/246/247/249轮请求，后续不再呈现。当前设计在freshness.rs对proven_no_effect的编辑拒绝不push_failure，state.rs record_obligation也不新增completion debt。这是防止无效尝试把任务永久卡死的既定边界；不能指控“读文件被错误当成已完成修复”，也不应把所有编辑拒绝强行变成任务终态阻塞。实际缺口是：关键修改尚未落地，但没有独立、持久且关联当前目标的下一步修复提示来接续这个事件。

最终TaskAnchor acceptance_criteria为空，verifications为空；cold startup只在open_loops自然语言中。第113轮写入的计划进度一直保留。380份请求有EXECUTION DELIVERY STALL，最后仍407个动作没有交付推进；模型确实看到停滞提示，但没有转换成有效下一步修复。最后普通final明确承认迁移/CDC/cutover/冷启动未完成，不能说虚假成功。退出原因是400决策额度finalization，不是8小时墙钟超限；尝试26的901.723秒超时有durable纯推理重试且恢复，但不是冷启动KeyError原因。

## 重复为何没下降

418成功读取中240次needs-revalidation、103次body-visible-current；config.py自身27/37次needs-revalidation、8次body-visible-current，版本始终未变。泛化process.run/session可改工作区，Unknown footprint保守使文件事实降级并挂起正文缓存；每轮hash复核最多8项，缓存4个窗口。它们与反复检查、重启、读取形成观察循环，但不能直接把全部读取判为浪费，也不能按模型“只读”标签取消权限/现势性围栏。

read feedback实际进入239份请求，packing omitted0，仍有287次同版本同窗口额外读、完整参数重复37.51%。因此已经解决的反馈packing问题没有单独解决行为收敛。22次会话start里，忽略display label后第333/341/350/385/392/399轮有同一完整执行参数与同一最近观察的migrate.py SHA。这里只是观察SHA，不是运行部署版本或DB/checkpoint不变证明；其间为Agent stop/restart，不是重复并发start guard拒绝，不能冒称guard坏了或18次自然失败。

## 合理的下一修复切片（尚未实施）

1. 对仍相关的未落地修改保留有界、类型化的失败事件和具体下一步建议；与业务验收/完成阻塞分别处理，读到同一SHA不等于修改已落实。
2. exact编辑失败增加精确差异与EOF换行诊断，给出小范围恢复信息；保持base_revision/精确匹配，不自动改候选或重放未知副作用。
3. 把明确声明的验收要求、实际运行版本、观察时窗与真实验证证据对应起来。fresh startup必须在清除MySQL环境的新进程/隔离环境验证，现有health200不能替代；不从标签或普通exit0铸造PASS。
4. 收敛建议应显示自上次尝试后哪些代码/参数/前置条件改变、哪些关键修改仍未落地，引导转向尚无证据的要求；不采用search次数封禁、硬禁止重读或泛化会话限制。

此前已修的Core native事实丢失属于独立观测通路缺陷；没有证据证明它直接造成这次KeyError，也不能宣称修后整体业务通过。

读取范围：完整typed流和401逻辑请求机器扫描；重点请求层、配置修改/读结果和会话实际输出局部审读；生产路径局部函数审读，没有全仓审读。完整prompt不打印/上传，派生JSON只保存计数、存在性、SHA、seq/round与诊断事实，原私有正文保持。
