# 场景交付、输入操作数与冷恢复预算

本轮修复以复审提交 `39e0d28e` 为起点，实现提交为 `96ee8ab8`。最终验证树 `98613bce9a687924592e6b7867bc15ab90c7b02c` 位于 `codex/backend-terminal-and-input-binding`，在隔离工作树合并了 2026-12-01 核对时的目标主线 `dd7b7046`。本轮变更沿用 Runtime 回合编排、Core 操作授权和现有恢复事实。

## 公开交付

- Runtime 以当前任务的场景请求和复核阶段决定公开投递。复核候选先缓冲，最终只发布选出的公开答复。普通 JSON 的 `review` 和 `cases` 可作为业务字段，实时提交和重开均保留原文。
- Core 持久记录完整的工具调用，在同序号的订阅事件里隐藏场景中的 `task.manage.final_answer`。操作标识与回合绑定的事件让离线审阅识别私有草稿。被截断的 JSON 同样适用。
- `needs_user_input`、`blocked` 和其它提前终止在有待处理的复核候选时记录类型化的未确认结果和原终止原因。在尚未调度复核时，明确的场景请求也能保护信封。可用公开草稿仍可交付，缺少公开草稿时记录失败。
- 重开只对有场景来源链的旧回合重做公开投影。另用 16 份修复前的 Chat／Responses、Host／CLI 回执只读复审，业务 JSON 保真，已知场景的公开视图得到保护。545 个原始文件的前后摘要一致。

实现入口见 [Runtime 场景终止](../../crates/agent-runtime/src/actor/autonomy.rs)、[Core 事件投影](../../crates/agent-core/src/authority.rs) 和 [命名会话审阅](../../crates/agent-compose/src/sessions/review.rs)。

## 输入操作数与独立裁判

`record.v1` 增加可选的 `calculations`。每个结果 JSON 指针可以绑定运算符、操作数次序、实际输入指针 `i:`、来源记录字段 `r:`、另一个已绑定结果 `o:`、整型常量和嵌套运算。复核仍校验来源版本、实际步骤和值。省略声明时沿用既有记录契约。以下为选中记录的克重乘以原始输入数量的声明。

```json
{
  "calculations": {
    "/grams": {"op": "mul", "operands": ["r:grams", "i:/1"]}
  }
}
```

六个场景含同一商品数量 3 和 4，以及阈值和提前返回路径。八个留出对照覆盖算术、来源行、选错记录、条件提前返回、数量、运算符、操作数互换和单位换算。四个新增反例均要求第二次复核，纠正后独立裁判每项通过 6/6。交换操作数的反例在第一次交付中数值已经正确，第二次复核验证的是字段角色和来源。声明仍以受限的静态来源和整型计算为范围，完整业务行为继续由独立裁判验收。[声明解析](../../crates/agent-runtime/src/scenario_record.rs) · [操作数规则](../../crates/agent-runtime/src/scenario_trace.rs)

## 长任务恢复

`agent-session --review` 并列显示检查点预算与当前可验证的持久预算，并校验 Task、Core 日志标识、供应商配置、检查点及计数。无法读取或归属不一致时，审阅提示检查持久记录。已转发用量未知时，审阅提示对账且不生成续跑命令。恢复执行仍由 Runtime 和 Core 裁决。

| 进程中断处 | 检查点已用决策 | 持久账本已用决策 | 显式尝试恢复后新增本地请求 | 结果 |
| --- | ---: | ---: | ---: | --- |
| 已调度 | 2 | 2 | 3 | 交付 |
| 已转发、用量未知 | 2 | 3 | 0 | 未确认，需对账 |
| 已结算 | 2 | 3 | 3 | 交付 |

用同一个 Windows 原生 Rolling 服务分别测量每 Task 2 KiB 和 4 KiB。每种负载在 1、32、128、512、1,024 个 Task 各完成 12 次冷恢复并检查旧焦点与当前正文隔离，共 120/120。1,024 个 Task 的未压缩引擎检查点从 2,608,311 增至 4,705,463 字节。冷读至工作集投影 p95 分别为 206.930 和 276.181 ms。两轮是串行执行的本地观测，背景负载可能影响时延。后续优先在多轮改写、冷热分布、目标设备上量化写入和恢复，再决定如何分离休眠任务正文。

## 三种上下文策略与学习

冻结原订单与通知两题、原评分、同一任务预算和固定动作，Windows 原生执行两轮。单 Agent、独立顺序和 Dynamic 每组各 4/4 独立合格，合计 12/12。单 Agent 每题 8 次本地请求，其余两组每题 11 次。本地墙钟按每组四个任务的中位数计算。

| 策略 | 独立合格 | 本地请求合计 | 本地耗时中位数 |
| --- | ---: | ---: | ---: |
| 单 Agent | 4/4 | 32 | 1.883 s |
| 独立顺序上下文 | 4/4 | 44 | 2.493 s |
| Dynamic 子 Agent | 4/4 | 44 | 2.282 s |

此样本验证运行、报告和计量链，模型策略选择与现场时延需要真实模型样本。实际供应商请求为 0。

将两轮既有真实归档重新导入学习，原生答复用原裁判重算。两轮各 13 条学习事件，原评分 12/12 一致。既有实测的整题合格记录仍为第一轮 0/6、第二轮 2/6。学习证据进入候选生成和离线回归，是否采用及回退由操作员控制。

下一轮验证使用多个独立项目与长短证据，交错安排三组并重复样本，比较合格率、耗时和每份合格交付的可归属扣减。子 Agent 继续显式启用。优先使用隔离的常规上下文验证子调查能否交回足够紧凑、可重验的来源；Dynamic 是否推广取决于长证据任务中的配对收益。自我迭代先落在可版本化的提示、工具描述和收尾策略候选，采用前用独立留出和回滚检查验证。

## 验证矩阵

| 验收 | Windows | Ubuntu WSL |
| --- | --- | --- |
| 最终构建 | 工作区构建通过 | Host 与 CLI 构建通过 |
| 公开交付 `scenario_public_delivery.py` | 28/28 | 28/28 |
| 原生场景与只读交接 `scenario_review_native.py` | 14/14 | 14/14 |
| 三个崩溃切点 `scenario_review_crash.py` | 3/3 | 3/3 |
| 工作区所有目标严格 Clippy | 通过 | 通过 |
| Rust 定向回归 | Core 库 84、Compose 库 180、Runtime 库 796、自治执行 57、只读调查 8、依赖边界 3、最终 CLI 7 通过。Runtime 库保留 2 项既有忽略 | 场景验证 10、只读调查 8、依赖边界 3 通过 |
| Python 与文档 | 四套工作流 Python 回归 743 项，721 通过、22 跳过。冻结裁判 9/9。fmt、文档、分片覆盖和差异空白检查通过 | 原生场景脚本按上表执行 |

前一组合树 `7a3c5013` 用于 Windows 后端 Rust 回归与四套 Python 回归。与最终树的后端生产差异仅为 CLI 事件写出条件的等价整理，所有原生场景和 CLI 单测在最终树复跑。原组合树首次 Ubuntu 公开测试有一个既有 CLI 用例触发 30 秒上限。同一二进制的单项和整套重跑通过，最终组合树首次运行通过。初次双平台严格 Clippy 发现同一处 CLI 嵌套条件，整理后两端均通过。Ubuntu 工作区全目标已严格检查，全工作区二进制链接受 WSL 物理盘余量限制，验收以 Host 与 CLI 的构建和原生运行作为该项本地证据。远端工作流状态仍待候选合入时记录。

原生工具按下列入口复跑。各输出目录使用新路径。已保存执行命令、摘要、退出状态、原始运行轨迹和同一构建身份。

```text
cargo build --locked --offline -j 3 --workspace
cargo clippy --locked --offline -j 3 --workspace --all-targets -- -D warnings
cargo test --locked --offline -q -j 3 -p agent-core -p agent-compose -p agent-runtime --lib --test autonomous_execution --test read_only_research -- --test-threads=2
cargo test --locked --offline -q -j 3 -p agent-conformance --test dependency_boundaries
python -B scripts/scenario_public_delivery.py --session <session> --host <host> --output <public>
python -B scripts/scenario_review_native.py --binary <session> --output <native>
python -B scripts/scenario_review_crash.py --binary <session> --output <crash>
python -B scripts/rolling_context_scale.py --binary <context-service> --output <rolling> --tasks 1 32 128 512 1024 --samples 12 --body-bytes 4096
```

本地证据都位于 `D:/Users/Ye_Luo/APP/cap-evidence`。

| 路径 | 内容 |
| --- | --- |
| `backend-terminal-candidate-20261201` | Windows 最终构建标识、原生退出回执和三组两轮 `triad-1/summary.json`、`triad-2/summary.json` |
| `backend-terminal-linux-lint-fix-20261130` | Ubuntu 最终构建、全部命令与退出回执、源码前后核对 |
| `backend-terminal-final-20261130` | Windows 后端、Python、2 KiB／4 KiB Rolling 测量及前一组合树的回执 |
| `scenario-public-terminal-legacy-final-20261201` | 修复前日志的原始摘要与公开重开结果 |
| `backend-terminal-archive-20261130/summary.full.json` | 既有两轮学习与评分复算，525 个原始文件的前后摘要一致 |
