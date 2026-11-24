# TB265 项目记忆按需发现与检索分页

2026-11-18。验收使用工作树 `codex/tb194-bounded-continuation`，开工 HEAD 为 `00952e93bd330dc4234594643e0f7445116fdf1c`。

命名共享会话在当前用户提到项目记忆时可收到首轮 `capability.manage find_load` 提示。提示要求发现入口可用且项目记忆仍待加载，使用最终模型请求的剩余空间。模型决定是否发起工具调用。

`project.memory search` 通过 `next_cursor` 查询下一页。游标绑定项目、已校验的目录内容和规范化查询。以实际显示的记录数推进，保留按词排序、完整 ID 精确查找和逐页来源复核。目录发布变化会使旧游标失效。过期、缺失和无法核对的来源状态随各自的记录返回。

[模型装包](../../crates/agent-runtime/src/actor/model.rs) [Runtime 记忆入口](../../crates/agent-runtime/src/actor/project_memory.rs) [目录检索](../../crates/agent-workspace/src/project_memory.rs) [调用方法](../AGENT_RUNTIME_SESSION.md#项目级记忆)

## Windows 跨文件复验

第一个会话对真实 Python rollup 源码运行失败的基线，发布有封存日志的诊断。归档会话又根据中间版本的实读结果发布四条匹配记录。恢复原源码后，一个新会话根据其实际收到的提示加载工具，首批四条均为 `source_changed`。确定性测试模型从响应用游标找到第五条的有效诊断，跳过重复定位和跑失败基线，修改三个文件并运行独立验收。

| 本地路径 | 模型决策 | 读取源码 | 执行验证 | 独立验收 |
| --- | ---: | ---: | ---: | ---: |
| 不使用项目记忆 | 5 | 3 | 2 | 8/8 |
| 单轮加载，首批已有可用记录 | 5 | 0 | 1 | 8/8 |
| 单轮加载，首批全过期后翻页 | 6 | 0 | 1 | 8/8 |

原两步查找和加载在同一有效记录路径用了六次决策。上述数字来自本地确定性传输、真实工作区和独立 Python 验收。当轮外部模型请求为 0。真实模型的发现采用率、供应商缓存命中和账单仍待同题对照。

[跨会话与独立验收](../../crates/agent-compose/tests/coding_revision/project_memory.rs)

## 检查范围

Windows 五个受影响包通过 1,656 项库测试，输入预算、上下文回执、指令链、冷召回、供应商路由和跨文件任务通过 31 项集成测试，依赖边界通过 3 项。三项原标记跳过。回归覆盖旧请求格式、输出较长时无跳项续页、跨项目和变更后游标失效、禁用项目记忆时省略提示，以及输入不足时保留既有装包。五包全目标严格 Clippy、工作区格式及文档检查通过。Windows 输出日志见 `C:\Users\Ye_Luo\.cache\codex-tb265-runtime-optimization\windows-tests.log`。Ubuntu WSL 的只读启动探针超时，原生运行证据来自 Windows。

```text
cargo test --locked --offline -j 2 -p agent-contracts -p agent-workspace -p tool-runtime -p agent-runtime -p agent-compose --lib --test coding_revision_completion --test input_budget_repacking --test context_retained_receipts --test user_direction_chain --test recall --test cache_routing_wire_acceptance -- --nocapture --test-threads=4
cargo test --locked --offline -j 2 -p agent-conformance --test dependency_boundaries
cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-workspace -p tool-runtime -p agent-runtime -p agent-compose --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

复核了当前供应商重试和项目笔记落盘的直接调用点。现有重试聚合供应商已报告的计数，逐次未知用量还需独立对账。笔记写入和发布仍需专门验证慢 I/O 与取消交错时的提交语义。Windows 验证继续使用现有宿主模式。
