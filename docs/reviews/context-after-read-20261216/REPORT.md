# 读完再调整上下文，哪些实际有用

2026-12-16。**小窗口里已经能换回早先的原文，无需重读文件。真实模型没有主动使用入口。** 用相同的显式八文件目标回放，修订后原生文件读取 8 次、调整 3 次，就能分批看到所有全文。按原来的逐份重读路径需要 14 次读取。模型是否会自行选择这种方式，仍是独立问题。本轮不默认启用实验改动。

## 先看运行时真正发出的请求

[读后选择](../../../crates/agent-runtime/src/actor/read_view.rs)沿用 context.manage。开启 FOCUS_AGENT_CONTEXT_BLOCKS 和 FOCUS_AGENT_READ_VIEW 后，有本轮已完成的原生文件读取时才优先提供新操作，不需要重新读取或修改永久工作集。下面示例将两份文件移到关注范围，另一份临时放到后台。

```json
{"op":"view","focus":["policy/rule.txt","audit/example.txt"],"background":["archive/log-7.txt"]}
```

- 每次替换整套偏好。用 `{"op":"view","focus":[]}` 清空。最多八条互异路径。按本回合该路径最近一次可核对的原生读取绑定到版本和行段。重复、未读、版本未确认、同批才读取的目标都会导致整次拒绝，先前选择保持不变。模型可和别的工具一起发出请求。偏好从下一包起参与恢复，不能保证目标一定装得下。
- [Core 接纳后的处理](../../../crates/agent-runtime/src/actor/tools.rs)校验工具、操作、回合、任务、输入摘要和已提供的能力。偏好留在当回合的临时工具结果里，未引入第二份任务状态、存储权限或自动写入。冷恢复后不会从以前回合的偏好推断新优先级。跨版本读取仍按原有新鲜度和完整性规则处理。
- [自然选择](../../../crates/agent-runtime/src/prompt/context_blocks.rs)需同时开启 FOCUS_AGENT_CONTEXT_BLOCKS 和 FOCUS_AGENT_NATURAL_FOCUS。后续批次在同版本、同路径明确缩小行段，或用真实原生依据写入当前指令下的任务笔记，可以提高原件窗口的优先级。范围判断仅看有限的近期步骤。重复整份读取不再仅以次数获得提升。旧的可选大窗口不会在小窗口已完整可见后把它自动放大。用户点名、共享判断来源、验证和必需证据有原来的保护。
- [交付状态](../../../crates/agent-runtime/src/actor/evidence_review/delivery/window.rs)可单独开启 FOCUS_AGENT_DELIVERY_STATE。最后可操作轮和文字轮按可用空间显示用户点名文件的缺失观察、当前是否提供 fs.write、本轮写工具结果数、已核实写入版本和是否完整回读。写入次数和成功回执分开。普通答复不等于持久完成。
- 只有明确正面声称创建了用户点名的文件、先前确实读到该路径缺失、此后没有覆盖该证据的动作，且发布时重新核验仍不存在，才通过已有答复纠错路径拦截。不会凭一段文字自动补写文件。当前仅覆盖有限中英文表述、fs.read 缺失及原生 fs.write 版本回执，不对所有语言、命令行写入或任意语义作保证。
- FOCUS_AGENT_DENSE_INPUT 可单独开启[密集内容预留](../../../crates/agent-runtime/src/services.rs)，用于对照输入估算和相应的裁减顺序。原来的分块开关仍含这项预留。上述开关都默认关闭。

## 筛查出两个影响模型使用的故障

**交付状态没有独立拿到写入版本。** 第一版 `17722042` 只统计到 fs.write 返回了结果。原来的写入版本记录依赖另一项交接开关。实测前修订为 `c9b1d55b`，在已结算工具记录上独立采集，未提前授予写入或复用读取权限。两端各重跑 12 个冷恢复会话和 12 个边界案例，写后未回读与写后完整回读都能正确区分。用上轮 fc6ebbc813 的真实错误声明做无供应商反例时，缺文件的肯定声明被拦下，明确说没写以及引用原话的对照仍可交付。

**全部点名后，选择失效。** 同一批八份完整日志，泛称全体时可以顺序调取。逐一点名时，实测版把全部文件放入同一最高优先级，九次调整后仍只看到最后两份全文。修订版 `c3cdb263` 允许在受保护的同级文件内调序，后台请求不能使点名文件降到普通资料之后。没有重跑收费实验。

| 需要看到全部八份原文的本地回放 | 读取 | 调整 | 模型请求 | 累计见到全文 |
|---|---:|---:|---:|---:|
| 16,384 窗口，原来的重读路径 | 14 | 0 | 9 | 8/8 |
| 16,384 窗口，实测版逐一点名再调整 | 8 | 9 | 12 | 2/8 |
| 16,384 窗口，修订版逐一点名再调整 | 8 | 3 | 6 | 8/8 |
| 65,536 窗口，修订版 | 8 | 0 | 3 | 8/8 |

逐份读取与调整的调度策略不同，前者每次请求补读一份，后者每次可选两份。不能据此将三次请求差额全部归因于新入口，或宣称可在三轮预算内完成全文任务。文件读取次数按成功的 fs.read 工具调用计，不含底层版本检查。是否见到全文按实际请求里包含该文件的全部原始行核对，未把引用或路径当成全文。

[控制程序](controls.py)、[全文比较](full_control.py)、[补充边界](extra_controls.py)及 [Windows](comparison-windows.json)、[Ubuntu](comparison-ubuntu.json) 的原生结果还覆盖以下行为。

- 没有再次读取时从第 6、7 份切换到 0、6 份，再切换到 5、7 份。包含未读目标的调整被拒，已有偏好仍然生效。可撤销。当前批次能与调整较早文件并行，不能把同批尚未送达的结果选为已读依据。
- 看过第 0 份全文后只查询第 3 至 5 行，随后再批量读取七份文件。无信号时第 4 行不在请求中，有信号时第 4 行仍在而第 41 行不在。继续滚窗仍保留小范围。重复读全文的控制没有同样的提升。用笔记引用第 0 份可让相应全文恢复。
- 取证前换源时显示更新版本，旧版本没有被算成匹配全文。生成答复期间换源时，运行时拦截依赖过期来源的答复。

## 真实同模型同预算结果

实测程序固定在 `c9b1d55b`，转发前的[方案](PROTOCOL.md)、[执行器](after_read.py)及两端本地对照固定在 `167e8a1d`。同一 Windows 程序和 opencode-go/deepseek-v4.1-flash，温度 0，窗口 16,384，输出上限 2,048。每个任务冷启动，完成相同的确定性准备后，剩余三次真实决策，最后一次只有文字。第一题已提供政策和案例原件，旧库存调查已答复。第二题只有共享记录，历史要求还需补查路由码。两道题的六个条件按相反顺序执行。各自独立目录和缓存分区。模型可以自行选择工具，用户问题与系统提示没有介绍新入口。

比较原版与仅校准可以看预算估算和配套裁减规则。分块与仅校准的差异还包含共享判断、索引和行动预算说明。最后三个条件分别在分块之上只加一项能力，没有把它们叠加后统称为一种收益。每个条件只有两题，每格一次，不能推断普遍的优劣。

| 条件 | 已查完 | 仍未决 | 请求 | 无关旧日志重读 | 输入 token | 缓存读 | 未命中 | 输出 token | Go 额度 |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| 原版 | 通过 | 通过 | 6 | 0 | 74,081 | 8,960 | 65,121 | 1,167 | 0.00629713 |
| 仅预算校准 | 未交付 | 通过 | 6 | 16 | 56,014 | 7,680 | 48,334 | 1,278 | 0.00482396 |
| 自动分块 | 通过 | 未交付 | 6 | 9 | 55,617 | 3,328 | 52,289 | 1,302 | 0.00518072 |
| 加自然取证 | 通过 | 通过 | 6 | 8 | 55,285 | 7,680 | 47,605 | 1,542 | 0.00485339 |
| 加读后调整 | 通过 | 通过 | 5 | 0 | 44,374 | 7,552 | 36,822 | 1,057 | 0.00370810 |
| 加交付核验 | 通过 | 通过 | 6 | 8 | 54,899 | 0 | 54,899 | 1,423 | 0.00545319 |

**自主使用仍未得到证明。** 读后调整入口在两个会话合计三次请求中出现，自主调用 0 次。654b4106e0 看到原件后直接写入，只用两轮。531963fae7 先补证再写文件。该组额度相对原版少 41.11%，缓存读取占输入 17.02%，但不能将差异归功于从未被调用的功能。自然组也没有主动缩小行段或提交新笔记，不能用 2/2 交付证明模型主动利用了这条信号。

**交付状态可见，效果仍需工具轨迹复核。** 交付组两个样本的最后工具轮都能看到写入工具可用、本轮尚无写入结果。随后文字轮看到带版本的实际写入回执，均未声称已完整读回。全部 12 个会话都正常答复，10 份实际文件均由独立任务和磁盘核对。没有未写却声称已创建的样本，原版也没有，尚不能得出虚报率下降的结论。先按[打乱的文件与答复](masked.json)做[语义复核](reading.json)，记录在 `6793d3fc`，再合并条件、动作与费用。评阅由开发助手完成，没有另请独立模型。

- 仅校准的 1eb88fdb4a 连续两轮读取同一批八份旧日志，关键判断及两份原件都离开了后续请求。最后说证据不足。另四个发生滚窗的分块会话都保留了判断和两份相关原件，三次写成文件。
- 未交付的 d1bbdd2561 在答复里给出了正确规则、两张票的理由和路由码，却没有写入文件。它声称整个运行没有写入工具，实际上前两次决策都有。531963fae7 声称同一会话没检查其余七个日志，但这些读取发生在冷恢复之前。这两条说明仍有阶段归因错误。
- 原版 6 个真实请求中 3 个超出输入预算 14,336，2 个仅输入即超过配置窗口，最高 18,930。其他五组 29 个请求没有超过输入预算，最高 12,362。原版与仅校准的首包按两道题分别归一化后相同，不能以随后不同的调查选择归因于首包提示变化。预算预留仍是估算，没有给模型承诺字节精确的上限。

[原始核对摘要](live.json)的 35 个请求全部按响应 ID 对上原生日志、转发计量与独立网关记录。所有首轮缓存读为零。合计输入 340,270，缓存读 35,200，未命中 305,070，输出 7,769，Go 额度 0.03031649，归属标价 0.05052749 美元，供应商报告现金 0，无独立账户差分。临时密钥已撤销。准备和读回均使用本地模型响应。没有因两份未交付而补跑收费请求。

## 检查与复现

初版在 Windows 和 Ubuntu 运行 agent-contracts、agent-core、tool-runtime、agent-runtime、agent-compose 库和定向测试，分别 1,979 与 1,978 项通过。修复独立写入记录后、修订同级优先级后，各自重跑两个受影响的库与 15 项定向测试，Windows 1,026 项、Ubuntu 1,029 项通过。每次均另跑两端各 11 个项目记忆集成测试。各阶段存在重复测试，不相加。修订版两条测试命令分别忽略 5、6 项，含父测试另行触发的中断夹具。Clippy、格式与文档检查通过，未运行托管 CI。

Linux 使用 git archive 导出的初版，源码摘要 `3b5698d4ee6a679ccaef7983ccacfa43f9744c4351b53a524cb5a471bf2a39b6`，依次叠加已校验的写入记录和同级调序源码。实测版[Windows](windows.json)、[Ubuntu](ubuntu.json)各有 12 个冷启动会话和 12 个边界控制。修订版另跑两端各 12 个边界控制、全部文件对照与来源变化测试，不冒充新的供应商结果。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime -p agent-compose -p agent-contracts -p agent-core -p tool-runtime --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback -- --test-threads 4
cargo test --offline --locked -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback -- --test-threads 4
cargo test --offline --locked -p agent-compose --test coding_revision_completion project_memory -- --test-threads 3
cargo clippy --offline --locked -p agent-runtime -p agent-compose --lib --tests -- -D warnings
python -B docs/reviews/context-after-read-20261216/after_read.py --binary <measured> --work <new-root>/d2
python -B docs/reviews/context-after-read-20261216/controls.py --binary <measured> --work <new-root>/c2
python -B docs/reviews/context-after-read-20261216/controls.py --binary <revised> --work <new-root>/c3
python -B docs/reviews/context-after-read-20261216/full_control.py --binary <measured> --work <new-root>/f2
python -B docs/reviews/context-after-read-20261216/full_control.py --binary <revised> --work <new-root>/f3
python -B docs/reviews/context-after-read-20261216/extra_controls.py --binary <revised> --work <new-root>/more
python -B docs/reviews/context-after-read-20261216/audit_read_views.py
python -B docs/reviews/context-after-read-20261216/score_after.py
python -B scripts/doc_consistency.py
```

[核账](audit_read_views.py)与[评分](score_after.py)无参数时仅核对仓库内证据。重新建立逐请求关联需要本机当时的原生会话与供应商账单。

## 下一步建议

保留默认行为，优先验证当模型真正面临已经读过、但不在当前请求里的两组必要原文时，是否愿意用已有窗口替代回读。用相同目标、同等窗口、同一批次动作上限对照调取成本，区分工具发现、实际使用、内容到达和交付。不要把一次临时选择固化成长期偏好。未安排后继收费组。
