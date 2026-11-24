# TB106 检查引用与原生实例源码关联修复

2026-10-19。用户指定的两项剩余机制修复已接入生产并通过本地验证；历史证据目录丢失单独列为缺口。本轮供应商 0、无新付费窗，未重放原实验。

## 已完成的执行算法修复

1. 在装箱前，把活跃检查 ID 纳入已有 validation_check_id schema，并保留该轮精确定义摘要。错误 ID 或同批变更后的旧引用，由 Core 在审批/派发/effect 前返回 typed schema refusal；不近似匹配、不改写 ID、不重放。null/省略仍可做明确不关联的诊断。
2. 派发时冻结检查定义和源码依据，完成时不把新定义套到旧调用。长 ID 的字段修正描述受原上限约束，指针保持精确。Core 确认未派发的 schema 拒绝进入原参数修正通道，不再增加业务失败或 overflow；已有失败继续保留。
3. ExecutionState 中按原生 session UUID、启动 operation 和完整 invocation 保留不可变启动依据。后续客户端读到工作区 v2，不会把旧实例的 v1 依据改成 v2。新启动绑定自己的新原生收据，不沿用启动前的旧自动目标；显式 runtime_target 提案仍选择指定对象，不授予权限。
4. 同节点唯一实例可关联，多实例不猜最新/PID/端口/名称；恢复、缺失/部分身份、来源改变、终止和连续性丢失分开处理。旧快照缺少实例历史、None/incomplete 清单不当作空集。索引最多 16 条，必要历史受保护，容量缺口保持 unknown；终态不被旧 Running 观察复活。
5. 稳定定义、参数、源版本、原生观察和实例一致时，验证仍可进入独立的 Core exact-PASS 复用判定；不能证明等价时真实执行。原生资源/变更事实在入口优先于旧显示 metadata，避免源事实摄取与失效判定不一致。

RuntimeActor / TaskAnchor / ExecutionState / Checkpoint 与 Core 权威保持。4096 工具预算、1536 字符检查/原始证据预算保持；生产 prompt 的改动仅为既有有界 JSON 中加入派生 runtime_target 数据键，没有新增业务指导段落或靠追加提示要求模型修复。

生产入口：`crates/agent-runtime/src/surface.rs` 的 bind_validation_references / narrow_validation_reference；`actor/tools.rs` 的派发归因；`execution/instances.rs` 的原生实例依据；`execution/validation.rs` 的限定证据关联与复用。真实跨层回归位于 `crates/agent-runtime/tests/execution_repair_actor.rs`。

## 行为验证

真实 Actor/Core/Native 回归创建临时工作区与有界 Python HTTP 服务：v1 启动后，Core 授权把源改成 v2；独立客户端以无代理 loopback HTTP 取到 workspace=v2 / running=v1。Runtime 保留旧实例 v1 启动依据并标记 source_changed；授权停止、启动新 v2 实例后，客户端才关联新 session / operation 与 v2。三个 checkpoint 有效，两个测试子进程均授权 stop，最终无 running 收据，Task completed 列表为空。

还覆盖了错误引用的实际派发计数、显式 null、同批定义漂移、新启动覆盖旧自动目标、多个实例的歧义及显式选择、未知句柄、跨任务拒绝、恢复不复活、部分来源/缺失 invocation、伪造身份/当前标志、16 条容量及历史保护、metadata 不覆盖原生身份、限定条件下的复用、最长 ID 的 schema/修正/预算边界。错误 ID、长描述丢修正、新启动误用旧目标均有先红后绿的执行记录。

| 最终重新生成的检查 | Windows | Linux |
|---|---|---|
| Runtime --tests | 1009 passed / 0 failed / 2 ignored | 1011 passed / 0 failed / 2 ignored |
| Contracts/Core/Native --lib | 766 passed / 0 failed / 1 ignored | 765 passed / 0 failed / 1 ignored |
| Compose 授权后读取复用 | 1 passed | 1 passed |
| Conformance | 35 passed | 35 passed |
| 五包全目标 Clippy -D warnings | 通过 | 通过 |
| workspace 全目标 cargo check | 通过 | 通过 |
| cargo fmt --all -- --check | 通过 | 同源码不重复执行 |

日志、精确命令、退出码、SHA 和当前源锁保存在 `C:/Users/Ye_Luo/AppData/Local/Packages/OpenAI.Codex_2p2nqsd0c76g0/LocalCache/Local/context-agent-tb106-validation-20261019`，同名 JSON 逐条引用。全部 Cargo offline/locked；Linux 固定已有镜像、network none、源码只读、使用独立新构建目录，没有启动原候选/裁判或付费模型。不是全工作区测试 CI，未执行 .NET。

WSL 未能解析 C 盘保护目录，因此 Linux 的 runner / 清单临时副本及原始输出放在仓库外 `D:/Users/Ye_Luo/APP/tb106-validation-20261019`，结束后逐哈希复制回 C 盘记录目录。构建缓存独立放在 Linux home，关闭增量编译及调试信息，未清理或复用旧冻结实验目录。

## 历史证据缺口

约 2026-10-19 07:53:57 本机时间后，发现仓库 target 下旧 TB95–TB105 目录，以及本轮早期 baseline、before 副本、源清单和完整日志已不在原路径。源码、docs 报告及最近四份定向日志仍在。用户随后说明可能因磁盘空间不足清理过 target，尚未提供备份位置；具体删除命令未确认。未据此归因某个进程，也未重启宿主或重放付费窗口。

清理前曾完成的 5941 条冻结哈希核验、766 项库和 1007 项中间 Runtime 通过统计可从本线程工具记录找到；恢复出的统计不是原物理原件。当前无法重新核验旧供应商完整账本、旧 source/hash 锁和原捕获，不能再声明“旧冻结证据全部保持”。既有报告中的 TB95 四笔、TB97 一笔、TB100 十笔 unknown 预留和 .NET 实际调用/token/账单 unknown 缺口继续保留，不冲销、不重放。

事后已在 C 盘独立目录固定当前 699 个 Rust/Cargo/脚本候选源文件及 SHA、源码 ZIP 和新验收原始日志。它与已失落的原 694 文件准入子集口径不同，不能冒充旧源锁或历史审计恢复。新免费测试也不替代原题原裁判。

交付是当前共享工作树内的未提交修改，HEAD 仍为 `50bccd2086bb7a6cce6adb7638635bb74440f027`；该提交号不能单独代表本轮修复，当前 699 文件清单标识实际验收字节。

## 范围与限制

本次完整读取生产差异、新实例模块与相关判定方法，原有 Actor/Core/Native 路径、契约和测试为定向读取；不是全库源码审计。launch_sources 表示派发/启动时观察到的工作区身份，不证明任意服务加载的所有代码、隐藏依赖、热重载、网络端点或远端数据库版本；缺失证据保持 unknown。原生实例关联、声明范围、业务覆盖和 Core PASS 仍分开。

两项本地机制修复和本轮验证完成，但没有新的真实模型重复率、费用、原题成绩或业务完成结论。普通 final、exit0、子报告计数不等于 OperatorClosureOnly 下持久 Task 完成。本轮未执行暂存、提交、重置共享工作树；历史档案恢复仍待可验证备份。
