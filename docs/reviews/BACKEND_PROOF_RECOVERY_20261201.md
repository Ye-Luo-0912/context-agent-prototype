# 复核耗尽、两版同输入回执和 Rolling 正文回收

本轮在 `codex/backend-proof-recovery-20261201` 实施，源码候选 `abbe4d8f` 基于 `5fccdf53`。冻结对照和两个平台的历史证据保持原路径。

## 上轮 15 个复核耗尽案例

从上轮真实对照的 24 份运行归档中逐份读取 Core 事件、原生时间线和转发回执。15 个耗尽案例各按账本使用了两次复核，共 30 次。期间实际有 35 个包含复核标记的转发，均取得完成回执。额外的转发发生在同一复核阶段内继续工具工作时，仍按原任务预算计量。

旧版复核要求模型在仅允许 cases 的公开交付指令下，私下再生成完整 review 对象。模型没有在专门的复核数据中收到被隔离的上次工具草稿。模型也要自行重构可用的源码范围。可从原始工具开始、结束回执连起来的纠正提交覆盖 8 个耗尽案例。实测出现过只交 cases、JSON 畸形、引用表外路径、分支说明错误，以及把未观测调用 ID 写进可选证据字段导致工具拒绝。旧日志只持久化最终公开正文和工具提交，部分纯文本纠正稿不可重建。逐项审计对不能直接归因的案例保留未知。

修复明确区分私有校验对象与用户可见正文。复核回合包含有界的上次公开草稿数据、已验证的读行窗口和本轮检查结果。无整数结果且无记录声明的案例用原场景 ID 绑定输入，私有证据可以只提交分支和范围。整数和声明式记录仍核对输入与计算。task.manage 的已激活复核说明明确如何提交私有对象，复核数据从公开输出隔离。每份检查会产生不含正文与路径的错误计数，后续可以区分提示抵达和模型的具体失败。两次复核预算及任务总预算维持原设置。

## 两版同输入回执

注册的 node.compare v6 在有 Task 封存基线时，用同一模块、导出和 JSON 输入分别测量原版与当前版。原版、当前版结果摘要与版本摘要通过同一次可信运行的调用和操作身份关联。缺少原版时，change 只能生成当前版断言证据。旧回执缺少原版观测时保持原证据等级。

对同一输入的错误断言，只有后续不同操作在同一来源版本测得原版和当前版值均一致，并用该值通过修正断言，才能解除旧断言的重查状态。旧失败仍可核对。用户明确的例子与实际值冲突时，用户要求仍保留为未满足。Windows 原生 CLI 实测了错误预期 10、实际两版均为 20 的修正。另一输入的错误保留。

## Rolling 休眠正文回收

关闭命名会话后，操作员可执行以下本地命令。

```text
agent-session --settings=<配置> --session=<名称> --gc-checkpoint-bodies --jsonl
```

命令持有命名会话锁和正文库独占租约。活跃的 Rolling 进程持有同一正文库的共享租约。枚举局限于该作用域下的保留检查点，逐份校验外层摘要、运行时结构和 Rolling 引用。在完整目录与保护引用确认后，仅移除失去保留检查点引用的摘要命名普通文件。损坏、混合或不完整的清单使回收中止。原生 Host 回归覆盖活跃会话拒绝、旧新版本同时保护、损坏清单拒绝，以及检查点保留期结束后实际回收旧正文。

## 原题原裁判复测

冻结题目、项目文件、模型、顺序、裁判及其发送和记账实现均与上一轮完全相同。两轮交错，每组 8 个任务。每会话最多 16 次转发，本轮总上限 384。原有输入与输出限制、两次复核、子 Agent 配置及权限也保持一致。

| 组选项 | 独立合格 原→现 | 中位耗时 原→现 | 实际转发 原→现 | 已披露 Go allowance 原→现 | 本轮扣减未披露 |
| --- | ---: | ---: | ---: | --- | ---: |
| 单 Agent | 6/8 → 8/8 | 27.765 s → 23.070 s | 41 → 41 | 无 Go 回执 → 无 Go 回执 | 41 |
| 独立顺序子 Agent | 7/8 → 7/8 | 41.641 s → 32.163 s | 70 → 64 | 0.00093672 → 0.00059844 | 62 |
| Dynamic 子 Agent | 7/8 → 8/8 | 36.258 s → 32.704 s | 66 → 70 | 0.00124833 → 0.00053115 | 68 |

独立合格从 20/24 增至 23/24，内部复核确认从 9/24 增至 23/24，复核耗尽从 15/24 降至 0/24。实际扣复核额度从 40 次降至 23 次。顺序组有一升一降。唯一未合格样本是首轮长证据工作室顺序组，第 5 次子请求输出上限 768 token，供应商报告 858 token，原用量保护在复核前中止任务，裁判保留失败。

双方都合格的匹配样本中，单 Agent 的中位耗时为 27.766 → 21.570 秒，独立顺序组为 38.969 → 32.1635 秒，Dynamic 为 36.797 → 30.594 秒。

本轮 175 次实际转发均有结算状态。只有 4 笔 Go 披露扣减，合计 0.00112959 allowance、已披露现金 0。上一轮 Go allowance 合计 0.00218505，177 笔全部披露。本轮 171 笔缺金额披露，路由归属也不明，无法核算总实扣差异。


## 验收和证据

| 验收 | Windows | Ubuntu WSL |
| --- | --- | --- |
| 构建及全目标严格 Clippy | 全工作区构建通过 | 原生 Host、CLI 和上下文服务构建通过 |
| 原生场景、公开交付、崩溃恢复 | 15/15、28/28、3/3 | 15/15、28/28、3/3 |
| 原版与当前版同输入回执 | 通过 | 通过 |
| Host 恢复和回收，依赖边界 | 5/5、3/3 | 5/5、3/3 |
| 上下文和服务测试目标 | 64 项通过 | 64 项通过 |

Windows 契约库 302 项，Runtime 库 796 项并保留 2 项既有忽略，自治执行 57 项、只读调查 8 项及 CLI 8 项通过。现有学习脚本 24 项、冻结裁判 9 项、冻结样本 3 项通过。最终代码的原裁判本地对照 24/24。另直接用 CLI 对专用测试会话回收了一份 50 字节无引用正文，重复执行回收 0。实际 Node 比较回执也通过了独立脚本重放，错误预期关联至修正结果，另一输入继续列为未解决。

```text
cargo build --locked --offline -j 4 --workspace
cargo clippy --locked --offline -j 4 --workspace --all-targets -- -D warnings
cargo test --locked --offline -q -j 4 -p agent-host -p agent-conformance --test host_restore --test dependency_boundaries -- --test-threads=2
cargo test --locked --offline -q -j 4 -p agent-contracts -p agent-runtime --lib --test autonomous_execution --test read_only_research -- --test-threads=2
cargo test --locked --offline -q -j 4 -p context-baselines -p agent-context-service -- --test-threads=2
cargo test --locked --offline -q -j 4 -p agent-tui --bin agent-session
python -B scripts/scenario_review_native.py --binary <agent-session> --output <新目录>
python -B scripts/scenario_public_delivery.py --session <agent-session> --host <agent-host> --output <新目录>
python -B scripts/scenario_review_crash.py --binary <agent-session> --output <新目录>
python -B scripts/comparison_same_input_native.py --binary <agent-session> --output <系统临时盘新目录>
```

双平台原生回执、严格检查和二进制标识分别记录在 `final-native-exits-win.json`、`final-rust-exits-win.json`、`final-exits-wsl.json` 及对应日志。远端工作流待合入时记录。


本轮证据根目录为 `D:/Users/Ye_Luo/APP/cap-evidence/backend-proof-20261201`。上轮审计脚本和逐案结果为 `audit_frozen_exhaustion.py`、`frozen-exhaustion-audit.json`。冻结复测适配程序为 `frozen_retest.py`，原始产物、评测发送与原裁判函数保持冻结。该程序只绑定新二进制与其干净源码提交，校验原版本二进制和每个原评测文件的摘要。新的运行目录和物理资源申领独立于原试验。逐组三臂结果为 `retest-live/summary.json` 和 `retest-delta.json`。
