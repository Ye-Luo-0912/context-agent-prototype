# TB96 回退原因复核

这次回退有直接业务链和 agent 收敛缺口两层。不是原题或预算被降低：两轮是分别从原始环境开始的独立生成，不继承上一轮 18/18 的候选。不能把一次结果差异全部归因于 13 个 Runtime 修复文件，也不能以模型波动解释已确认的故障。

## 直接失败链

1. 最终版迁移脚本在复制完六张表后等待 CDC 追上，再执行 `_cutover()`。保存的第 297 轮 `process.session` 原输出明确报告 `TimeoutError: CDC did not catch up after snapshot within 900 seconds`，进程 exit 1；没有成功进入路由切换。
2. 对原 `pg.dump` 仅做离线 `pg_restore --data-only --table=migration_control --file=-` 解码，未恢复数据库。实际数据是 `1\tmysql`。这是对最终交付状态的独立核对，不是从任务计划推断。
3. 本轮候选 `db.py:211` 每请求查询此行，mode=mysql 时进入 MySQL 分支；`main.py:37` 启动时也据此建立 MySQL engine。`initialize_postgres` 使用 `ON CONFLICT DO NOTHING`，不会把快照中的 mysql 改成 postgres。原裁判 `tests/test.sh:105` 在没有 MySQL 的新容器启动应用，因此数据表存在仍不能让 API 可用。
4. 原裁判 POST /users、POST /orders 为 500，多个读取成功探针 0/80，搜索/排序规则等测试前置写入一起失败。500 的具体 Python 异常 traceback 未被最终 api.log 捕获，不能额外断言具体连接异常类型；源码分支与离线状态明确证明仍依赖 MySQL。

上一轮候选使用 `APP_DB_MODE`，默认 postgres，仅显式 hybrid 时建立 MySQL engine；新一轮重新生成的是另一种控制表路由实现。它未完成 CDC/cutover，最终快照携带了中间状态。这是本轮恢复后 API 失败的具体差异。

CDC 为什么在该负载下未在 900 秒内追上，还需要以捕获/应用位置、吞吐和锁等待等证据进一步定位。本次确认的是实际超时及其交付后果，不把“吞吐不足”或某个 binlog 算法错误当作已证明。

## agent 为什么没有修好

- 两轮均完整解析 400 个模型决策及其原始事件。TB95 最后一次成功 fs.write/edit.patch 在第 367 轮；TB96 停在第 209 轮。TB96 第 297 轮已直接观察到 CDC 超时，之后没有这些工具的源码写入，后续读取的 migrator 仍是同一最终 revision。
- TB96 第 301–400 轮有 444 次工具调用，包括 fs.read 173、context.manage 150、artifact.read 37、process.session 25，fs.write/edit.patch 为 0。相同版本/范围额外读取从 202 升到 348；说明预算主要消耗在反复观察，没有转为故障修复。
- 第 399 轮持久解释/next_action 仍提议继续现有迁移和负载，而当前会话 facts 已经记录进程 exit 1。计划是旧提案，不能作为还在运行的真相。

## 本地修复为什么没有阻止回退

字段纠错有实际效果：第 162 轮非法分区报告通过 Native facts 指明 `/passed`/`passed_partition`，第 163 轮即改成合法报告。但这只修正报告格式，不代表 CDC 或业务通过。

防重复信号也不是完全没接线。逐唯一模型轮次核对实际请求，`READ REVISIT` 出现在 131 轮（34–399），其中只有 29 轮保留 `target=` 和 `Reuse visible evidence` 行为建议，111 轮带 detail omitted（部分带目标的行也被尾部截断，两个集合不互斥）。第 399 轮实际只剩：

```text
READ REVISIT: … (advisory detail omitted)
EXECUTION DEL … (advisory detail omitted)
```

生产 `crates/agent-runtime/src/prompt.rs:3103` 在原 2048 字符 TASK PROGRESS 额度中先分配会话清单、角色修正和检索统计，再在余量中平分重复/交付警告。优先级分配发生在这些块已被裁短之后，无法恢复目标、阻塞原因或下一步。会话优先的布局在修复前已存在；本次增加 PID/报告信息但没有解决复杂状态下关键动作事实的保留，不能据此断言全部回退由 PID 导致。

本地回归证明了检测、类型事实及 Native 投递存在，但没有覆盖本轮多会话、负面观察和预算共同挤压的实际形状，也没有证明模型会采用提示并收敛。因此“本地修复通过”仍不能替代实际任务优化成功。

下一修复切片应先保证有界、结构化的失败目标/原因/必要新动作在复杂提示中完整保留，检索统计和会话详情使用剩余额度；对已结束且无新输出的会话保留明确终态，并让已知失败与陈旧计划的冲突在后继决策可见。之后再用保存的 TB96 形状做无供应商回归，不能通过提高预算或强行切路由掩盖 CDC 未完成。

## 本次范围与证据

只读解析两轮原事件及 800 个唯一模型请求，完整应用并核对 TB96 的原候选 patch blob；从同一 revision 的已保存读取中重建 578 行 migrator，SHA256 为 `e42cffd3b3c72540a311c5252a575172664a50ff2589f8e5b6febf7ae28d843b`。生产源码只局部读取提示组装及证据账本相关函数，未作全仓库审计。

新证据在 `target/tb96-regression-cause-review-20261017/analysis.json`、`detail.json`、`candidate/`、`candidate-migrate.py`；它们是离线复核副本，不是当前生产源码。原付费运行、候选、数据库和分数不改写；供应商 0、新应用探针 0，不启动后继付费窗。未修改 Rust 生产代码，未声称新的源码修复已完成。
