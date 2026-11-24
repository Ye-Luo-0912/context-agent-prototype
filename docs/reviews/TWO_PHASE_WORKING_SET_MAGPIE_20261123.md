# 同一 Task 跨冷恢复的三种工作集对照

2026-11-23，在基于 `ca9a83af` 的共享工作树上，对 Append、Rolling、Dynamic 分别执行计费修复和撤回扩展。正式组和优化组均为每种策略一次新采样，每次两阶段共用 28 次请求预算。优化后三种策略都交付了两阶段答复。Dynamic 用 8+9 次请求，第二阶段独立验收为基础 46/46、撤回 45/45。[轨迹、逐笔计量及本地对照](two-phase-workset-20261123/evidence.json)

## 对照条件

每组从同一缺陷 fixture 开始。第一阶段使用原计费指令、基础配方和独立裁判。第一阶段答复及源码通过验收后保存检查点并关闭进程。第二个进程恢复同一 Task，保留工作区源码，启用扩展配方，在恢复就绪后写入新的配对观测，再向同一 Task 提交新指令。新指令说明撤回的业务规则，要求查证并对比新旧两对观测，未提供新文件名或观测编号。两阶段独立 Run ID 和 Task ID 都已核对。[原独立裁判](progress-guidance-20261122/grade_meter.py) · [前次两阶段预算](TASK_PROGRESS_MAGPIE_20261122.md)

真实请求均为 Magpie `auto/deepseek-v4.1-flash`，每次最多 2,048 输出 token。两阶段共享宿主决策上限及转发上限。维护模型调用上限统一为 0，保留各策略本身的维护路径。基础阶段只登记基础配方，恢复后同时登记基础和扩展配方。所有真实轨迹都由模型自主选择动作。三种策略的文件内容、用户文本、验证配方、审批条件和预算按摘要核对一致。

14 次先导共花费 35 次请求。Append 第 7 次交付基础阶段，冷恢复前被 Core 拒绝，因为 Append 的检查点缺少焦点身份。Rolling 用 12 次完成基础阶段，第二阶段仅发出 2 次，未提交答复。Dynamic 用完 14 次交付基础阶段。修复 Append 后，新建三组匹配样本，采用历史两阶段配置的 28 次总上限。先导已结算阶段和付费回执保留原样。[先导错误和实际用量](two-phase-workset-20261123/evidence.json)

## 模型如何找到证据

28 次组的六条完整轨迹里，第二阶段首条请求均未包含新观测编号。每组自主读取新文件和原始 `controls.csv`，实际读取证据在首次源码变更之前。Append 和 Rolling 的冷恢复首帧已经带有旧控制对的文件正文。Dynamic 首帧带有旧来源的路径、引用或答复摘要，旧控制对原文在模型随后调用 `fs.read` 后进入请求。优化后的 Dynamic 在第二次决策同批读取了两份证据。[首帧、工具动作与引用](two-phase-workset-20261123/evidence.json)

优化组的三份第二阶段答复都引用了四个编号和所需的数值。第一阶段的两个作业为 21 秒和 22 秒，旧版汇总后向上取整得到 1，逐作业取整应为 2。第二阶段对照的两条记录都是 61 秒，只有撤回事件不同，有撤回时结果是 0，无撤回时仍是 2。模型保留了逐作业舍入，修改了按事件顺序维护有效条目的逻辑。Rolling 答复把最早的两条控制记录描述为只差作业数量，该对照的时长组合也不同。本报告按四个观测数值、两种故障原因和独立 CLI 验收核对交付。[Dynamic 的最终答复原文](two-phase-workset-20261123/dynamic-stage-2-answer.md)

## 实现与同动作对照

- Append 在收到 Runtime 的类型化焦点事件时记录当前 Task ID，检查点恢复后把身份交给 Core 原有核对。无关任务完成保留焦点。已有缺少焦点的活动检查点仍需原有完整性判断。[Append 的焦点与测试](../../crates/context-baselines/src/append.rs#L26)
- Append 和 Rolling 曾在冷恢复首帧重复发送完整的旧指令。用实际字节及 token 节省量决定是否用带摘要的引用。相同文字和完整保留的用户原文是前提。同一工具动作的回环对照把 584 字符的旧指令从两份全文压缩到一份全文，选中上下文从 3,669 到 3,328 字符，包含新增验证提示在内的消息正文从 9,914 到 9,676 字符。原始证据、系统消息及工具定义均在本地配对中核对。[引用选择](../../crates/agent-runtime/src/prompt.rs#L4600) · [同动作对照](two-phase-workset-20261123/evidence.json)
- Dynamic 在优化前的撤回阶段把已经通过的配方无源码写入重跑了 8 次。当前工作集明确呈现配方结果和未关联检查项的关系。模型可先判断结果是否充分，再在独立的进度调用中撤回重复提案。确有缺口的提案需要真实关联调用。本地组合回归中，已通过配方时携带未关联检查项的报告仍被拒，明确撤回重复提案后才成功发布答复。[真实提示与守卫回归](../../crates/agent-runtime/src/prompt.rs#L3871) · [本地对照](two-phase-workset-20261123/evidence.json)

## 请求、缓存与额度

| 策略 | 第一阶段 + 第二阶段请求，前 → 后 | 输入 token，前 → 后 | 输出 token，前 → 后 |
|---|---|---:|---:|
| Append | 18+10 → 13+11 | 307,153 → 215,312 | 28,612 → 17,811 |
| Rolling | 15+13 → 10+8 | 290,694 → 141,479 | 28,688 → 14,891 |
| Dynamic | 11+17 → 8+9 | 256,372 → 123,208 | 25,590 → 15,855 |

两轮正式组的请求合计从 84 到 59。输入从 854,219 到 479,999，下降 43.8%。两轮六条轨迹的第二阶段独立验收均为基础 46/46、撤回 45/45。优化前 Append 和 Dynamic 第二阶段提交的助手文本含 DSML 协议残片。优化后三份第二阶段最终答复均为普通可读文本。

| 策略 | Go 回执的缓存输入占比，前 → 后 | Go allowance，前 → 后 | WorkBuddy credit，前 → 后 |
|---|---:|---:|---:|
| Append | 51.56% → 46.67% | 0.02919908 → 0.03385541 | 8.26 → 0 |
| Rolling | 51.17% → 43.97% | 0.02133283 → 0.02521427 | 10.64 → 0 |
| Dynamic | 59.64% → 57.94% | 0.01165192 → 0.01904249 | 10.45 → 0.87 |

Go 回执共 44 → 58 份，余额扣款合计均为 0。WorkBuddy 回执共 40 → 1 份，出现缓存字段冲突的回执随之从 40 到 1。优化后的 Dynamic 一份 WorkBuddy 回执分别报告 2,816 和 0 缓存输入 token，整条轨迹可观察的两项汇总为 68,992 和 66,176。各通道额度单位各自有意义。正式对照每个条件只有一次新采样，运行时段、自动路由与模型动作均变化。请求数和 token 的变化是这批交付的实际结果，本地固定动作对照隔离了工作集呈现的改动。[逐笔原字段与汇总](two-phase-workset-20261123/evidence.json)

## 工程核验

Append 所在库通过 26 项，Runtime 库通过 754 项并有 2 项标记忽略。验证进展集成通过 7 项，指定冷恢复集成通过 1 项。两库严格 Clippy 和文档检查通过。Windows 冷恢复集成使用 8 MiB 测试线程栈。本轮含先导及两轮正式对照，共向 Magpie 发出 178 次请求。原始 wire、SSE、原生事件和驱动位于 `target/prompt-behavior/two-phase-20261123-105654-935`。

```text
cargo build --locked --offline -p agent-tui --bin agent-session
cargo test --locked --offline -p context-baselines --lib
cargo test --locked --offline -p agent-runtime --lib
cargo test --locked --offline -p agent-runtime --test verification_progress_visibility
cargo test --locked --offline -p agent-runtime --test turn tb158_replaced_implicit_task_goal_remains_history_after_cold_restore
cargo clippy --locked --offline -p context-baselines -p agent-runtime --lib -- -D warnings
cargo check --locked --offline --workspace --all-targets
python -B scripts/doc_consistency.py
```
