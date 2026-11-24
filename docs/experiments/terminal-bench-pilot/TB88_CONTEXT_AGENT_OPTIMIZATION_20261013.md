# TB88 轨迹/上下文四项仓库优化 — 2026-10-13

状态：`IMPLEMENTED_LOCAL_VALIDATED_SUPPLIER0`。本次将用户确认的四项机制修复落实到当前工作树，并通过本地生产链回归。旧 TB88 原裁判仍为 reward 0、18 项中 14 通过/4 失败；本次没有新的付费业务成绩。

| 轨迹问题 | 当前实现 | 事实边界 |
| --- | --- | --- |
| 调用与具体要求、源码版本和运行模式缺少关联 | `task.manage.validation_checks` 保存至 TaskAnchor；`process.run/session start.validation_check_id` 关联实际调用；Runtime 保存调用时间、启动环境、子进程结果与两份观察到的源码版本，并跨 checkpoint 恢复 | 检查范围和 runtime_mode 仍是提案；API/exit0 不构成业务 PASS，部署/加载版本与持续覆盖仍 unknown |
| 关联源码在收尾和长上下文中分散或淡出 | 一个声明的源码对优先获得已有的 hash 重验证、正文恢复和 foreground 份额；重打包使用相同源组；两份正文联合分配现有预算 | 不扩大 hash/正文预算，不提升语义终态或存储权限；过期/缺失/截断仍明确不完整 |
| 200 字符等参数越界反复发生 | Core 的实际 schema refusal 生成类型化、有界字段诊断；独立保存最多两行提示；无关成功不清除，成功替换被拒字段才退役 | 不裁剪或重写原参数，不放宽权限和 schema；纯参数拒绝不是业务失败或完成债务 |
| 验证头中的 ok 容易与子进程成功混淆 | `api_ok` 与 native `process` 状态/exit/success 分列，`requirement_success` 保持 unknown；旧 `basis_current` 改名为 `world_epoch_matches`，具体源码 currentness 独立计算 | 时间/宿主/环境模式和 workspace epoch 不等于独立部署验证 |

检查关联按提案内容 SHA 绑定。改变 requirement/source_paths/runtime_mode 会使旧关联失效；同一会话的后继 poll 还必须匹配原始 start_operation_id，不能把旧子进程重新归到新要求。

新增检查图是低权限 user 数据，有限 1536 字符，并在 Context materialize 前计价。现有 2048 字符 TaskProgress、行动修复、决策预算和 session 通道保留。源码仍通过公共 Context/已观察正文通道取得，不让工具私读记忆库。

## 实际验证

| 检查 | Windows | Linux |
| --- | ---: | ---: |
| Contracts / Core / Runtime 单元 | 212 / 163 / 514；Runtime 1 既有忽略 | 212 / 163 / 516；Runtime 1 既有忽略 |
| 实际 headless Native → Core → broker → 本地 Responses HTTP | 8 通过 | 8 通过 |
| ContextSimple | 474 通过 | 474 通过 |
| Conformance | 16 单元及相关集成通过 | 16 单元及相关集成通过 |
| trusted/foreign compose 事实通道 | 4 通过 | 由 Contracts 伪造清洗、Native 与 conformance 覆盖；本次未单独重跑该 compose target |
| Clippy | 全 workspace/all-targets，零 warning | 受影响六 package/all-targets，零 warning |

`cargo fmt --all -- --check` 通过。Windows 受影响 Runtime 全部测试目标已通过。Linux 在已有固定 Debian12 builder 内执行，network=none、源码挂载只读；builder 未安装 Clippy，因此将已有、同版本 1.97.1 宿主工具链只读挂入后验收，未安装组件。

新增 Native 用例有 21 次 seed 请求和 2 次公共 Core 恢复后的请求，全部本地 loopback、0 供应商。它真实验证了：同 Task/新 Run；长回合与 reasoning 成本压力后两份关联正文仍出现；参数字段提示跨恢复保留；API true 与子进程 exit7/success=false 同时进入后继输入；源码改为新版本后 source_basis_current=false；普通 final 的 task_completed=false。fixture 报告的 70000 output token 仅用于本地 packing 压力，不是供应商 usage 或费用。

既有完整 SSE/opaque 续接、环境控制与未确认使用量围栏保持。旧状态缺少新事实时按 unknown 处理；foreign producer 的 native facts 继续清洗。未打印/上传私有请求或密文，未解码 hidden reasoning。

初期失败和修正保留在独立日志：新增 DTO 的 fixture 初始化；旧显示字段断言；新 Native fixture 对 string/array 公共内容的兼容；Windows 编译文件映射导致的 formatter 1224；builder 缺少 Clippy。生产 codec 未因 fixture 解析失败修改。

## 代码和证据

主要接口在 `crates/agent-contracts/src/validation.rs`、`context.rs`、`execution_facts.rs`；状态关联在 `crates/agent-runtime/src/execution/validation.rs`，Actor 的 CAS/观察/重验证/packing 已接线；Core 的 schema 拒绝和 process/session handler 提供真实事实。新增生产链回归在 `crates/agent-tui/tests/native_fact_channel.rs`。

独立源码基线、实施 diff、每文件 SHA、命令/退出回执和完整本地测试日志保存在 `target/tb88-context-agent-repair-20261013/`；结构化结果见同名 JSON。本次局部完整读取关键定义、直接调用和必要测试，没有声称全仓源码审计或云端 CI。当前分支 main、HEAD 未改变，保留既有工作树改动。

已核 340 份既有报告逐 SHA 不变；原 FINAL_AUDITED、停止回执、原裁判、旧未知和原付费窗不覆写。四项机制的本地验收完成。后续真实模型是否选择并运用这些能力、原题业务是否全通过及是否降本，需要独立授权后的真实测试；本次不自动开始新预算、恢复或监督循环。
