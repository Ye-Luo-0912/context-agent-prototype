# 让任务笔记在依据变化时再提醒

开发基线为 `main` 的 `d4e60b0e`。之前模型可以保持一条判断在前台，或者暂时移出常规摘要。新选项 `attention=watch` 适用于「暂时不用重复这条规则，但它的依据变了要回来核对」。使用现有实验开关 `FOCUS_AGENT_MEMORY_AUTONOMY=1`，默认关闭。[调用示例](../../AGENT_RUNTIME_SESSION.md#只在记忆依据变化时提醒)

## 从记下判断到更新项目经验

1. 模型通过 [`task.notes`](../../../crates/agent-contracts/src/task_notes.rs) 保存判断或为当前修订单独设置提醒。必须有可核对版本的文件或已确认的路径缺失。版本冲突和无来源的请求在[写入前](../../../crates/agent-runtime/src/actor/task_notes.rs)拒绝。沿用原任务的日志、取消和检查点回执。
2. [任务笔记](../../../crates/agent-runtime/src/execution/task_notes.rs)仅在原有决策前检查来源。未确认、确认缺失和确认改变分开处理。普通续接省去无关判断，直接询问仍可取回。用户点名、关联证据和原有反例优先。关闭开关会忽略已存选择，换版后原选择失效。
3. [变化提醒](../../../crates/agent-runtime/src/actor/project_memory/watch.rs)只在观察到实际差异后出现。文件改变、原件缺失、已确认缺失的文件出现都算差异。初次提醒给出路径和精确版本的笔记查询入口。若所有绑定文件均在本轮完整读取，版本与检查结果一致，且完整窗口仍在最终请求中，才提供可用于修订的 `evidence_paths`。文件路径不能截断使用。证据超出参数或消息上限时不提供不完整的修订参数。
4. [项目目录](../../../crates/agent-workspace/src/project_memory.rs)只为原项目、原发布会话、原任务、内容与修订都一致的在线记录返回查询地址。目录查找有 35 毫秒时限，失败、超时、无同版记录、之前已经搜索或工具未进入请求时可以省略提示。省略不能证明记录不存在。该地址不含正文，也不授予写权限。模型需要通过 `project.memory` 主动核对。显式查回失效记录时仍可看到带状态的历史文本。
5. [父请求组装](../../../crates/agent-runtime/src/actor/model.rs)在可用工具、上下文和实际输入预算允许时加入用户角色的 `memory_watch`，最多 1,024 字节、每个请求一条。检查提示和修订提示对同一修订各最多一次，同一回合内每条指令最多四条。只在最终父请求选中后记录，预览和重打包不消耗次数。对同一笔记的写尝试会抑制本轮后续催促。没有常驻监控、自动修订、自动发布或自动撤回。
6. [答复检查](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)跟踪进入父请求的提醒所依据的版本和缺失状态。只观察到版本不提供正文覆盖。测试先用写入回执建立笔记，避免已有读窗口掩盖问题。文件在发出变化提醒后再次改写，修复前第一个答复直接送出。修复后三次决策中先拦下旧答复，再由脚本读回一次，最后交付。

## 两个平台上的进程回环

[回环脚本](../../../scripts/memory_watch_loopback.py)为两个对照各建一个临时项目，配置相同的动态上下文策略、命名会话、项目记忆权限、输入、文件和本地 Chat SSE 服务。每个阶段都重新启动 `agent-session` 进程，续接原任务使用 `--continue`。两个项目分别选择 `auto` 和 `watch`。所有工具调用由脚本驱动，使用合成凭证及固定用量，不调用外部模型。每个平台共 13 个阶段、48 次本地 HTTP 请求。[逐请求记录](RESULTS.json)给出每阶段包体字节、工具定义摘要、提示位置、旧判断出现的位置以及读写结果。

| 无关文件变化后的续接 | Windows 自动 | Windows 关注变化 | Ubuntu 自动 | Ubuntu 关注变化 |
| --- | ---: | ---: | ---: | ---: |
| 首次冷启动 | 14,363 | 13,881 | 14,361 | 13,879 |
| 再次冷启动 | 14,528 | 14,046 | 14,526 | 14,044 |

同一行两组的工具集合摘要相同，均只发一个请求。两次续接中 `watch` 每包少 482 字节，所有消息中都没有旧判断。字节差只描述这份样例，不能换算为模型 token、真实缓存命中或实际扣费。

后续只在 `watch` 组改变实际来源，验证维护流程。下列步骤未用于两组成本对比。

| 阶段 | 实际观察 |
| --- | --- |
| 保存与发布 | 原任务读到 EU，保存第 1 版，再单独发布。另一个会话精确查询得到第 1 版和 `sources_unchanged`。 |
| 来源改为 APAC | 第 1 包出现 `inspect_sources`，不含旧判断。脚本使用其中的精确地址搜索，随后完整读取新文件。第 3 包出现 `review_revision`，脚本沿用修订号和路径保存第 2 版。共 4 次请求，没有项目写入。 |
| 任务已改，项目尚未改 | 新会话仍读到 EU 第 1 版，状态为 `source_changed`。 |
| 单独发布 | 原任务明确发布第 2 版。新会话以同一记忆 ID 取到 APAC 第 2 版，状态为 `sources_unchanged`。 |
| 再续接 | 一个父请求，没有变化提醒，没有重新发布。 |

两条提示的紧凑 JSON 分别为 553 和 401 字节。变化回合还会增加工具定义、查询和读回开销。测量没有覆盖真实模型是否会主动选择提醒、是否写出正确判断，以及真实任务的净开销。

## 验证边界

[命名会话回归](../../../crates/agent-compose/tests/coding_revision/note_attention.rs)包含开关切换、关停重开、同名跨任务隔离、撤回、过期版本拒绝、完整读回与局部读取、原件删除和交付期间再次变化。单元测试另查未知来源、伪造检查点、超长路径、预算裁掉正文及工具缺席。

执行期间，共享工作树的 `agent-host`、`agent-compose` 和 `agent-runtime` 有并行改动。共享工作树的全仓格式检查曾在 `agent-host/src/daemon.rs` 发现缩进差异。没有修改或纳入这些并行文件。用临时 Git 索引基于上述基线加入本轮代码、测试和回环脚本，生成验证文件树 `e4f54fb519a20e8407cfdd9ebab36fefc0ab2cc1`。未创建工作分支。双平台 Rust 复查使用这份快照，文档独立核对。两个平台分别以独立快照中的脚本再跑一次回环，同平台两次汇总均一致。

| 检查 | Windows | WSL2 Ubuntu |
| --- | ---: | ---: |
| Compose 库 | 94 通过，1 忽略 | 95 通过，1 忽略 |
| 三组缓存回环 | 5 通过 | 5 通过 |
| 编码与记忆集成 | 36 通过，4 忽略 | 36 通过，5 忽略 |
| 输入重打包、子研究、答复新鲜度、笔记写入 | 16、9、6、7 通过 | 16、9、6、7 通过 |
| Contracts 库 | 323 通过 | 323 通过 |
| Runtime 库 | 937 通过，2 忽略 | 940 通过，2 忽略 |
| Workspace 的项目记忆测试 | 17 通过，1 忽略 | 17 通过，1 忽略 |
| 笔记工具参数、内置组件、依赖边界 | 3、5、3 通过 | 3、5、3 通过 |
| 合计 | 1,461 通过，8 忽略 | 1,465 通过，9 忽略 |

以下为主要检查命令。Windows 和 Ubuntu 使用 `RUST_MIN_STACK=8388608`。调试版命令行在本地主工作区编译，`$BINARY` 指向编译产物，`$OUTPUT` 是新目录。未运行托管 CI、全工作区 Rust 测试或付费实验。

```sh
cargo build --offline -j 3 -p agent-tui --bin agent-session
python -B -X utf8 scripts/memory_watch_loopback.py --binary "$BINARY" --output "$OUTPUT"
cargo fmt --all -- --check
cargo test --offline -j 3 -p agent-compose --lib --test adaptive_cache_flow --test cache_wire_flow --test cache_routing_wire_acceptance --test coding_revision_completion -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-runtime --test read_only_research --test input_budget_repacking --test reply_evidence_freshness --test task_note_write_liveness -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-contracts -p agent-runtime --lib -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-workspace --lib project_memory -- --test-threads=2 --quiet
cargo test --offline -j 3 -p tool-runtime --lib task_notes -- --test-threads=2 --quiet
cargo test --offline -j 3 -p agent-conformance --test builtin --test dependency_boundaries -- --test-threads=2 --quiet
cargo clippy --offline --workspace --all-targets -j 3 -- -D warnings
python -B -X utf8 scripts/doc_consistency.py
git diff --cached --check
```
