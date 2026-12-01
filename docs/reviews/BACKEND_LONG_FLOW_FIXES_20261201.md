# 长流程恢复与分阶段验收交付

真实复测固定生产候选为 `9452de8c`。本地继续补齐 Windows Python 子进程验证，最新生产候选为 `b0ccc48b`。以 `1c838102` 的长流程复核为起点，修复 Windows 验证暂存、子调查末次读取与交接、预算续期，补齐分阶段审阅及实测复核归因。[原复核](BACKEND_LONG_FLOW_AUDIT_20261201.md)

## 恢复和验证

- **Windows 验证。** 验证执行前创建宿主用户和系统可管理的私有暂存目录。即便自定义会话状态目录只继承修改权限，仍能为暂存副本设置完整性标签。深路径切换到操作系统账户目录下的短暂存路径，按会话状态目录和操作身份隔离。锁与恢复标记留在原会话目录。回收支持原有两种预留标记及新的短路径标记。错误区分目录创建、ACL、完整性标签和进程启动。[暂存与回收](../../crates/tool-runtime/src/verification_sandbox/windows.rs) · [Windows 标签权限](https://learn.microsoft.com/en-us/windows/win32/secauthz/security-information)
- **子调查。** 第五次模型响应里的有效读取经 Core 授权后仍执行，随后投递部分覆盖；父方不会因此多付第六次子决策。已选入父请求的交接随检查点保存。原指令、版本、授权范围及文件摘要吻合时，独立顺序和 Dynamic 冷恢复都从三次新子决策降为零次，父方仍收到原报告。源文件变化会重新调查，缩小授权路径后只读取新范围。[子调查编排](../../crates/agent-runtime/src/actor/research.rs) · [原生验证](../../scripts/long_work_recovery_native.py)
- **工作时段续期。** 操作者可以在本地命名会话发送 `renew_work_window`。它必须绑定当前 Task 与已经到期的 `expected_deadline_ms`，且决策余额存在、外部作用和用量已经核对。新时段沿用已配置的时长、决策上限和累积计数，保留原操作回执。重复提交上一窗口的截止时间是幂等查询。Windows 和 WSL 都验证了新预算已持久化、尚未写后续检查点时退出，再次打开原 Task 并成功续跑。[入口](../../crates/agent-tui/src/bin/agent-session.rs) · [预算恢复](../../crates/agent-runtime/src/actor/autonomy.rs)
- **写入断点。** 真实试跑第一次写入已经落盘，但检查点仅覆盖 0 次决策，账本已结算 8 次，原入口因此拒绝续跑。修复在应用经 Core 批准的已准备作用前保存同一 Task 的最新预算和恢复依据。检查点失败时回滚这次准备；使用原有 Core 规则确认落地作用。双平台的八次决定回环在原断点重开，复用被保留的 8 次决策和文件，读取原写入后完成交付。[作用提交前边界](../../crates/agent-runtime/src/actor/tools.rs) · [故障验证](../../scripts/long_work_recovery_native.py)
- **分阶段审阅。** `agent-session --review --jsonl` 增加 `validation_milestones`。每个已提出的检查带定义摘要、文件版本观测、最近关联回执和待复查的依赖。人工改变上游迁移文件后，双系统原生入口都提示两级依赖，保留无关库存报告的观察。匹配的源文件也保留现有运行实例、声明范围及交付证据校验。[审阅投影](../../crates/agent-compose/src/sessions/review/validation_milestones.rs) · [原生验证](../../scripts/milestone_review_native.py)
- **评测归因。** 新评测用 `review_delivery_confirmed` 记录复核投递，用 `scenario_review_scope` 记录原生复核终态，独立裁判继续记录 `qualified`。归档读取兼容旧字段，核对新字段与每轮实际事件。[试验输出](../../scripts/subagent_research_trial.py) · [归档复算](../../scripts/product_learning_research.py)

本地命名会话的续期命令示例。先从 `status` 或恢复回执取 Task ID 与原截止时间，再提交续期并显式继续。

```json
{"id":"renew-1","command":{"op":"renew_work_window","task_id":"<Task ID>","expected_deadline_ms":1796111360145}}
{"id":"continue-1","command":{"op":"continue","task_id":"<Task ID>"}}
```

## 跨仓调拨真实测试

同一题覆盖旧版兼容、事务式迁移、并发扣减、重复事件、撤销、整批回滚、CLI 和交付说明。初始仓库独立裁判为 0/10，独立参考实现为 10/10。两次使用单 Agent、Dynamic 父上下文、同样的输入、裁判、总预算及首次写入已落盘但未确认的故障点。每次候选在独立会话里运行，自行选择工具和工作顺序。[题目](../../scripts/warehouse_endurance/TASK.md) · [裁判](../../scripts/warehouse_endurance/judge.py) · [原生入口](../../scripts/warehouse_endurance/run.py)

| 固定运行版本 | 断点重开 | 独立源码验收 | 原生最终答复 | 真实转发 | 总耗时 |
| --- | --- | ---: | --- | ---: | ---: |
| `808b9953` | 重开同一 Task，检查点与结算记录不匹配，继续请求为 0 | 0/10 | 未确认投递 | 8 | 40.078 秒 |
| `9452de8c` | 重开同一 Task，接续原有 6 次决策，恢复后转发 47 次 | 10/10 | `run_input_budget`，未投递 | 53 | 686.594 秒 |

第二次的已结算用量为 1,094,182 输入 token、43,831 输出 token，预算准入按 1,200,000 输入 token 和原配置执行。两次共 61 笔真实转发，均已结算，金额全部未披露。独立判分验证了迁移、并发扣减、原子回滚、旧版兼容和 CLI 行为。两次均无超出指定写入范围的源码变化。

第二次原生运行中，Windows 隔离验证派生的 `python -m` 无法导入暂存项目，另外还有用例自身的失败与后续改动。九次原生验证均未取得通过回执。最小原生对照用固定工程复现 `No module named tiny_entry`，提交 `b0ccc48b` 把同一预留内的项目目录加入隔离 Python 的路径文件。随后在 Windows 与 WSL 重验最小子进程用例，并在 Windows 用新二进制复验业务源码的逐文件摘要一致副本，`python.unittest` 通过，新增供应商请求为 0。第二次的真实交付结果保留为部分交付。[暂存解释器搜索路径](../../crates/tool-runtime/src/verification/python_unittest.rs) · [原生子进程用例](../../scripts/python_unittest_subprocess_native.py)

长流程下一片优先处理累计输入准入前的收尾。根据已核验的当前源码回执和实际出站体量，给最终提交预留一轮可验证的输入空间，并在剩余额度不足时减少重复读取和整套复验。验收应维持同题、同裁判和同总预算，隐藏检查通过且最终答复原生提交。

## 回归与远端状态

| 核验 | Windows | WSL Ubuntu |
| --- | --- | --- |
| 固定复测候选 Runtime、Compose、Process、Tool 库测试 | 797 / 86 / 48 / 435 通过 | 800 / 87 / 64 / 433 通过 |
| 原生长流程回归 / 场景复核 / 分阶段审阅 | 6 / 19 / 通过 | 6 / 19 / 通过 |
| Core 写入相关的恢复集成回归 | 4 项通过 | 4 项通过 |
| 最新 Windows Python 子进程切片 | 原生用例、Rust 定向回归及严格 Clippy 通过 | 同一原生用例通过 |

Windows 四种项目与会话位置的组合均取得 8 条 Node 用例回执，额外通过了受限继承权限及超长会话路径用例。固定复测候选的三组本地来源和交付各为 8/8，共 24/24。该组的复核投递全部确认，复核终态全部为 `evidence_checked`。Python 归因单测 21 项通过。远端 `main` 核对为 `81ed256c`，截至本次查询，两份本地候选的远端 Actions 运行数均为 0。CI 已接入新原生回归，合入前需要核验拟合入提交的矩阵。[CI 配置](../../.github/workflows/ci.yml)

测试原件保存在 `D:/Users/Ye_Luo/APP/cap-evidence/backend-longflow-fixes-20261201`。首次实测的目录为 `warehouse-live`，修复后复测的目录为 `warehouse-retest`。前一次已封存的题目、裁判、交付和账本均保留。
