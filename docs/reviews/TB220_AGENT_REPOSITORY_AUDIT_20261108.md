# TB220：仓库 agent 系统审查（2026-11-08）

## 当前结论与范围

本轮按用户“全面审查现在仓库 agent”要求，审查当前共享工作树的执行、取消恢复、Context/GC、工具授权、平台与原生会话配置、供应商缓存、持久完成和客户端链路。用户最新审查指令优先于 TB219 功能实现；本轮不实施 Web/图片，也未修生产源码。

分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`；开工 1,013 条工作树状态（196 条已跟踪改动、817 条未跟踪条目）。结论针对本地文件，不等同 main。20 个 workspace crate 纳入测试命令；`crates/*/src` 下 413 个 Rust 文件共 333,695 行，含内嵌单元测试。本文不宣称逐行读完全部源码、实验题库或依赖库。

审查确认 5 组生产问题，并发现多项现行 CI 回归失败。其中检查点解析失败后的清理可能丢失恢复正文，后台验证清理超时后会脱离 Runtime 跟踪，应先修。RuntimeActor/Core 的职责划分、效果 WAL、代际检查和完成证据门具备实质实现，但当前还不适合宣称“只输入一条指令即可长期稳定准确完成”。

## 确认的问题（按优先级）

### F1 / P1：检查点解析失败被当成完整空恢复根，可删除保留正文

- 位置：`crates/context-simple/src/checkpoint.rs:38-43`；调用链 `engine.rs:3800-3804` → `agent-runtime/src/actor/maintenance.rs:1742-1751` → `reconcile_store_protecting` / storage GC。
- `serde_json::from_value::<State>` 失败直接返回空 inline roots；没有 spill 清单时整体返回 `Ok([])`。这与 `ContextEngine::checkpoint_recovery_item_ids` 的“解析失败返回 Err、物理删除延后”契约相反。
- 已执行独立探针：由真实 ContextEngine 外置正文并保存 A，再将正文重新纳入工作集保存 B；在保留的 A 中注入不可解析的计数数据。恢复该异常 A 会拒绝，但根枚举仍给出成功空集。按生产调用方的成功完整语义执行清理后，原正文文件从存在变为不存在，`deleted_stale=1`。正常 A 的保护对照为 0 删除。
- 影响条件是保留检查点的 Context 负载不可解析，例如损坏或不兼容；不声称普通有效检查点都会丢数据。恢复根解析失败应保守返回错误；已解析的部分根可保留，但整体必须为不完整。
- 证据：`recovery-roots-probe.stdout.log`、`probe_recovery_roots.rs`。探针仅删除自己的临时 store 文件。

### F2 / P1：可信验证内联阻塞控制；切后台后又有超时丢失跟踪

- **当前原生入口的默认触发路径**：`agent-session.rs:268` 在存在 recipe 时打开 proof refresh，但 `ComposeConfig::product_baseline` 在 `agent-compose/src/lib.rs:983` 保持 `defer_proof_refresh=false`。当缺失/过期证明成为完成的唯一阻塞项时，`actor/turn.rs:1319-1325` 直接在 Actor 中 await 验证器；此时状态、取消等命令无法被处理，传入验证器的独立取消令牌也没有人触发。
- 已执行 inline 探针：验证进入后，对 status 和 cancel 各等待 500 ms，二者都无回复；外部放行验证后才恢复。这不是一次机器繁忙的推断，而是验证器持有独立放行条件、Actor 的内联等待导致。真实 process runner 自有超时，但不能因此声称控制面在验证期间可响应。
- **启用后台选项后的另一缺口**：`crates/agent-runtime/src/actor/turn.rs:3987-3989`（同文件 4041-4043 也忽略 join 结果）；`pending_proof_refresh.take()` 后把 JoinHandle 移入 5 秒 timeout，结果被忽略。此分支为 `defer_proof_refresh=true` 的路径，不冒称当前原生默认已启用它。
- timeout 时 JoinHandle 被丢弃，Tokio 任务继续运行；Runtime 已没有 pending 记录来持续等待或标记恢复义务。
- 已用当前 Runtime 公共接口和原有 completion fixture 复现：验证器收到取消后故意等待清理放行。5,015 ms 后 cancel 返回 `Ok(Cancelled)`，验证仍活跃；新输入被接收，下一次模型调用已经发生，旧验证仍未结束。采样时短暂出现的 `CleanupInFlight` 没有阻止后续模型开始。
- 旧证明结果仍受代际检查，未观察到过期证明提交。这是清理跟踪与执行隔离缺口，不把它扩大为已证明的错误提交。应统一走可响应的后台操作通道，并保留句柄/清理义务，超时返回未确认恢复状态，直到观察到结束才解除相应阻塞。单独把默认改成后台仍不够。
- 证据：`inline-proof-probe.stdout.log`、`proof-cancel-probe.stdout.log`、`probe_completion_fixture.rs`。这是慢清理故障注入，结束时已放行验证器并正常 shutdown；没有制造真实不可杀进程。

### F3 / P2：MCP 停止未确认时仍发布 Stopped 和成功

- 位置：`crates/agent-capability-process/src/mcp.rs:1178-1190`；相邻 discovery 1045、restart 1135 也忽略清理结果。
- `stop()` 先置 `HostLifecycle::Stopped`，丢弃 `reap()` 的 `ProcessCleanupOutcome::Unconfirmed` 后返回 `Ok(())`。stderr 与 Drop 的再次 kill 尝试不能代替已观察退出。
- 隔离复制当前生产代码、只追加测试，使用既有 `forced_reap_outcome` seam，得到 `injected_cleanup_unconfirmed=true`、`stop_reported_success=true`、`lifecycle_stopped=true`。
- 应将不确定清理保留为隔离/恢复状态并传播错误，禁止据此自动重连出另一个 server。该问题属于现有 MCP 扩展，不改变用户已选的原生 Web/图片 API/SDK 方向。
- 证据：`mcp-cleanup-probe.stdout.log`、`probe-provenance.json`。未在操作系统层制造真实清理失败，实际测试子进程已退出。

### F4 / P2：会话 Python 配置键与实际解析器不一致

- 位置：`crates/agent-tui/src/operator_settings.rs:99` 对照 `crates/tool-runtime/src/python.rs:20,136-142`。
- 会话白名单允许 `AGENT_PYTHON_EXECUTABLE`，全源码没有消费者；产品解析器的正式键是 `AGENT_PYTHON`。JSON 配置中的正确键被拒绝，env_file 中的正确键会被同一白名单忽略。
- 实际运行原生 `--check-settings`：`AGENT_PYTHON` 退出 1；无人消费的 `AGENT_PYTHON_EXECUTABLE` 退出 0。外部进程环境直接设置正式键仍可工作；显式 recipe argv 独立，不声称它会自动采用此 override。
- 应复用公共常量并验证“配置 → environment plan → 实际解析器”链路，避免用户配置看似有效却依赖机器默认环境。
- 证据：`settings-python-probe.json`。

### F5 / P2：标准真实工具组合把已加载的任务管理工具挤出 schema 预算

- 位置：`crates/agent-runtime/src/surface.rs:340-391` 的可选工具选择，配合当前 builtin schemas。复现点 `surface.rs:1139-1190`、`capability/tests.rs:66-125` 和 `tests/execution_repair_actor.rs:616`。
- 全工作区出现 3 个相关单元失败与 1 个真实 Actor 失败。直接单独重跑核心 surface case 仍失败：已选工具估算 3,548 tokens，`task.manage` 为 551，因 `SchemaBudget` 被排除。加载成功不再保证这一标准控制组合能被完整呈现，原有 64-token 余量回归也无法满足。
- 影响配置为默认 builtin 工具面再装入 process.run、process.session、context.manage、task.manage，前两个过程工具为 MustSurface。`agent-session` 单独把 task.manage 固定为 requirement 的路径不等同此例；不将这条失败直接宣称为所有原生会话都会丢失该工具。
- 应压缩 schema/描述并检查控制工具的保留优先级，保持现有预算与权限边界；只放大总预算会掩盖默认工具面的增长。尚未用真实供应商测出此问题的成本/缓存因果影响。
- 证据：`rust-workspace.stdout.log`、`surface-budget-repeat.stderr.log`，后者为同一真实工具实现的独立重复失败。

### F6 / P2：CI 仍有失败，部分断言/夹具已落后于当前契约

**已确认的 Python fixture 问题：**

- 位置：`scripts/tests/test_terminal_bench_service_tier.py:32-34` 对照 `scripts/terminal_bench_pilot/run_autonomous_e2e.py:123-136,714`。
- fixture 只写 `service_tier`，随后调用要求完整预算声明的 `make_config`，触发 `ValueError: request budget declaration is incomplete`。全套与该文件单独重跑均复现。
- 全套 593 tests：570 通过、1 error、22 skipped。v3 40、v4 31 通过。这首先是测试夹具落后于契约，未据此判定合法生产计划损坏；它会阻塞既有 Python CI，并使该测试尚未真正覆盖 tier 到 agent 环境的接线。
- 修复时补完整有效 fixture，不放宽生产预算校验。证据：`python-main.stderr.log`、`service-tier-failure.stderr.log`。

**严格静态检查：** `cargo clippy --offline --workspace --all-targets -j 2 -- -D warnings` 退出 101：`crates/agent-runtime/src/autonomy.rs:105` 的测试模块之后仍定义 `now_ms`（199 行），触发 `items_after_test_module`。这是现行 CI 明确执行的目标范围；此前只检查部分目标不能覆盖此失败。

**其他 Rust 红测的核查：**

- `context_retained_receipts::native_listing_body_is_sent_once_and_its_selected_identity_stays_visible` 仍按原始正文字符串计数，实际已有 `fs_list_lossless_v1` 表示。捕获后解码 300 条目录行，与 15,899 字节原文逐字节一致；当前失败是旧断言不接受无损表示，本轮未证明正文丢失。应验证可逆解码和所选身份，而不是强制原文字面出现一次。证据 `listing-analysis.json`、`listing-capture.json`。
- `agent-host::host_e2e::named_pipe_slow_subscriber_never_blocks_service_or_stop` 在全套与独立重跑均返回 `work.recovery_required`；修改隔离诊断夹具/加入观测后也出现通过，属于仍需消除时序因素的真实红测。单独补 artifact_store 的对照仍失败，不能把它简单归因于缺少 store，也未据此判定一定是管道阻塞。原版错误和带观测对照均保留。
- `agent-host::host_t7_journey::named_pipe_t7_same_task_full_backend_journey` 在全套和独立重跑均失败；执行记录已经出现第二轮模型 parked，但主机等待逻辑仍在 60 秒后失败；需要核对 `continue_readiness` 与试验的 parked 判据。不能将失败抹成已完成的完整主机旅程。
- `failure_resume::output_limit_preserves_feedback_without_replaying_the_call` 断言模型请求总数为 2，实际为 5；当前 `execution/output_limit.rs` 有独立的最多 3 次连续输出上限恢复。旧测试需要与这个有界恢复契约对齐，不能直接把新增决策判为工具副作用重放。
- `native_fact_channel` 的三项失败卡在旧提示文字 `Fail/unknown => exit nonzero` 的字面断言，另一项卡在 `CHECK LIFETIME` / `opaque_state_change` / invalidated 投影组合。前三项不能直接等同完成门失效；后一项需要继续核对实际投影与状态，保留为未定位的集成红测。
- 上述失败属于审查结果；本轮未修改这些既有测试以制造通过。最终次数及重跑结果见验证矩阵。

## 各主链路评价

| 主链路 | 当前已核对的实现 | 剩余问题或证据边界 |
| --- | --- | --- |
| 任务与自治 | RuntimeActor 唯一编排；有界决策、final review、传输恢复；任务、directive、checkpoint 复用 | 跨进程预算接管未完成；当前自主预算的 live owner 不匹配时拒绝继续，不能把已完成 Task 的冷读取当成未完成 Task 自动重启 |
| 取消与恢复 | Core epoch 在普通工具清理前推进；usage 在可失败清理前保存；checkpoint 义务与冻结快照分开 | F1、F2；超时设置主要限制新决策准入，并非所有在途调用的统一硬截止 |
| 工具权限与效果 | schema 校验在授权前；host effect binding、argv/path 范围、WAL 与提交检查；普通只读输出不授予写权 | 本轮没有证明新的权限绕过；F3 的进程生命周期和 F5 的工具面可用性仍有问题 |
| Context / GC | 驻留迁移与存储删除分开；结构验证检查重复 owner、scope 链、必要引用；分段保留完整工具组 | F1；未逐行复核全部评分、冷索引、外置卡片与 compaction 实现 |
| 长输出与文件事实 | 有界输出、产物引用、原始 UTF-8 字符/字节/SHA、部分覆盖事实 | 原 APK 交付仍存在 S7 语义推断；文件长度/哈希正确不能替代结论正确 |
| 缓存与供应商 | 实际 wire 指纹、稳定 Task/session key、按声明能力映射缓存字段、共享预算观察 | 历史真实测试仍从 0% 到 73.00% 波动。当前代码无法证明上游驻留/路由或稳定降本，不应继续把稳定前缀等同缓存收益 |
| 完成语义 | 默认 OperatorClosureOnly；EvidenceRequired 绑定验收、当前证明、版本和持久终态 | 固定裁判只覆盖其声明内容。历史全新 APK 试验一次 completed 但语义失败、一次预算耗尽，辅助修订不能拼成一次成功 |
| 环境与会话配置 | 原生 goal / JSONL 命令、受信设置、明确工具排除，密钥从子进程环境移除 | F4；原生入口是一个进程管理一个项目/会话，未形成全局多项目环境管理 |
| 平台与客户端 | 公共类型契约；查询可重连，结果不明的 mutation 不自动重发；审批依赖服务端事实 | .NET 客户端检查与桌面构建另列；本轮未做 GUI 人工交互全流程 |
| Web / 图片 | TB219 已明确原生工具与平台 API/SDK 的接入边界 | 尚未实现工具/媒体输入/网络预算闭环；不把设计文件当成可用功能 |

## 审查方法与已执行验证

源码读取覆盖 53 个文件，记录的请求区间约 12,007 行；范围逐文件记在 `coverage-current.json` / `reads.jsonl`。全文阅读的 10 个文件为原生 agent-session 入口、operator_settings、Runtime autonomy 契约、Context lib 入口、gateway_session、prompt_cache、cache_diagnostics、compose proof_verifier、Runtime verification 契约和 context_retained_receipts 集成测试；其余 43 个文件是关键分支局部读取。区间记录不是逐行审计证明，工具输出截断处按局部处理；符号检索、复制测试夹具和静态推导均不计作全文阅读。探针的复制源码与调用库来源见 `probe-provenance.json`。未改生产代码、既有测试文件或冻结付费试验。

本轮所有实际检查均为本地、mock/loopback 或静态验证，供应商调用 0。独立缺陷探针退出 0 表示成功观察到当前错误行为，不表示该缺陷已修复；编译探针时的首次缺依赖/原生库路径错误保留在 initial-build 日志，不计为仓库生产缺陷。全工作区 Rust、严格 Clippy、客户端和脚本最终结果由 `validation-summary.json` 汇总，原始命令及退出码在每项 JSON 收据中；失败保留，不用局部通过覆盖全套失败。没有提交、合并、release/tag 或远端 CI 成功声明。


### 本轮最终验证结果

| 检查 | 实际结果 |
| --- | --- |
| Windows `cargo test --offline --workspace --no-fail-fast -j 2 -- --test-threads=2` | 退出 101；12 个失败测试，涉及 7 个失败目标；其余目标和 doctest 见原始日志，不重复累计子进程夹具通过数 |
| 全 workspace / all-targets 严格 Clippy | 退出 101，`items_after_test_module` |
| Rust 全仓格式、文档、CI shard 覆盖、文档差异检查 | 通过 |
| Python 三个 CI 套件 | 641 通过、1 error、22 skipped，共 664 |
| .NET 客户端 / 桌面构建 | 139 通过、1 skipped；构建 0 warning / 0 error |
| 一万轮 Context 压力用例 | 本轮通过；这是供应商免费机制测试，不是真实任务完成率 |

以上为 Windows 本地检查；本轮未重跑 Linux 全套，也未调用远端 CI。原始失败没有被后来的单项对照覆盖。

## 建议修复顺序

1. 先修 F1 恢复根解析和 F2 后台证明清理，补对应“拒绝删除/禁止并行恢复”行为回归。
2. 修 F3 的停止状态传播与 F4 配置实际生效；修 F5 工具面预算，并同步修 F6 CI 夹具/断言和剩余主机红测。
3. 在同 Task 内加强重复 schema 失败的收敛与交付证据质量；再做有预算的真实长期任务验证，不重写旧候选和 unknown。
4. 保持原生 Web/图片、平台 API/SDK 的架构方向，接入上述恢复与预算边界后再扩展功能。缓存优化以业务完成质量和实际供应商用量为准，避免仅追逐命中率。

[审查证据](../../experiment-evidence/tb220-comprehensive-audit-20261108/)；[上一轮真实长程结果](TB218_NATIVE_APK_COMPLETION_AND_CACHE_20261108.md)；[原生 Web/图片方案](TB219_NATIVE_WEB_IMAGE_DESIGN_20261108.md)。
