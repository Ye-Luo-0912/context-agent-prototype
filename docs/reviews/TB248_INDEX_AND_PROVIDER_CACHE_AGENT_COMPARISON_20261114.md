# TB248 语义索引复用、供应商缓存与 Agent 对照

2026-11-14。工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。本轮检查导航索引的装入与源码核验、OpenAI 兼容请求的发送与自适应规划，以及两条路径的直接生产接线。其他产品功能对照依据相关入口、既有验收与官方文档。

## 固定索引修订

宿主通过 `--pinned-dir` 发布带完整 SHA-256 文件名的 bundle。相同字节重复发布复用同一文件，摘要路径被不同内容占用时返回错误。Runtime 首次打开时核对摘要，同一进程复用解析后的索引。普通文件名仍按实际字节重读和刷新。两种模式的导航查询均核对已声明的源码和项目配置；固定修订的切换由宿主设置新路径后重开 Runtime。[生产配置](../AGENT_RUNTIME_SESSION.md#项目语义索引)、[准备脚本](../../scripts/prepare_semantic_index.py)、[装入](../../crates/tool-runtime/src/tools/code/semantic/index.rs)、[输入核验](../../crates/tool-runtime/src/tools/code/semantic/basis.rs)

两个平台使用真实 Rust 索引通过 `agent-session` 的按需搜索、加载、跨 crate 定义和反查。热查询在索引承载文件被移走后仍返回原修订。插入一行源码后，原索引返回 `stale_index`。用新摘要路径启动第二个命名会话，定义从 `catalog_page.rs:21:12` 移到 `catalog_page.rs:22:12`，旧源码位置返回 `stale_source`。会话中的模型响应由本机 HTTP 夹具驱动。另用实际 scip-python 导出验证生产脚本在 NTFS 与 ext4 上的重复发布和冲突拒绝。[Rust 导出与原始位置](TB247_RUST_SEMANTIC_NAVIGATION_CACHE_20261113.md)

同一 Release 二进制对照普通文件名与固定摘要文件名。两个文件字节相同，大小 15,821,952 字节，含 103 份文档和 158,106 个 occurrence。每个成功样本核对 641 项输入，共 17,217,548 字节。两臂返回相同定义和引用，引用覆盖状态为 `result_limit`。Windows 和 Ubuntu WSL 主对照每轮每类操作 12 次，剔除该类首样本后各有 33 个热样本。Windows 再反转起始顺序复跑。WSL `/mnt/c` 仅挂载索引，源码仍位于 ext4，每类 7 个热样本。计时从工具 dispatcher 开始，单位毫秒。

| 环境 | 定义 P50 | 引用 P50 | 定义 P95 | 引用 P95 |
| --- | ---: | ---: | ---: | ---: |
| Windows NTFS 首轮，编译与测试并行 | 177.85 → 168.69 | 232.76 → 220.02 | 219.29 → 233.78 | 263.07 → 311.82 |
| Windows NTFS 复跑 | 148.38 → 133.11 | 182.77 → 167.09 | 162.79 → 152.87 | 205.20 → 194.68 |
| Ubuntu WSL ext4 | 49.73 → 31.15 | 47.67 → 31.06 | 65.17 → 36.00 | 63.50 → 46.90 |
| Ubuntu WSL `/mnt/c` 索引 | 187.48 → 34.44 | 214.66 → 39.42 | 203.41 → 39.42 | 227.29 → 46.73 |

固定修订热样本的索引读取与哈希为 0。Windows 复跑原本约 16–17 毫秒，固定后源码核验仍约 131–166 毫秒，首轮 P95 上升。Linux ext4 固定后源码核验约 28 毫秒。冷装入仍要读、校验和解析。Windows 复跑首次定义 P50 为 222.49 → 222.65 毫秒，Linux ext4 为 166.82 → 160.51 毫秒。压测覆盖一个符号的一组请求。当前工具选择一个 bundle，完整 Rust 导出约 83 MB，超过 16 MiB 单包上限。

## 供应商缓存

- 在 reqwest 发送边界观察实际 `x-magpie-session` 和 `x-opencode-session`。请求体完全相同也可得到 `routing_changed`，公开诊断只记录变化类别。回归先复现三次相同请求体在旧代码被记为两次 `identical_request`，修复后记为一次 `routing_changed` 和一次 `identical_request`，请求体共享字节仍为完整长度。[观察入口](../../crates/provider-openai/src/cache_diagnostics.rs)、[通用比较](../../crates/agent-contracts/src/cache_diagnostics.rs)、[HTTP 回归](../../crates/provider-openai/src/cache_diagnostics/tests.rs)
- 自适应断点候选绑定实际选用的路由。没有发出的本地键变化保留上一轮匹配断点；实际请求体键或网关会话键变化时重新选择。实际工具和消息仍参与既有前缀校验。回归覆盖这三条路径。[供应商规划](../../crates/provider-openai/src/adaptive_cache.rs)、[断点回归](../../crates/provider-openai/src/adaptive_cache/tests.rs)
- 外部模型请求为 0。最终请求哈希观察的是本地适配器。网关转发内容、上游命中、TTL、读写计费和实际完成质量仍待同题实测。OpenAI 的缓存命中依赖具体模型、实际前缀和相应请求设置，路由字段的支持及用途也随模型而异。[OpenAI Prompt Caching](https://developers.openai.com/api/docs/guides/prompt-caching)、[Prompt Caching Diagnostics](https://developers.openai.com/api/docs/guides/prompt-caching/diagnostics)

## 主流 Agent 对照

比较公开功能和本仓库可复验的行为。各产品的模型质量、时间和费用没有统一条件的实跑结果。

| Agent | 公开能力 | 本仓库的差距或已验证能力 |
| --- | --- | --- |
| Codex | 受管 Git worktree、会话与本地工作区交接、原生审批事件和平台沙箱。 [Worktrees](https://learn.chatgpt.com/docs/environments/git-worktrees)、[App Server](https://learn.chatgpt.com/docs/app-server)、[Sandboxing](https://learn.chatgpt.com/docs/sandboxing) | 命名会话能按原 Task、截止时间和已用预算冷恢复，有独立交付回执。当前隔离用源码副本，Git 集成、项目初始化和普通子进程的 OS 文件／网络隔离有明显差距。 |
| Claude Code | `/rewind` 可回退受跟踪的文件变更或会话，支持工具事件钩子及受支持平台上的沙箱。 [Checkpointing](https://code.claude.com/docs/en/checkpointing)、[Hooks](https://code.claude.com/docs/en/hooks-guide)、[Sandboxing](https://code.claude.com/docs/en/sandboxing) | Core 有类型化审批、effect 及恢复围栏。仓库已有检查点与独立交付，操作者缺少统一的会话回退和钩子接线体验。外部副作用仍需按其回执处理。 |
| Cursor | 代码库语义检索、增量索引同步、已验证覆盖的索引复用，另有云端 VM 开发环境。 [Codebase Indexing](https://cursor.com/blog/secure-codebase-indexing)、[Cloud Agents](https://cursor.com/docs/cloud-agent) | 本地 SCIP 能精确区分同名符号，并按源码修订拒绝过期位置。项目自动建索引、编辑后刷新、跨分片引用与自然语言检索覆盖仍有差距。 |
| OpenCode | 多供应商配置、模型切换、可选的供应商原生压缩与摘要压缩，以及可配置的缓存保温。 [Providers](https://opencode.ai/docs/providers)、[Compaction](https://opencode.ai/docs/compaction)、[Warming](https://opencode.ai/docs/warming) | 仓库已有可替换 Context、OpenAI 兼容适配和任务级缓存观测及预算。独立供应商适配、能力检测和长会话模型切换缺少同等覆盖。保温属于额外请求，需按总成本衡量。 |

当前能够实证的长处是工作流的可复核性。跨文件定位、失败测试修复、原 Task 冷续跑和独立验收已经双平台串联；交付回执绑定重建后的源码树与配方。工具 Schema 按需加入，权限由 Core 决定。产品成熟度仍落后于上述工具各自擅长的场景；通用编码质量、端到端速度与费用优势目前无证据。[跨文件验收](TB243_ON_DEMAND_NAVIGATION_VERIFICATION_20261113.md)、[交付回执](TB241_DELIVERY_ACCEPTANCE_BINDING_20261112.md)、[工具目录](TB245_RANKED_TOOL_PAGING_AND_SCHEMA_PREFIX_20261113.md)

## 后续优先级

1. **可信执行与恢复。** 把 `verify.run` 和离线验收接入可核验的文件、网络和进程策略，复用 Core 的批准身份和现有进程归属。用普通项目配方验证允许的读写、依赖访问、子树退出及实际生效状态。未知供应商用量和有限次授权需要能持久对账，以减少恢复时的人工介入。独立验收可进一步绑定宿主持有的测试、解释器和依赖身份。[进程入口](../../crates/agent-process/src/command_child.rs)、[离线验收执行](../../crates/tool-runtime/src/delivery_check.rs)、[原任务冷续跑](TB237_DURABLE_AUTONOMOUS_RESUME_20261112.md)
2. **让代码导航覆盖真实项目。** 先用完整 Rust 导出验收多分片清单、跨包符号身份和显式覆盖状态，再用真实 TypeScript 项目验证列编码与跨项目引用。把生成、就绪、刷新接到项目宿主。源码核验的主要成本是打开和读取多项输入；要复用摘要，必须有可信变更记录或可控的源码快照，丢事件、重启或外部编辑需要校验回退。同时保留字面搜索和准确符号导航入口，避免模型为了定位反复读取文件。
3. **用完成质量约束上下文和缓存。** 固定任务、模型、网关、预算和独立判定，在冷／热交替对照中记录实际工具集和上下文变化、发送前耗时、首 token 延迟、缓存读写及总费用。用相同工作量比较完整任务完成率、决策次数与每个通过任务的成本，再决定是否调整布局、增加端点适配或使用供应商原生缓存功能。保留用户要求、失败证据和按需工具，即使这些内容会改变当前前缀。

## 本机证据

`C:\Users\Ye_Luo\.cache\codex-tb248-cache` 保存 Release 两臂 JSONL、`pinned-index-comparison.json`、红绿测试日志、`pinned-rust-wire.py` 和 Windows 会话证据 `pinned-rust-wire-1xpquw1c`。Linux 会话证据在 `~/.cache/codex-tb248-cache/pinned-rust-wire-3_5lexz6`，日志与汇总保存在同一 Windows 证据目录。Ubuntu WSL 初始出现 `Wsl/Service/E_UNEXPECTED`，按已有授权重启 Ubuntu 实例后完成本轮验证。

两端的 `cache_routing_wire_acceptance`、`adaptive_cache_flow`、`named_sessions` 和 `dependency_boundaries` 共 14 项通过。三个受影响 crate 的完整库测试通过 Windows 942 项、Ubuntu WSL 940 项，各有 4 项沿用既有忽略标记。收尾兼容性调整后重跑两端导航 19 项及三个 crate 的严格 Clippy。仓库格式和文档一致性检查通过。

```text
cargo test --locked --offline -j 2 -p agent-contracts -p provider-openai -p tool-runtime --lib
cargo test --locked --offline -j 2 -p tool-runtime --lib tools::code::
cargo test --locked --offline -j 2 -p agent-compose --test cache_routing_wire_acceptance --test adaptive_cache_flow
cargo test --locked --offline -j 2 -p agent-tui --test named_sessions
cargo test --locked --offline -j 2 -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-contracts -p provider-openai -p tool-runtime --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```
