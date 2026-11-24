# HTTP 200 SSE 碎片流的总字节上限修复（2026-10-09）

**后续真实验收发现并补齐了随机 `obfuscation` 填充的合并兼容点。** 本文记录初版的本地修复阶段；最新 v2 双平台13项、实际 Native及真实供应商验证见 [live acceptance](SSE_WIRE_FRAGMENTATION_LIVE_ACCEPTANCE_20261009.md)，用户已明确授权随后跑 [TB78完整自主复测](TB78_SSE_BUFFER_AUTONOMOUS_RETEST_20261009.md)。下文“没有真实供应商调用/没有新完整窗”仅指本文最初本地验收切片，不替代后续事实。

用户要求查明并解决 TB77 第 160 次请求在 HTTP 200 SSE 中触发 8 MiB 上限的问题。本次已修复仓库 relay 的实际缓冲 Responses 接收路径，并完成 Windows/Linux 专项回归及实际 Native 消费验证。修复消除了小增量被重复 SSE 包装放大后误撞原始传输总量上限的机制；没有提高有效响应上限，也没有将旧未知请求重新认定为成功。

本次是本地修复切片，`target/tb78-sse-wire-repair-20261009` 仅为日志/fixture 目录名，不代表新的付费 TB78 完整复测窗。真实供应商请求 0；未重放 TB77 第 160 次请求、恢复旧 Task/checkpoint 或向 benchmark 候选导入诊断。

## 原始证据与原因

原始事实来自只读 [TB77 provider receipt](../../../target/tb77-autonomous-e2e-session-observation-20261009/provider-receipt.json)，并保持 [TB77 最终报告](TB77_SESSION_DIAGNOSTICS_AND_RETEST_20261009.md)和[独立最终审计](TB77_FINAL_AUDIT_20261009.json)：

| 事实 | 原始值 |
| --- | --- |
| 尝试 | 160；此前 159 次已完成结算 |
| HTTP / 本地错误 | 200 / `response_bytes_limit` |
| 接收传输字节 / 原上限 | 8,388,795 / 8,388,608 |
| 最大 SSE 单行 | 6,590 字节；诊断为 `response.in_progress` |
| 完整派发事件 | 32,689 |
| `response.function_call_arguments.delta` | 32,672 |
| 完整 `response.completed` / usage | 未收到 / 缺失 |
| 向 Native 交付字节 | 0 |
| 保留未知预约 | 142,325 input / 24,576 output |

旧 receive loop 在解析 SSE 之前对每个 `read1(16384)` 累加原始 wire 字节，一旦超过 8 MiB 就抛错。每条小 delta 都重复 `event`、`type`、`item_id`、`output_index`、`sequence_number` 等包装；因此有效参数可以很小，传输累计量却提前触顶，截断随后的终态与用量。HTTP 200 只说明已开始响应，并不证明完整推理成功或用量可结算。

这是对本地上限触发位置及传输碎片放大机制的确认。原窗口没有保存响应正文，不能重建第 160 次请求的精确 delta 内容、有效参数大小、是否存在重复增量或它本来会不会产生正常终态。新 fixture 复现同类机制，不冒充原响应重放。

官方 [Responses streaming events 契约](https://developers.openai.com/api/reference/resources/responses/streaming-events)将 function arguments delta 定义为部分字符串，并给出 item、output index 与 sequence 字段；`done` 携带完整参数。合并只改变相邻增量的包装粒度，保留字符串、路由身份、顺序及终态快照。

## 实现与生产接线

生产修改位于 [credential_relay.py](../../../scripts/terminal_bench_pilot/credential_relay.py) 的 `_ResponsesSseBuffer` 和 HTTP receive loop；[run_autonomous_e2e.py](../../../scripts/terminal_bench_pilot/run_autonomous_e2e.py) 已有的 `api_safe_tool_names=True`、`require_retry_authorization=True`、`buffered_inference_only=True` Responses 配置实际进入这条路径，不需要改 runner、预算或 Core。

- 用有界 `bytearray` 保存规范化后的完整响应，保留内容和最终交付仍分别限制为 8 MiB。当前事件受单事件限制；待合并文本最多 16 KiB。零长度增量仅增长整数计数，不积累空字符串列表。
- 仅合并相邻的 function arguments、output text、reasoning summary text、refusal 字符串 delta。必须具有一致的 event header、item/index/路由和额外 metadata；保留最后一个原始 sequence number，不虚构连续序号。
- 参数交错、额外字段变化、序号重复/倒退、SSE id/retry/comment、未知事件、done 和终态保持原顺序。每个字符原样拼接，不猜重复、不删参数、不改终态快照。
- 原始 wire 总字节改作观测字段，缓冲 Responses 不再把重复包装量当有效响应大小。增加模式、合并数量、规范化字节与各 delta 的 UTF-8 字节计数；不记录正文或原始 item ID。
- 移除这条路径的原始总量判断后，为未完成行补独立 8 MiB 硬界。只有完整合法 JSON 内的 typed unrequested encrypted reasoning 仍可按既有规则丢弃；前缀不是丢弃权限。单行、单事件、idle/absolute timeout、输出 token/总预算限制保留。
- 完整终态和有效 usage、durable ledger 结算仍先于预约释放与交付；缺终态、协议/内容越界、未知用量均按原围栏处理。没有增加重试白名单，也没有自动冲销旧未知预约。
- 未缓冲路径和 Chat 路径保留原 wire 总量上限与流式行为。本次修复范围是发生 TB77 故障的完整缓冲 Responses 路径；未把这些模式改成新的调度或恢复权威。

RuntimeActor / Core / TaskAnchor / Checkpoint / OperatorClosureOnly 未改；本次没有 Rust 生产修改。工作树原有差异未暂存、提交、覆盖或清理。

## 实际验证

回归文件：[test_terminal_bench_sse_wire_budget.py](../../../scripts/tests/test_terminal_bench_sse_wire_budget.py)。本地 HTTP provider 只发标准 typed 小 delta，无 padding 或人工巨大字段；同一有效 JSON 参数逐字符拆分，重复包装形成超过 8 MiB 的流。

| 本地 HTTP → relay → Native → Core 指标 | Windows | Linux |
| --- | ---: | ---: |
| 第一响应原始 wire 字节 | 9,544,503 | 9,544,503 |
| 有效参数 UTF-8 字节 | 32,721 | 32,721 |
| 原始 arguments delta 数 | 32,721 | 32,721 |
| 合并减少的事件 | 32,719 | 32,719 |
| 规范化响应字节 | 99,814 | 99,814 |
| 实际交付 Native 字节 | 99,804 | 99,804 |
| 工具开始 / 完成 | 1 / 1 | 1 / 1 |
| 文件内容字节 / 逐字节一致 | 32,672 / true | 32,672 / true |
| Native exit | 0 | 0 |
| 本地 provider 调用 | 2：工具结果后正常 final；无重发 | 2：工具结果后正常 final；无重发 |
| checkpoint saved / Task 持久完成 | true / false | true / false |

旧代码面对相同类 HTTP fixture 在终态前返回 502，失败日志为 [regression-before-r3.log](../../../target/tb78-sse-wire-repair-20261009/regression-before-r3.log)。早期两次 fixture 配置错误也保留在该目录，不计作产品复现。

实际 Native 验证使用当前已有 Windows EXE SHA `43232bcf69336c217b401581efa7f6f84427e6bd8bdc32b576192aae00b259e9` 和 TB77 冻结 Linux ELF SHA `5e6df12c7a74070dd9334f96e6741b2d6b8e6dddc8e476332a6bc4553d173c02`，分别在新建隔离工作区/状态目录运行，只授予 fixture 文件路径的 WorkspaceWrite。原 call ID 经下一轮 `function_call_output` 保留。两个生成文件 SHA 均为 `007f7259aea79aefa4068917b801e8b9cb63b35f06aa8c2a1bfe49d2426a0823`。完整 local receipt、typed events 和结果位于 [Windows result](../../../target/tb78-sse-wire-repair-20261009/native-windows-r2/result.json) / [Linux result](../../../target/tb78-sse-wire-repair-20261009/native-linux-r2/result.json)。这些新 fixture Task 不导入旧状态；普通 final 仍为 `awaiting_operator_review`。

| 验证命令 / 范围 | 结果 |
| --- | --- |
| `python -B -X utf8 -m unittest discover -s scripts/tests -p test_terminal_bench_sse_wire_budget.py -v` | Windows 11 / 11 |
| WSL Ubuntu `python3 -B -m unittest discover -s scripts/tests -p test_terminal_bench_sse_wire_budget.py -v` | Linux 11 / 11 |
| 两平台同方式 `test_terminal_bench_relay.py` | 各 34 / 34，最终整组通过 |
| Windows `test_terminal_bench_stream_completion.py` | 7 / 7 |
| Windows `test_terminal_bench_retry_gate.py` | 17 / 17 |
| Windows `test_terminal_bench_attempt_ledger.py` | 7 / 7 |
| Windows `test_terminal_bench_inference_retry.py` | 11 / 11 |
| Windows `test_terminal_bench_autonomous_e2e.py` | 22 discovered：21 passed / 1 skipped；Windows 缺真实 Harbor SDK |
| `python scripts/compact_cargo.py test -p provider-openai responses::tests -- --test-threads=1` | 28 / 28；187 中的 Responses mapper 定向检查 |

专项负面验证包括：超过 8 MiB wire 但缺终态仍 502/零交付/保留预约、下一请求 423且上游仅一次；真实保留内容越界仍拒绝；未完成 opaque reasoning 行有硬界；4 万条空增量内存峰值小于 512 KiB；Unicode/转义逐字符一致；交错身份、额外字段与 SSE reconnect metadata 保留；长 sequence number/metadata 加控制字符时，合并计算序列与 JSON 转义空间，不把原本合法的小事件合成超限行；新 receipt 不泄漏 fixture 路径、正文或原始 item ID。

Windows 某次完整复核 33 / 34，既有 `test_provider_request_interval_paces_a_serial_trial` 到达间隔测得 46 ms，低于 60 ms 断言；该项未走本次改动的 Responses 缓冲路径。保留 [失败日志](../../../target/tb78-sse-wire-repair-20261009/relay-tests-final-windows.log)，随后[单项重跑](../../../target/tb78-sse-wire-repair-20261009/pacing-isolated-rerun.log)和[整组串行重跑](../../../target/tb78-sse-wire-repair-20261009/relay-tests-final-windows-rerun.log)均通过。没有改节流代码或放宽断言，不能据重跑掩去该波动，也没有把它认定为已修复的独立问题。

全部验证日志/命令范围和 SHA 见[机器证据](SSE_WIRE_FRAGMENTATION_REPAIR_20261009.json)。文档结构检查与本次文件的 diff whitespace 检查已通过；这不是全仓库 CI。

## 保留与限制

再次核对 TB77 514 Cargo/Rust 冻结源文件：漂移 0；manifest、原 plan、grants、Linux ELF SHA 与启动冻结值一致。原 provider receipt / ledger / retry evidence、run-result 及三个最终审计文件的 SHA 在报告收尾前后相同。Python relay 的工作树修复没有改 frozen controller 副本，也未改旧 checkpoint、候选、数据库或 Docker 资源。

TB77 reward 仍为 0，正式 18 项 12 通过 / 6 失败，Task 未持久完成；142,325 input / 24,576 output 和更旧未知预约全部保持。本次不将传输修复或本地 Native exit 0 表述为原迁移业务成功或 Plus 费用结算。

本次未做真实供应商复测：当前本地 8317 gateway 在 Windows 与 WSL 均无监听；未为此启动/更换身份或重放未知请求。双平台本地验证已覆盖本次 HTTP receive 故障和实际消费者，但不提供未来上游分片行为、长自主窗、全 CI 或业务验收结论。tb77 自动触发此前已按最终审计删除，本次未新建自动化或付费预算。
