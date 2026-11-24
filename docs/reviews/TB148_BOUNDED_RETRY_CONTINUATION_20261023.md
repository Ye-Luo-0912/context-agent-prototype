# TB148 提高重试并完成有界对照

日期：2026-10-23。用户明确要求“增加重试次数，并继续，不要因为这种外部问题耽误流程”。本轮提高本次验证的重试配置，完成 TB147 尚未启动的三臂。**三臂 Native 均退出 0，业务独立验收均通过；合并原首臂后四个产物场景全部通过，原首臂的 exit 1 和全部未知用量保持原记录。**

开工 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，807 项共享状态保留。沿用 TB147 已验收的 723 源、两版冻结 Linux ELF、模型/路由/提示/初始字节；生产源码改动 0，无重建、暂存、提交或 release/tag。新内容为有界续跑控制器、免费验证、报告与证据。

## 重试与预算

本次验证的单请求额外重试上限由 1 提高到 10，合计全局重试由 2 提高到 20，继续使用 buffered inference、精确 body SHA、durable retry authorization、指数退避及既有 Native/Runtime。成功响应完整落地前，部分工具提案不派发，因此重试不会自动重放 Core 工具副作用。

沿用原四臂总额：56 attempts、输入准入 1000000、输出 262144，每 Task 12 decisions/900 秒，进程授权 0。原段已关闭，不能把未知用量当 0 或重新打开旧账本。新段以独立 ledger 和落盘 carry 文件衔接，先扣除原段所有已知用量、未知预留和重试：

| 项目 | 原段已计入 | 本段剩余上限 |
| --- | ---: | ---: |
| Gateway attempts | 9 | 47 |
| 输入：已知 + unknown 预留 | 79460 + 157514 | 763026 |
| 输出：已知 + unknown 预留 | 1790 + 49152 | 211202 |
| 全局额外重试 | 1 | 19 |

连续 unknown 总界限提高到 11；保守扣除旧尾部 2，本段界限为 9。因此持续全失败时，这个界限会先于单请求 10 次重试触发，不能承诺任何请求都能实际用满 10 次。原时间、转发、输入、输出及 headroom 仍是硬约束，未增加原总用量预算。

新控制器不再仅因单臂 transport exit 1 就结束整个批次。身份和事件排空正常、同一活 relay 仍可准入时，继续后续预定 fresh Task；真实账本/身份/预算/活动请求或 non-retryable unknown 围栏仍阻断。不是关闭围栏或把错误改成成功。

新段只启动 `fixed-a → fixed-b → baseline-b`，从冻结初始文件生成新的 Runtime/Task/Run，不导入旧运行状态、候选或裁判反馈。旧 baseline-a 不重跑。本轮是用户显式授权后的新账本段，不称 same-Native 恢复旧首臂。单个仍活的 Native 内部发生的精确 body 重试则保持原任务身份。

## 免费验证

[`controller/budget_carry.py`](../../experiment-evidence/tb148-bounded-retry-continuation-20261023/controller/budget_carry.py) 独立复算旧 ledger SHA 链、闭合状态、每 attempt 用量/预留、同 body 重试、logical request、旧尾部 unknown 与 receipt 一致性。15 项免费回归通过，涵盖不能清未知预留、不能重置已耗重试、损坏/未闭合/active 账本拒绝、整数边界及精确重试链。

使用冻结修复 ELF 和现有 relay 做 3 个 fresh Native、8 次本地 synthetic HTTP、1 次真实本地 fs.read，供应商 0：

- 恢复：两次含部分工具提案的 HTTP200 SSE error，加一次 HTTP500 后成功；四份请求 body 相同，同一 Native/Run/Task 内恢复，实际退避 2.063/4.047/8.033 秒，工具只执行一次。三笔 unknown 输入 42942/输出 1536 保留；Native 0、最终 checkpoint SHA 通过、普通 final 未持久完成 Task。
- Headroom：相同重试配置仍在两笔 unknown 后按输出 headroom 拒绝第三次请求；工具 0，unknown 输入 28628/输出 1024 保留，Native 1、最终 checkpoint 有效。
- 退避取消：1 秒 Native deadline 在 2 秒退避中得到 typed cancelled ACK；只发一笔请求、工具 0，unknown 输入 14227/输出 512 保留。只有有效回合前 checkpoint，不声称最终 checkpoint 已保存。

既有持久账本、同 body、预算/连败与 partial-buffer 定向回归，Windows 10/10、Linux 10/10 通过。最初 idle 10 秒低于 relay 既有 30 秒最小值的 setup 失败保留，构造阶段未发 HTTP 或启动 Native；调整测试参数后使用新目录，没有修改生产代码。

## 真实续跑

Plan SHA `f462f245630963a48bf329224c4bf4da2b363cce87942712307cbba1eba0b31c`，carry SHA `2ddb0f34e274e4abdb2d7b04325d9788206cd8e80ab2685c337fced1cbf9f4d9`。路由仍为 `http://127.0.0.1:8317/v1`、gpt-6-luna、Responses/max/requested priority。两版二进制、723 源、初始文件、工具授权和 controller 逐 SHA 检查后启动；候选没有人工修补或中途反馈。

| 臂 | Native exit | 业务产物验收 | 模型决策 | 工具 | 读取 | 投影价 selection 记录 |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| 原 baseline-a | 1，旧传输失败保持 | 通过 | 8 | 10 | 4 | 0 |
| fixed-a | 0 | 通过 | 8 | 11 | 4 | 14 |
| fixed-b | 0 | 通过 | 10 | 12 | 4 | 18 |
| baseline-b | 0 | 通过 | 11 | 13 | 4 | 0 |

业务验收包含四份配置只修改指定状态的精确字节、300 收据保持、result.json 内容和类型、逐路径 patch 调用、无 process 工具、无额外文件。各臂 TaskId/RunId 独立、checkpoint checksum 和 event drain 通过，持久 Task 未被普通 final 假完成。新 baseline-b 有 1 次工具失败，模型自行修复后产物通过，没有人工介入。

本段 baseline-b 实际发生 2 次外部失败并在更高重试配置下恢复，原两笔未知不受影响。三臂全部走完，不再因为这次短暂外部失败中断对照。

合计旧版 19 次模型决策、23 次工具、8 次读取；修复版 18/23/8。两版各 2/2 产物场景通过。修复版真实模型请求中出现 **32 条跨轮的投影价 selection 记录**，不是 32 份独立编辑正文；只有 8 次实际完整编辑。fixed-a/fixed-b 的最后 Context 均按优惠价选择回执并纳入目录；baseline-a 最后一轮未纳入目录，baseline-b 在后续不同执行路径下也纳入了目录。

这确认生产机制在真实付费请求中触发，且本组小任务产物质量保持。调用量基本持平；不能外推长期质量或稳定降费。baseline-a 在提高重试前运行且最后退出 1，时间与重试策略变化均是混杂因素，不把四臂汇总当作纯隔离费用实验。

## 用量和终态

本段 31 次转发、29 个逻辑决策、2 次额外重试；原段 9 次转发和 1 次重试保持。合并账目：

| 项目 | 合计 |
| --- | ---: |
| 实际转发 | 40 / 原上限 56 |
| 已耗额外重试 | 3 / 新总上限 20 |
| 已知 input | 449049 |
| 已知 output | 11173 |
| unknown attempts | 4，原 2 + 新 2 |
| unknown input 预留 | 256933 |
| unknown output 预留 | 98304 |
| 输入已知 + 预留 | 705982 / 1000000 |
| 输出已知 + 预留 | 109477 / 262144 |

已知用量只统计已结算请求，unknown 不是实际用量也没有归零。旧版已知 input 207519/output 5418，另有上述 4 笔未知；修复版已知 input 241530/output 5755、未知 0。修复版的已知输入不能直接与旧版不完整用量比较成账单降费。缓存 token 按已上报和记录，不能推出 provider 缓存因果或实际收费。

两段账本分别闭合，新 relay closed/active calls=0；旧 closed segment 未重开，旧未知预留未释放。所有预定四臂已有产物结果，原首臂的 Native 失败事实仍保留，不称四个 Native 都退出 0。没有追加任务或自动后继。

## 交付与限制

证据：[合并对照](../../experiment-evidence/tb148-bounded-retry-continuation-20261023/live-comparison.json)、[合并预算核验](../../experiment-evidence/tb148-bounded-retry-continuation-20261023/aggregate-budget-audit.json)、[免费 Native 证据](../../experiment-evidence/tb148-bounded-retry-continuation-20261023/retry-proof/README.md)。原 TB147 封存和 723 源的最终完整性、文档检查及新封存见本轮 `FINAL_AUDIT.json`/`FINAL_SEAL.json`。

本轮只改变有界验证的配置与控制器，不改变全局 provider 默认值、Context 生产代码或权限/提交/恢复边界。沿用 TB147 同 SHA 的双平台验收，不声称本轮又执行了全 Rust 套件或全仓 CI。Core 仍拥有授权和 effect 权威；未知副作用不因更高模型重试上限而可重放。
