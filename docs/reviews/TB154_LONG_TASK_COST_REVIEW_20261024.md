# TB154：长程执行、实际输入与缓存复查

本轮修复三项确认问题，完成免费回归，并按用户授权使用原本地中转站、`gpt-6.1-sol/high` 做一次有界付费验证。全部出向请求显式指定 `service_tier=default`，没有开启 Fast。四个真实任务均通过独立业务验收；协议前置延长了相同前缀，但没有证明缓存命中或账单费用改善。

## 生产修复与边界

1. **缓存预算被未启动的重试槽长期占用。** `PreparedPromptCache` 结束时，原先把全部重试额度一起保留，甚至仅准备、未发送的请求也消耗 bootstrap 并暂停写入。现在按本地 `begin_attempt` 事实释放从未启动的槽；仅准备的请求返还自己的 bootstrap。已启动且用量未知的尝试仍保留预留并暂停可选缓存写入。冷恢复的历史预留保持原样；重复 finish 不重复结算。33 槽、1 次未知尝试的回归中，保留预算由 82,500,000,000 修正为 2,500,000,000 个内部计价单位。这些数字不是美元或供应商用量。实现见 [model_cache_session.rs](../../crates/agent-contracts/src/model_cache_session.rs)。
2. **摘要将驻留排列误当成时间顺序。** 冷/温数据重新准入会追加到 resident 容器，但保留原创建时钟；原来的逆序选材因此可能用旧内容挤掉新事实。现在按 `(created_tick, id)` 确定顺序，并在扫描和复制时就应用字符预算，避免先克隆整篇超长正文再截断。原有最多 8 个来源、2,000 字符、partial 提示、来源引用和旧卡退役条件继续生效。实现见 [distill.rs](../../crates/context-simple/src/distill.rs)。
3. **400/422 缺少安全的参数级诊断。** relay 在既有 deadline 内最多读取 8,193 字节，只有不超过 8,192 字节的 JSON 才进入诊断。代码、类型、参数只存白名单，数组下标归一化；任意消息只保存 SHA。精确的已知“不支持该缓存参数”消息可形成类型化提示。400/422 不进入新增重试路径，误导性的限流代码也不能绕过此限制；缺 usage 仍为 unknown。响应报告的 service tier 另存入持久结束账本。实现见 [credential_relay.py](../../scripts/terminal_bench_pilot/credential_relay.py)。

缓存只提供请求布局建议和成本计量。没有新增任务调度权威、工具结果缓存、权限来源或未知副作用重放；Runtime/Core 与 Context 接口边界保持。协议前置与显式缓存仍为 opt-in，本轮没有改默认行为。

## 免费验证与实际覆盖

修复前失败原件：[缓存 2 个红回归](../../experiment-evidence/tb154-long-task-cost-review-20261024/cache-before.log)、[摘要顺序红回归](../../experiment-evidence/tb154-long-task-cost-review-20261024/distill-before.log)、[HTTP 诊断红回归](../../experiment-evidence/tb154-long-task-cost-review-20261024/diagnostic-before.log)。最终回归覆盖未发送丢弃、已启动 unknown、混合已知/未知重试、重复结算、跨 provider 准备体丢弃、物理重排和 HTTP 参数隐私/重试边界。

| 已执行检查 | Windows | Linux |
| --- | ---: | ---: |
| Contracts 库 | 251 通过 | 251 通过 |
| Provider 库 | 211 通过 | 211 通过 |
| Context 库，含一万轮工作集有界回归 | 517 通过 | 517 通过 |
| Runtime 库 | 657 通过，1 既有忽略 | 659 通过，1 既有忽略 |
| Compose 库 | 57 通过 | 57 通过 |
| 相关 Compose 集成 | 17 通过，5 既有忽略 | 17 通过，5 既有忽略 |
| 相关 Runtime 集成 | 190 通过，1 既有忽略 | 190 通过，1 既有忽略 |
| Conformance | 35 通过 | 35 通过 |
| Python relay / HTTP / tier | 分阶段 36 + 7 + 2 通过 | 分阶段 36 + 7 + 2 通过 |

Windows 五包全目标 Clippy、全工作区 `check --all-targets`、`fmt --all -- --check` 通过；最终 Linux Native 构建通过。首次编译的 ID 排序类型问题已改用底层 UUID；首次 Clippy 指出的手工整除判断已改为 `is_multiple_of`。原始失败日志保留。最后这项等价 Rust 写法调整及安全诊断格式补充后，双平台 Contracts/Provider、HTTP 7 项重新通过；Context 源码与其 517 项验证时完全相同。控制器另有本地成功/拒绝两个 HTTP 情景通过，无外部模型调用。

完整命令、源 SHA、stdout/stderr 与结果见 [初阶段 Windows](../../experiment-evidence/tb154-long-task-cost-review-20261024/validation-windows.json)、[初阶段 Linux](../../experiment-evidence/tb154-long-task-cost-review-20261024/validation-linux.json)、[最终 Windows](../../experiment-evidence/tb154-long-task-cost-review-20261024/delivery-validation-windows.json)、[最终 Linux](../../experiment-evidence/tb154-long-task-cost-review-20261024/delivery-validation-linux.json)。它们是本地定向验收与全工作区编译检查，不是全仓测试或远端 CI。

完整读取范围为本轮变更函数、直接回归和付费控制器；Runtime 指令续跑、Compose 维护接线、Context 准入及 provider 路径属于局部读取。未覆盖全仓逐文件审查。静态设计风险与执行证明分别记录在 [审查范围](../../experiment-evidence/tb154-long-task-cost-review-20261024/review-scope.json)。

## 有界付费结果

冻结计划为同一新 ELF 的 ABBA 四个 fresh Task：`CurrentStateLast + ProviderDefault` 与 `ProtocolBeforeContext + ProviderDefault`，两个 seed。任务要求统计 120 个分区回执，读取并逐个 patch 四个配置文件，写入精确报告，保留其余字节。每臂最多 12 轮；整窗最多 56 次转发、1,000,000 输入、262,144 输出；每请求重试 10、全局 20。三种小型能力探针在业务对照后执行，受同一窗口预算约束。

原路由 `http://127.0.0.1:8317/v1`。实际 HTTP 出向字节与 admission SHA 逐个核对，36/36 均为 `gpt-6.1-sol/high/default`。35 次已知结束响应均报告 default；一次失败无 tier，保持未知。显式指定 default 可避免从项目配置继承 Fast，参见 [官方 Fast 指南](https://developers.openai.com/api/docs/guides/priority-processing)。

| 真实任务 | 业务验收 | 已知输入 token | 已报告 cached token | 精确重复工具调用 | 相邻输入相同前缀中位字节 |
| --- | --- | ---: | ---: | ---: | ---: |
| baseline-a | 通过 | 59,343 | 0 | 0 | 4,134 |
| protocol-a | 通过 | 59,066 | 0 | 0 | 18,394 |
| protocol-b | 通过 | 59,437 | 2,304 | 0 | 20,388 |
| baseline-b | 通过 | 59,542 | 2,304 | 0 | 3,842 |

两组各 16 次逻辑模型调用、20 次工具调用。baseline 实际转发 17 次，包含 1 次上游 `request_timeout/stream_incomplete`；已在授权预算内按同 body 重试恢复，未知输入 39,921 / 输出 24,576 预留不释放。四个 Native 均 exit 0，checkpoint 校验及事件 drain 通过。OperatorClosureOnly 下，业务产物验收通过没有将持久 Task 标为 completed：四者仍 active，`task_completed=false`；`runtime_actor_closed` 报告为 false，未伪造关闭确认。

已知输入合计 118,885 → 118,503，差异仅 -382（-0.32%）；baseline 另有未计入已知 token 的未知请求，因此不能当作完整费用比较。两组 cached 总量均为 2,304，未见缓存命中改善。前缀字节是本地 canonical input 的结构指标，不是服务端 token、KV 命中或账单证据。

精确工具重复和同版本范围重复读取均为 0 → 0；跨 Context/协议的完整回执重复正文为 316 → 316 字节，两组均已很低，不能声称本轮继续减少。29 个实际回执引用逐一验证唯一原文来源。相同任务状态配对共 16 组，完整细项见 [输入审计](../../experiment-evidence/tb154-long-task-cost-review-20261024/paid-live/input-audit.json)。

实际输入最大的后续优化空间在保留的历史工具回执：每组 16 次已知请求累计工具回执正文 187,966 字节，约占正文加 schema 字节的 42.9%；工具 schema 为 93,120 字节，约 21.3%；选中 Context 正文为 29,458 字节。两组这些内容规模一致。它们是累计内容字节，不是额外重复、计费 token 或可直接删除的证据。供应商逐条归因只在部分请求上通过校验，不能扩展为整窗 token 构成结论。[组件计量](../../experiment-evidence/tb154-long-task-cost-review-20261024/input-components.json)

三种小型形状均收到 HTTP 200 和完成响应：普通 `input_text`、显式零断点 options/30m、用户 input_text 上的显式断点/30m。三个探针 cached/write 均报告 0，缺少 per-TTL 写入计量。这只证明这些小型请求在当时被路由接受；没有覆盖复杂历史/function output 边界，不能确认完整自适应缓存可投入生产，也不能解释 TB153 旧请求的具体 400 原因。旧请求未重跑，旧拒绝没有改写成“不支持某参数”。

整窗 36 次转发、1 次重试、35 次已知结束；已知输入 238,306 / 输出 3,415 / cached 4,608。一个新 unknown 保留；三探针包含在这些总数内。relay 已关闭且 active=0，未启动自动付费后继。证据见 [冻结计划](../../experiment-evidence/tb154-long-task-cost-review-20261024/paid-live/plan.json)、[独立终态审计](../../experiment-evidence/tb154-long-task-cost-review-20261024/paid-audit.json)、[持久账本审计](../../experiment-evidence/tb154-long-task-cost-review-20261024/paid-live/ledger-audit.json)。

## 下一优化优先级与限制

1. **追加约束的长期保留与撤销。** `current_directive` 保留最新指令，普通旧 UserMessage 可以退出工作集。这是静态风险，尚未在本轮复现为 Native 业务失败。需要定义约束追加、范围、替代、撤销和 checkpoint 语义，再设计有界保留，不能把所有用户文本永久 pin。
2. **Dynamic 摘要预算。** 当前只有压缩器挂载开关使用 `MaintenanceBudget`，逐次 call/token/backoff 尚未接入；摘要还会在 `ingest(UserMessage)` 的 episode 轮换中执行。应做覆盖 ingest/maintain 的操作预算及取消/unknown 计量，不能仅在 maintain 开头重置额度。本轮真实任务明确关闭维护模型调用，未掩盖此缺口。
3. **已消费的大型历史回执。** 本轮量化显示其是主要输入组成。后续应在消费、版本与覆盖事实满足后研究渐进投影和按需取回，并与缓存稳定边界一起验证；直接删除可能损害计数、复验和准确性。schema 也必须按当前实际可用能力处理，不能为了缓存冻结工具面。
4. **完整缓存计量与长程混合质量。** 小型形状通过不足以确认复杂协议和 per-TTL 写入收费。仍需完整读写计量、路由/定价确认及多轮摘要、GC、恢复混合序列验收。每用户回合 admit/derive 配额的长期可用性仍是独立设计项，本轮没有按模型轮次放宽。

一万轮合成回归证明特定工作集与召回边界，四个有限真实任务证明本次配置下的业务 smoke；都不能替代长程真实业务质量、稳定降费或缓存因果证明。

共享工作树起点 `main@50bccd2086bb7a6cce6adb7638635bb74440f027`，833 条既有状态。736 个基线源文件中本轮修改 7 个，729 个字节保持；无暂存、提交或清理他人改动。最终源 SHA `01228d680e46b429a7432e578b38a2674e4bde96e08fa1ee86ac4672aed1da0b`，最终 ELF SHA `36a8afba0b96b3fdbdc9b61002abb663b2f40863c79b55391f0930ad0949e0ac`。TB150–TB153 共 5,373 个封存文件已逐个复核，历史 unknown 保持。[源变化清单](../../experiment-evidence/tb154-long-task-cost-review-20261024/source-delta.json) · [历史封存复核](../../experiment-evidence/tb154-long-task-cost-review-20261024/historical-seals-verified.json)
