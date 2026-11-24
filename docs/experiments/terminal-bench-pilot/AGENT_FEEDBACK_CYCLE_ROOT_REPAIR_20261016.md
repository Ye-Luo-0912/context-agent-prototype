# Agent 报告反馈、重复观察与进程身份修复（2026-10-16）

本次用户要求“找到问题的根源并优化”的本地实现与验收已完成。当前共享工作树 `main` / `50bccd2086bb7a6cce6adb7638635bb74440f027` 上改动 13 个 Rust 文件，未暂存、提交或启动后继付费窗口。原 TB95 原裁判 **18/18、reward 1.0** 保持；本次没有新的真实模型业务成绩或降本结论。

## 根因与生产修复

1. 子进程报告被严格解析拒绝后，具体字段错误没有进入后继决策。新增有界 `ValidationReportRepair`，记录 JSON pointer 与固定问题类型，不回显报告值或自由格式解析异常。`/p95_ms` 等额外字段、缺字段、类型错误、计数分区与交付结构问题进入既有 Native facts、流聚合、ExecutionState 和实际模型提示。严格字段、4096 字节行上限、执行计数和 Core 权威保持。后继同任务/同运行、同生产者或相同声明作用域的合法报告仅修正格式提示，不能清除业务失败或产生 Core PASS。
2. 连续单签名停滞计数会在 A/B 轮换读取时重置，pathless `artifact.read` 原本未进入现有观察账本。沿用 16 行证据账本，增加跨目标重复观察计数及访问时间更新；同版本已覆盖范围和相同 sealed artifact 页面可以累积提示。新范围、无法比较的范围、版本或输出变化清除对应计数。artifact 必须来自 Native 输出及 sealed locator；可变草稿不计入。相同文件 digest 不等于相同已交付页面，页面比较使用实际有界输出文本的 SHA，扩页仍是新证据。提示明确 `current_body_guaranteed=false`，不自动抑制读取、跳过复核或重放副作用。
3. 会话启动 PID 只在临时启动输出中，后续句柄清单缺少它。PID 现在从 live registry 进入现有任务范围内的会话清单和提示，并明确它是启动观察，需匹配真实子进程/监听者，不能以任意命令行文本或环境变量端口推断消费者。控制仍使用 `session_id`。旧记录缺 PID 时保持 unknown；清单不从 checkpoint 恢复为存活进程。

报告诊断通过私有 `ToolExecutionFacts` 的可选 boxed 报告承载，避免扩大每个普通 `RuntimeEvent` 的内联大小；公共 getter/setter 与原有序列化形状保持，只有新的可选诊断字段在需要时出现。原 4096 工具面及 64 token 余量、2048 字符任务进度块、六检查节点和原权限/恢复边界没有放宽。报告格式修复与实时预算/参数修复共享既有提示额度。

## 实际验证

两条回归先在原实现上失败：额外字段没有具体 pointer/问题类型，A/B 交替读取没有持续重复提示；修复后通过。新增真实 Native 测试走实际 headless binary、Core、真实本地子进程和有界 loopback HTTP 夹具，核对后继请求中的具体报告错误、重复提示和实际启动 PID；格式修正后的 `failed=1` 仍保留，`task_completed=false`。

| 验证 | Windows | Linux |
| --- | --- | --- |
| contracts 库 | 220 passed | 220 passed |
| Runtime 库 | 561 passed，1 ignored | 563 passed，1 ignored |
| tool-runtime 库 | 362 passed，1 ignored | 364 passed，1 ignored |
| Actor / Turn | 102 / 178 passed，Turn 1 ignored | 相同 |
| 完整 Native 组 | 17/17 | 17/17 |
| Compose Native / conformance | 4 / 35 passed | 相同 |
| 五包 all-targets Clippy | 通过，`-D warnings` | 通过，`-D warnings` |
| workspace all-targets check | 通过 | 通过 |
| workspace fmt check | 通过 | 同一共享源码，未另跑 Linux fmt |

Linux 使用现有 pinned builder、只读源码挂载、`--network none`、`--offline --locked`。本地 Native HTTP 夹具使用测试凭据，不联系供应商。原工具面余量检查曾拒绝新增说明造成的 4070/4096 占用；压缩重复说明后，原测试及余量要求通过，未改阈值。首次验证中的测试导入错误、说明遗漏和大枚举 lint 也保留在原日志中，最终检查均通过。

准确命令、退出码、日志 SHA、源码位置与本次增量见[同名 JSON](AGENT_FEEDBACK_CYCLE_ROOT_REPAIR_20261016.json)；原始日志与修改前副本位于 `target/tb95-feedback-cycle-repair-20261016/`。本次是相关生产函数和调用链的实现与定向验收，不是全仓库源码审计或远端 CI 结果。

## 证据与限制

逐 SHA 复核了三个原事件流、1,204 份原请求记录、本次原运行的 947 份捕获文件及原付费 ELF；均保持。捕获记录的 `may_restore=false`、`source_quiescence_proven=false` 保持，不因字节一致升级恢复授权。旧供应商四次 unknown 用量及预算预留不冲销、不重放；本轮新增供应商调用为 0。

三次历史单窗的重复率仍分别是 38.27%、28.57%、32.57%；没有把新的本地回归当作真实模型重复率下降。模型是否采用这些事实、调用数/误报/费用是否改善、外部服务实际加载身份及持续业务质量仍未测量。普通 final 与默认 `OperatorClosureOnly` 的持久关闭保持分离；没有修改旧任务状态、接受原裁判为新 Core receipt 或人工修复旧候选。
