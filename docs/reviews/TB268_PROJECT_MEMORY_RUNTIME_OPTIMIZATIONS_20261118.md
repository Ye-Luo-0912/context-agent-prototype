# TB268 Runtime 项目记忆优化

2026-11-18。工作树 `codex/tb194-bounded-continuation`，开工 HEAD `556b790340d8c2810764a513279780ed11bac20c`。实现覆盖 TB267 的记忆读写和检索任务。

| 事项 | 已接入的行为 |
| --- | --- |
| 失效页续查 | `project.memory` 将页覆盖放在正文开头。当本页记录均已确认失效或不适用且还有下一页，提供带真实游标的 `suggested_next_call`。游标按实际返回的条目数推进。默认完整结果保留原字段。显式 `view=summary` 提供紧凑条目，完整 ID 查详情时核对修订。[Runtime 工具结果](../../crates/agent-runtime/src/actor/project_memory.rs) |
| 来源与任务适用性 | 任务笔记和项目记忆共用来源评估。原生读取记录已观察的行范围及确认不存在的路径。文件出现后，原不存在观察会变为已变化。逐来源覆盖、封存制品完整性和任务适用性各有字段。发布保留笔记的原指令依据及发布时已知的修订。适用条件由来源决定的笔记可以显式声明来源绑定。[笔记契约](../../crates/agent-contracts/src/task_notes.rs) [来源评估](../../crates/agent-runtime/src/execution/task_notes.rs) |
| 发布和撤回 | 既有搜索仍走只读审批。对发布和撤回，组合根绑定项目身份，Core 验证调用及实际提交目标。Runtime 在已准入的工作操作中复核制品并暂存目录，随后经原效果提交链替换目录。命名共享会话可通过操作者设置 `project_memory_write` 获得该项目写入授权。[会话配置](../../crates/agent-tui/src/bin/agent-session.rs) [提交目标检查](../../crates/agent-core/src/port.rs) |
| 目录版本和恢复 | 首次写入校验旧目录摘要并原子升级。淘汰在线正文后保留最高修订和撤回状态，返回当前记录替代的修订。新目录替换前先封存上一操作回执，供原会话按效果身份对账。准备阶段遗留的暂存由持锁者核验清理。[目录暂存及对账](../../crates/agent-workspace/src/project_memory/mutation.rs) |
| 中英混合检索 | 完整记忆 ID 精确查询。文本索引包括中文相邻字、英文词项、源码路径、符号及配方。每次读目录文件并核对原字节摘要后，复用已解析的目录和索引。文件或制品来源仍按当前查询核对。[词项排序](../../crates/agent-workspace/src/project_memory/ranking.rs) |

在线目录保留最近 128 条正文，并为最多 8,192 个身份保留修订记录。身份容量用尽时拒绝新增身份。原证据按已有引用保护规则保存，当前恢复回执随项目命名状态保留。

## 验证

真实 Python 跨文件夹具中，测试模型从最终请求的失效页直接取得续查参数，下一页找到可用诊断，修改三个文件并通过原独立裁判的 8 项检查。命名会话回归复现原要求替换、缺失文件后来出现、行范围、只读会话查找和共享写入拒绝。暂存延迟故障探针确认状态查询和取消仍可服务，取消后目录保持未发布。Windows 和 Ubuntu 都在目录暂存及目录替换两个时点强制结束子进程，验证暂存清理和独立会话随后写入时对原回执的保护。

本地标注检索使用五份实际仓库源码的路径、符号和人工描述。15 条查询首位命中预期记录，一条无关查询返回零记录。复用了 TB267 目录热查询的输入形状，每组预热 5 次后查询 40 次，使用 Windows 未优化构建和无制品样本。

| 目录条数 | TB267 中位数／P95（毫秒） | 本轮中位数／P95（毫秒） |
| --- | ---: | ---: |
| 1 | 0.267 / 0.435 | 0.376 / 0.477 |
| 128 | 7.955 / 8.481 | 3.559 / 4.972 |

Windows 的六个库目标通过 1,838 项测试，首次组合回归的五个目标通过 44 项。最后构建通过 17 项记忆定向测试、6 项缓存路由和依赖边界测试，以及 9 项会话入口测试。Ubuntu 的 WSL 探针超时，原生复验使用独立 Ubuntu 24.04.5 客机，最后构建通过 7 项目录测试、8 项记忆集成测试和 1 项离线裁判预检。两端在 Core 经纪的“暂存后、派发前”和“已应用、应答前”故障点退出，重启后核对原操作身份和终态。Linux 预检的题目、初始源码、裁判、时限和隔离模式与原冻结数据一致，三种查询均走通续页。续查由本地确定性模型执行，本轮真实供应商推理请求为 0。

```text
cargo test --locked --offline -j 2 -p agent-contracts -p agent-core -p agent-runtime -p agent-workspace -p tool-runtime -p agent-compose -p agent-tui --lib --test coding_revision_completion --test crash_resume --test input_budget_repacking --test resource_revalidation_kind --test runtime_preparation_liveness -- --test-threads=3
cargo test --locked --offline -j 2 -p agent-workspace -p agent-contracts -p agent-runtime -p agent-compose --lib --test coding_revision_completion project_memory -- --test-threads=2 --nocapture
cargo test --locked --offline -j 2 -p agent-conformance --test dependency_boundaries -p agent-compose --test cache_routing_wire_acceptance
cargo test --locked --offline -j 2 -p agent-tui --bin agent-session
cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-core -p agent-runtime -p agent-workspace -p tool-runtime -p agent-compose -p agent-tui --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机日志、Linux 二进制摘要、离线裁判返回和查询探针保存在 `C:\Users\Ye_Luo\.cache\codex-tb268-memory`。操作者入口和结果字段见 [项目级记忆使用说明](../AGENT_RUNTIME_SESSION.md#项目级记忆)。
