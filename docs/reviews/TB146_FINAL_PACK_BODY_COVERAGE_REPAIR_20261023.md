# TB146 最终装箱正文覆盖修复

日期：2026-10-23。用户要求继续执行，本轮落实 TB145 第一项：最终请求仍有同版本完整文件正文时，裁掉 Context 描述符不再制造 required `BudgetExcluded`。生产接线及免费验证完成，没有推进 Context 选材计价或 Windows tree helper 的独立后继范围。

开工为 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，801 项既有共享状态保留。修改前逐 SHA 核对 TB144 的 719 个源码/配置和 TB145 的 794 份封存文件，全部一致。最终源码为 721 项：2 个已有文件修改、2 个新回归文件，717 项旧源码字节保持。没有暂存、提交、release/tag，供应商调用 0。

## 实际故障与修复结果

预算紧张时，Runtime 可以先将历史文件正文省略为 Context 描述符，因为实际保留协议或实际恢复行已带有完整同版本正文。最终 guard 再裁掉该描述符时，旧 `record_final_pack_drop` 只查看剩余 Context 项，不能识别仍在请求中的协议/恢复正文，因而可能制造必需正文缺失，并把原本可发送的本地回合变为预算拒发。

现在 [`prompt.rs`](../../crates/agent-runtime/src/prompt.rs) 将**本次实际装配的** retained/restored `FileBodyWindow` 存入既有 `ProtocolBodyAssemblyStats`。它来自已经用于本次正文投影的窗口，不从缓存存在、TaskProgress 身份或可读文字推测曝光。

[`actor/model.rs`](../../crates/agent-runtime/src/actor/model.rs) 的 selected/foreground 两个裁剪入口都将这份实际窗口交给缺失判定。最终消费 ACK 也复制并过滤同一份窗口，保留既有路径、版本、范围和完整性检查。仅供预算比较的诊断请求不提供这份证明。

每次重新装配刷新窗口；keep 改变仍按原流程重新 materialize，来源离开请求且未实际恢复时不沿用旧证明。continuation 压缩只移除 opaque reasoning，不改变公共文件正文。RuntimeActor 编排、Core 权限/effect/提交/恢复权威和 OperatorClosureOnly 没有新增语义。

## 不把文件窗口扩大为任意证据覆盖

正文省略和文件窗口覆盖共用完整文件观察资格：仅接受非 partial 的 `FileObservation`，或来源精确为 `tool:fs.read` 的 `ToolObservation`。Error、Partial、普通 Note 和包含额外语义的编辑回执不能只凭文件版本与窗口消除其缺失。Context 之间的范围覆盖也使用该资格；原测试中带文件范围的 Note fixture 已改为真实 FileObservation 类型。

精确同源 Context 副本仍可按既有规则证明同一记录实际存在。此次未扩大任意回执共享，也未将正文窗口当作授权、PASS 或完成事实。

## 完整 Actor 验证与相同 fixture 的旧版对照

新增 [`final_pack_body_coverage.rs`](../../crates/agent-runtime/tests/final_pack_body_coverage.rs) 使用真实 RuntimeActor、Core 派发、Builtin `fs.read` 格式/事实、最终装箱和消费确认。Context 是受控的进程内适配器，返回指定必需历史文件项；ModelTransport 是本地合成实现。每个场景先以宽窗口校准，再用新临时 workspace/runtime/task 的收窄窗口执行，不涉及供应商或 effect 提交。

| 场景 | 修复后的实际断言 |
| --- | --- |
| 保留协议，8 个 required 文件描述符 | 确实裁掉至少一个描述符；实际 read 工具正文仍在；无 required miss、无准备 repack；2 次决策只做 2 次 materialize |
| 原协议退出、实际 cache restoration | 真实缓存命中、原 read 工具消息确实退出；恢复正文仍实际入请求；裁描述符后可发送、无 required miss；ACK 保留完整窗口且不确认已移除 Context id |
| 历史项为不同 SHA revision | 保留准确的 required BudgetExcluded 身份及有界 repack；允许诚实 InputBudget 拒发，或发送真实缺失提示，不要求越界发送 |

所有正例按实际序列化消息/工具估算和 output reserve 检查预算；普通 final 后持久 completed-task 列表仍为空。Windows 和 Linux 最终都为 **3/3 通过**。

为控制 fixture 修正的影响，另建隔离的**精确旧 719 源**副本，复制最终 SHA 为 `1a442dec6dbda57edd3246872ce99f4fc80ab28bfe0ac43280a0120ce09fcce4` 的同一集成测试：旧源码为 **2 通过、1 失败**，只有实际恢复正文正例失败；新源码 3/3 通过。保留协议多描述符场景在旧版已有其他 Context 见证，不能称作本轮才修复的失败。不同版本负例两版通过，表明该围栏保持。[精确对照结果](../../experiment-evidence/tb146-final-pack-body-coverage-20261023/exact-baseline-actor.json)。

新增 [`final_pack_body_tests.rs`](../../crates/agent-runtime/src/actor/final_pack_body_tests.rs) 的 4 个函数级回归使用真实 PromptAssembler 窗口，覆盖完整编辑正文、Fresh 恢复及新装配撤销、同版分页窗口并集与缺页/异版/裁剪反例，以及 Error/Partial/编辑回执额外语义。合成 observed facts 明确只用于本地 fixture，不冒充 Core 提交证明。

## 定向检查

| 检查 | Windows | Linux |
| --- | --- | --- |
| Runtime lib | 642 通过、1 既有 ignored | 644 通过、1 既有 ignored |
| Actor 新集成 | 3 通过 | 3 通过 |
| 既有预算/完整正文/读取曝光集成 | 19 通过 | 19 通过 |
| Conformance builtin/dependency boundaries | 8 通过 | 8 通过 |
| Runtime 全目标 Clippy，`-D warnings` | 通过 | 未执行 |
| 选定 Rust 格式、文档结构/链接、选定 diff | 通过，结果记于最终审计 | 不重复执行 |

主要实际命令及逐项退出码在 `windows-validation.json`、`linux-validation.json`、`integration/review.md`。Linux 经 WSL 调用固定 Debian builder `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`，容器 `--network none`，Cargo `--offline --locked`，workspace 只读挂载。没有重新构建或运行冻结 CLI/Native 付费实验。

校正过程全部保留：首轮 Actor 负例错误要求一定 TurnCompleted；恢复 fixture 的一次窄窗比真实 framing 少 26 个估算 token，发生正确 InputBudget 拒发；后续仅增加 128 token 测试余量，并强制断言真实恢复路径，防止变成保留协议场景。一个文件名含 before-production 的中间日志实际已使用修复源码，不能当旧版对照。最终的精确旧版副本对照消除了这些前提差异。

精确旧版结果助手最初过强地预期两个正例都失败；实际仅恢复场景失败，已保留原分析并只重新解析同一日志，没有为改变结果重跑。Linux 首次调用总体退出 0，但 WSL 向同一文件直接写 stdout/stderr 的捕获缺少两个套件的完整摘要；改用单 pipe 仅补跑对应 4+3 项，全部通过，原日志保留，不重复累计。初始测试调用迁移助手的预期数量也由 10 修正为实际 9，断言失败时未写源码。这些接线/记录问题没有归为生产失败。

## 交付和范围

独立审查按本轮 `before/` 比对两处生产文件，确认实际装配窗口、两个裁剪入口和 ACK 同源，严格类型/partial 边界保持。相对本轮基线的差异、精确命令、原始失败、最终源码清单与校验见 [本轮证据目录](../../experiment-evidence/tb146-final-pack-body-coverage-20261023)。最终审计复核 717 个未选旧源及 TB145/TB144 冻结文件保持，并封存新结果；不依赖共享工作树的大型历史 Git diff 归属。

这是选定切片的功能修复与双平台定向验收，不是全工作区 CI、混合长序列完备验证或实际模型质量/费用证明。Context 选材按重复编辑回执原价收费、Windows tree helper 超时环境根因和供应商条件 schema 接收仍是独立范围；本轮未为这些问题扩张生产修改，也没有自动付费后继。旧成绩、未知 usage 预留和不可重放边界保持。
