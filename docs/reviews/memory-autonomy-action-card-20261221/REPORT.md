# 长期记忆自主维护动作卡

## 目标

上一版 `memory_opportunity` 只表达了存在一次可选的长期记忆机会。真实模型能够看到入口，但没有稳定地选择查询、保存或撤回。这个切片把三个可选动作和来源变化时的安全处理放进同一张有界状态卡，减少模型需要从多个工具说明中拼接下一步的工作。

## 实现

当 `FOCUS_AGENT_MEMORY_AUTONOMY=1` 且满足已有的低频复用信号时，`memory_opportunity` 现在额外携带以下字段。

- `decision` 明确这是一次可选决策。
- `memory_actions.choose_one` 提供 `search_existing`、`save_lesson` 和 `skip` 三个选择。
- `search_existing` 指向 `project.memory` 搜索，并要求再次检查来源状态和适用性。
- `save_lesson` 指向 `task.notes`，要求经验、条件、反例和 `evidence_call_ids`。
- `publish` 说明项目发布仍需要已保存的任务笔记和 Core 授权。
- 来源变更时给出“先复核，确认失效再撤回”的处理路径。
- `lesson_text` 明确运行时没有替模型生成经验正文，`evidence_call_ids` 单独绑定验证回执。

默认关闭时请求体保持不变。卡片仍然是 user-role 的 advisory 状态数据，不是 system 指令，也不授予工具权限、项目发布权限或撤回权限。

## 验证

- `cargo fmt --all -- --check`
- `cargo test --offline -p agent-runtime evidence_review::delivery::tests::memory_opportunity --lib -- --nocapture`
- `RUST_MIN_STACK=8388608 cargo test --offline -p agent-runtime --lib -- --test-threads=2`
- `cargo test --offline -p agent-compose --test coding_revision_completion memory_autonomy_action_card_reaches_the_final_model_request -- --nocapture --test-threads=1`
- Runtime 库测试结果为 930 passed、2 ignored、0 failed
- 新增动作选择和来源变化处理单元测试 2 passed
- mock model 集成测试 1 passed，确认动作卡进入最终模型请求
- WSL2 Ubuntu 的 project-memory 零供应商预检通过，确认失效第一页续接和独立裁判仍可运行

本切片没有产生供应商请求，也没有把真实模型采用率当作已验证事实。

## 后续核验

下一次真实配对应保持同一模型、任务、预算和裁判，分别记录模型是否选择搜索、保存、跳过或撤回。至少保留来源仍有效、来源已改变、旧经验不适用和新经验确实可复用四种情况。卡片出现本身不能算作记忆采用，发布回执也不能替代后续任务中的正确复用。
