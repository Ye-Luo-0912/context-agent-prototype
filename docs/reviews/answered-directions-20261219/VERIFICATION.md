# 交付标记的来源、失效与复现

2026-12-19。基线 1e7dfc54。第一版 11365822，调整位置的版本 8952c7c1。运行时变更在独立工作树上。这里的答复仅指原回合记录了非空助手消息并越过持久化屏障，不能保证用户已经看到回复、输出正确、约束解除、变更已验证或任务完成。

## 生产路径

旧的 answered_reads 只覆盖直接相邻且有相应原生读回的回合。上阶段第一轮没有这种读回，随后隔了十轮，模型看到的是原始用户请求。原有历史标题已说明旧动作不必重复，但没有逐条说明哪个请求出现过公开答复。

- [提交尾部](../../../crates/agent-runtime/src/actor/turn.rs)只在 AssistantMessage 事件成功后暂存是否非空。在同批 TurnCompleted 和 RuntimeCommitBarrier 写入成功后，使用当前任务、回合和已应用输入，校验用户消息的完整正文。
- [原始指令](../../../crates/agent-runtime/src/directive.rs)携带可选的任务标识、回合标识、输入标识与输入内容摘要。没有复制用户或助手正文，没有新建任务状态。标记跟随已保留的原始来源，受相同容量、替换和移除规则限制。校验不相符的绑定会拒绝恢复。相同原文重新提出时，旧输入会被新输入取代。继续类控制输入不会据此替另一条未答复的请求补记。
- [请求构造](../../../crates/agent-runtime/src/actor/model.rs)只向当前历史里出现的对应标识投影。传给可替换上下文引擎的精简提示不含这批标识。[出包](../../../crates/agent-runtime/src/prompt.rs)保留原有用户角色、顺序、逐条消息边界和完整正文。第一版放在原文前的标识旁，最终候选在对应原文后放一行 `[assistant replied]`。不伪造助手对话，不增加系统指令，预算与实际渲染共用同一函数。
- [组装入口](../../../crates/agent-compose/src/lib.rs)复用现有设置名。缺省关闭。环境值 `FOCUS_AGENT_DIRECTION_HISTORY=replies` 选择本实验，原值 `1` 的相邻读回逻辑不变。打开开关之前已经答复、但没有标记的旧记录保持未知。不从历史文字、工具返回、模型自报或旧检查点里的预览反推。旧二进制对任务指令采用严格反序列化，带新字段的检查点不能假定可以降级回读。新字段有反序列化缺省值，Rust 侧直接构造相关公开结构体的调用者需要补字段。

## 故障边界

[集成测试](../../../crates/agent-runtime/tests/user_direction_chain.rs)检查同一输入的提交归属、原文重提、恢复拒绝及失败后的继续。篡改四个关联字段分别测试。普通 final 后任务仍未标记 Completed。[布局测试](../../../crates/agent-runtime/src/prompt_layout_tests.rs)覆盖多行原文、相邻未答复消息、不可变前缀和计价。

在 Windows 与 WSL Ubuntu 各自的 10 个首轮固定历史会话中，复核仍保留的 320 份原生快照。每个运行的序号与它自己的提交记录比较。100 份在本轮提交之前，220 份在提交之后。初次建立任务前的空快照不拿来推断任务或回合状态。试验中的缺省组即使提交成功也不写新字段，打开组仅在屏障之后记录。复核程序只看实际保留的快照，不能代表已经轮换掉的快照。

[进程中断控制](interrupted.py)另用本地模型触发 turn-before-commit-barrier。两个版本与两端均观察到了公开消息，随后进程以 9 退出，没有回合提交屏障，也没有在检查点上误写标记。恢复后被既有自主预算保护拦下，没有新派发。此项验证的是拒绝不确定恢复。普通提交与中途打开开关的两个对照均能重新启动，没有给开关关闭时的旧消息补造标记。

## 验证范围

第一版在 Windows 的 22 个顶层目标有 2,155 项通过，Ubuntu 有 2,160 项通过，均 4 项忽略、零失败，包括 turn 集成测试、千轮来源保留和万轮工作集回归。后置版改动仅涉及展示位置及配套测试，复跑 9 个受影响目标，Windows 939 项、Ubuntu 941 项通过，均 2 项忽略、零失败。后置版的三个定向测试均通过。两轮存在重叠，不累加。Clippy 两端均通过。Ubuntu 从 1e7dfc54 归档同步变更后在本地文件系统执行。没有新托管 CI。

以下从仓库根目录分别构建对应版本的 agent-session。B1 是 11365822，B2 是 8952c7c1，T 是同一个新的临时父目录。下列命令仅使用本地模型。各阶段模型组使用匹配版本的二进制，不需要切换当前共享目录。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime --test user_direction_chain committed_reply -- --test-threads 1
cargo test --offline --locked -p agent-contracts -p context-simple -p agent-runtime -p agent-compose --lib --test turn --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 2
cargo test --offline --locked -p agent-runtime --lib --test user_direction_chain committed_reply -- --test-threads 1
cargo test --offline --locked -p agent-runtime --lib --test user_direction_chain --test user_direction_cas --test user_direction_evicted_cas --test input_budget_repacking --test final_pack_body_coverage --test cache_budget_restore --test context_retained_receipts --test long_task_repeat_projection -- --test-threads 2
cargo clippy --offline --locked -p agent-contracts -p context-simple -p agent-runtime -p agent-compose --lib --tests -- -D warnings
D=docs/reviews/answered-directions-20261219
python3 -B "$D/reply_cases.py" --work "$T" --binary "$B1"
python3 -B "$D/interrupted.py" --work "$T" --binary "$B1"
python3 -B "$D/suffix_probe.py" --work "$T" --binary "$B2"
python3 -B "$D/interrupted.py" --work "$T" --binary "$B2" --suffix
python3 -B scripts/doc_consistency.py
```

另用 [首轮核验程序](inspect_replies.py) 与 [补测核验程序](verify_suffix.py) 分别复核对应原始目录。两者使用参数 `--work "$T" --logs "$LOGS" --ubuntu "$UBUNTU"`。此时 T 应为本轮有原始用量和答卷映射的本地目录。首次生成汇总时用 --csv-now --write 连接 Magpie 本机最近三小时的 usage 记录。仓库中仅保留原始公开答复、评分和去标识摘要。
