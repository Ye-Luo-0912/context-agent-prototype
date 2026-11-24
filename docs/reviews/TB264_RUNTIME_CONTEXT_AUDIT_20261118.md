# TB264 上下文、记忆与 Runtime 邻接边界复查

2026-11-18。工作树 `codex/tb194-bounded-continuation`，开工 HEAD 为 `00952e93bd330dc4234594643e0f7445116fdf1c`。验收针对本地工作树。

本轮完整跟查任务笔记的请求、写入、装包和查询 ID 绑定，读取模型最终裁剪、供给 Context 的预算计算及实际已准入工具结果。抽查项目记忆的排序和制品复核、Context 搜索覆盖与消费确认、恢复预算、供应商重试、Windows 与 Linux 验证沙箱及原生 Web/图片接线。上一轮真实模型记录用于确认召回行为，本轮没有新发供应商请求。

## 已复现并修复

| 问题 | 观察与修复 | 行为回归 |
| --- | --- | --- |
| 可选笔记占用必需正文的输入空间 | 密集任务笔记先进入固定预算，最终裁剪又没有笔记这个候选。在窄窗口，Runtime 没有发送模型请求便以 InputBudget 失败。改为优先给原指令、必需正文和协议预算，笔记按剩余发送空间装入。裁剪按组装器记录的槽位执行，后续重装包使用同一决定 | 带四条笔记的 2,650-token 窗口恢复到同一 Task，完整发送必需正文且收到正常终态。四条笔记仍在任务检查点中 |
| 记忆 ID 查询被较新的文字引用覆盖 | 原全文评分把 ID 字符串和笔记正文混合匹配。同一 ID 出现在新笔记正文时，`limit:1` 可能选到新笔记。完整 64 位十六进制 ID 改为精确查找，非 ID 查询继续全文匹配 | 新笔记引用有效和不存在的 ID，分别只得到原记录和零条 |
| 笔记请求缺少已准入工具结果身份校验 | 原写入入口依赖工具结果自报的名称。任务笔记的写入、查询与项目记忆现共用已准入工具结果的名称及 call ID 校验 | 用不一致结果的本地夹具复验，返回拒绝，笔记录入事件和持久笔记均为空 |

[最终装包](../../crates/agent-runtime/src/actor/model.rs) [装包回归](../../crates/agent-runtime/tests/input_budget_repacking.rs) [精确记忆查询](../../crates/agent-workspace/src/project_memory.rs) [工具结果身份](../../crates/agent-runtime/src/actor/tools.rs)

## 仍待补齐

| 优先度 | 缺口 | 当前证据与验收重点 |
| --- | --- | --- |
| 高 | 让真实模型发现并使用已有记忆 | TB263 的开关配对均为 8/8，开启组也发出零次查询。当前工具目录默认冷置，模型依靠 `capability.manage` 自主决定。`find_load` 缩短已决定查询后的路径。下一次同题评估应分别量化发现、查询、找到正确记录和使用，先检验显式查找引导，权限与当前性判断继续沿原链路 |
| 高 | 查询覆盖与来源状态相互配合 | 项目记忆先按文字排名并截取至多四条，再读制品和核对源码，响应只有匹配数与截断状态。按词查询时，较新过期项可能占满位置，返回结果不足以判断剩余记录。保留过期和失效状态，同时验证继续查找或有界补候选，不能把未检查当作空集 |
| 高 | 默认在线重试与逐次计费对账 | 组合层默认允许最多三次传输尝试，`OPENAI_RETRY_REQUIRE_USAGE` 默认关闭。直播输出后禁止重放，没发下游 payload 且报告缺失时仍可能在预算内再试。补逐 attempt 的已发送、未知和已结算分账，并用本地缺回执 fixtures 验证预算耗尽、重启续接和用户可见总量 |
| 高 | Windows 验证进程的 OS 隔离 | `VerificationSandbox` 的离线与读取限制模式仅接受受支持 Linux。Windows 可用宿主模式和 Core 的命令审批，但仍缺与 Linux 对等的文件、网络和资源隔离。分别验收进程树退出、限制和宿主崩溃后的恢复 |
| 中 | 笔记持久化的截止与取消 | 笔记写入和项目发布会在 Actor 提交路径等待制品核验与状态持久化。项目目录写入走后台阻塞 worker，Actor 仍等待其完成。需要故障注入验证慢核验和慢同步时的 status/cancel，以及已发布但 ACK 未确认的结果处理。完成证据保留和未知结果处理优先于简单加超时 |

[TB263 真实召回数据](TB263_PROJECT_MEMORY_LIVE_PAIR_20261117.md) [项目候选截取](../../crates/agent-workspace/src/project_memory.rs) [重试缺回执配置](../../crates/agent-compose/src/lib.rs) [验证平台门](../../crates/tool-runtime/src/verification_sandbox.rs) [发布等待边界](../../crates/agent-runtime/src/actor/project_memory.rs)

## 验证

失败和修复后日志位于 `C:\Users\Ye_Luo\.cache\codex-tb264-context-audit`。Windows 的三处聚焦回归均在修复前失败，并在修复后通过（`red-id.log`、`red-notes.log`）。Ubuntu 的 `wsl --list --running --verbose` 只读探针 8 秒未返回，本轮只完成 Windows 验证。

Windows 通过 Runtime、Workspace、SimpleContext 和供应商适配的 1,670 项库测试。40 项输入预算、上下文回执、原始指令、准备阶段活性、冷召回、恢复和依赖边界集成测试通过。另有 7 项跨文件回归及 5 项 Web/图片接线夹具通过，付费目标按原标记跳过。修改和接线相关的全目标严格 Clippy、格式、文档和差异检查通过。

```text
cargo test --locked --offline -j 2 --lib -p agent-runtime -p agent-workspace -p context-simple -p provider-openai
cargo test --locked --offline -j 2 -p agent-runtime --test input_budget_repacking --test context_retained_receipts --test user_direction_chain --test runtime_preparation_liveness --test recall -p agent-compose --test crash_resume --test cache_routing_wire_acceptance -p agent-conformance --test dependency_boundaries
cargo test --locked --offline -j 2 -p agent-compose --test coding_revision_completion -- --test-threads=1 --nocapture
cargo test --locked --offline -j 2 -p agent-compose --lib native_services
cargo clippy --locked --offline -j 2 -p agent-runtime -p agent-workspace -p agent-compose --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```


