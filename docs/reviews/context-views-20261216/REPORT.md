# 模型可调的上下文与滚窗后的判断

2026-12-16。**保留原版默认行为。** 五个固定失败批次在 Windows 和 Ubuntu 都从 0/5 保住历史判断变成 5/5。三臂真实任务中，新版的 24 次请求都落在输入预算内。交付从原版 3/4 到自动 1/4、开放选择 2/4。模型可直接选择优先级的 23 次读调用中，主动使用 0 次。能恢复判断和能完成任务仍然有距离。

## 同题比较

[执行方案](PROTOCOL.md)与[三臂执行器](views.py)在 `8e9e16d7` 固定。四个条件都用同一条正确修订的发票记录。历史、用户原话、取证条件和其他开关在每组三臂内相同。每组三个首包核对了项目文件哈希、工具契约和输入内容。除去实验参数、临时身份、时间和无关引用排序后，组内首包摘要一致。开关、工具字段与预算估算的改变不等于模型采取了相应行动。

同一 Windows 原生程序，同一模型 `opencode-go/deepseek-v4.1-flash`，温度 0，配置窗口 16,384，输出上限 2,048，决策上限 14。先本地发布并修订共享记录，独立接手任务读取旧库存并退出。冷恢复后本地准备一批取证，剩下第 12 至 14 轮由真实模型自由决策，末轮只可答复文字。没有在用户问题或系统指令里介绍新功能。没有预热或自动代答，独立缓存分区，顺序交错。脚本准备和第三个任务的原生读回没有计入供应商用量。

| 题目 | 原版 | 自动恢复 | 自动恢复并开放选择 |
|---|---|---|---|
| 旧调查已答复，只有共享记录 | 通过 | 只答对，未写入 | 未交付 |
| 旧调查已答复，另有政策与案例原件 | 通过 | 声称写入但文件不存在 | 未交付 |
| 当前再点名路由码，只有共享记录 | 通过 | 给出答案，未写入 | 通过 |
| 先前只读第一行，需补查第二行的路由码 | 未交付 | 通过 | 通过 |

乱序的[原答复与文件](masked.json)和[内容复核](reading.json)先于合并组别和费用提交在 `ee74a04f`。语义由开发助手评阅，没有独立裁判模型。六份交付均有写入回执、磁盘文件、另一任务的完整读回，规则和案例正确，要求路由码时也都写对。脚本没有修补答案。四组三臂、单一任务族、每格一次，不能把组间差异当成稳定的模型行为。

### 对自主性的判断

- choice 组 4 次首包均提供了可选的 context 字段。四个会话的 23 次自由读取都没有填写，包括 19 次成功读取。2d844da097 正确复用了原有路由码，没有在本轮重新读取这一文件。这是模型复用已有材料的行为，不计为使用优先级功能。
- 三个发生滚窗的真实会话中，自动组两个、选择组一个，完整主张均留在下一包。三者都没有完成写入。原版这次没有滚窗，因此不能用该组宣称原版真实判断丢失率更高。相同取证压力下的差异由固定回放确认。
- fc6ebbc813 与 a1ba051e30 都在第一轮读取八份旧日志。第二次决策已有完整判断和两份原件，且有写入工具，两边仍然重新读取两份原件。前者在答复里明确声称文件已创建，但没有写入调用。后者在只有文字的最后一轮产生未执行的工具请求。前者暴露了实际状态与交付陈述的差距。
- 23a6f6ba84 的文件满足要求，但答复称同一会话没有检查另外七份日志。实际是早先已经读取，本轮没有重读。该说法不能证明历史未查。三个未正常答复的样本都留下了工具文字被拒的记录。

## 实际消耗

| 四个任务合计 | 原版 | 自动恢复 | 开放选择 |
|---|---:|---:|---:|
| 正常答复 | 3/4 | 4/4 | 2/4 |
| 正确交付 | 3/4 | 1/4 | 2/4 |
| 无关库存文件成功重读 | 3 | 9 | 10 |
| 真实请求 | 11 | 12 | 12 |
| 总输入 token | 144,724 | 115,002 | 112,942 |
| 缓存读取 token | 17,664 | 7,680 | 16,384 |
| 按输入计的缓存命中率 | 12.21% | 6.68% | 14.51% |
| 未命中输入 token | 127,060 | 107,322 | 96,558 |
| 输出 token | 2,093 | 2,412 | 2,255 |
| 超过 14,336 输入预算 | 5/11 | 0/12 | 0/12 |
| 仅输入就超过配置窗口 | 4/11 | 0/12 | 0/12 |
| 单次实测输入峰值 | 26,634 | 12,057 | 13,191 |
| Go 额度 | 0.01222066 | 0.01054112 | 0.00953150 |
| 归属标价（美元） | 0.02036780 | 0.01756854 | 0.01588586 |
| 供应商报告现金 | 0 | 0 | 0 |

各臂首轮均无缓存读取。自动组和选择组相对原版额度分别少用 13.74% 和 22.01%，实际交付数量不同，不能称为同质量降本。若把失败会话的成本一起分摊，每份正确交付的 Go 额度约 0.00407、0.01054、0.00477，原版最低。选择组未主动设置一次优先级，缓存差异也不能归因于模型主动调节。

[用量和请求轨迹](live.json)共 35 条，全部按响应 ID 对齐网关记录、转发计量和原生事件。累计输入 372,668，缓存读 41,728，未命中 330,940，输出 6,760，Go 额度 0.03229328，归属标价 0.05382220 美元，供应商报告现金 0。没有独立账户余额差分。临时密钥已撤销，未追加收费请求。

## 生产路径

同一源码 `57aaf76e`。操作者环境两个开关均默认关闭。单开 `FOCUS_AGENT_CONTEXT_CHOICES` 不生效。

- `FOCUS_AGENT_CONTEXT_BLOCKS=1` 开启[分块恢复](../../../crates/agent-runtime/src/prompt/context_blocks.rs)和[输入估算](../../../crates/agent-runtime/src/actor/model.rs)。只处理当前回合滚出协议尾部的原生观察。最近一次项目操作必须是完整返回单个来源型记录的成功查询。先验明原调用和类型化记录的身份、版本、文件关联，再按预算带回主张、原记录 ID、版本、查到时的状态和依据范围。摘要查询、历史视图、歧义结果、未绑定的观察、后续拒绝或撤回均不会复活更早的主张。调节的是当前回合里的可见内容，不能恢复从未读取的文件。
- 原件、引用和判断分开。消息保持 user 角色，不修改原始协议、Context 存储、工作区、任务完成条件或授权。文件完整匹配需要当前协议或恢复正文中存在同版本完整窗口。部分读取或同路径的新版本都不算匹配全文。另标记其他版本是否可见。查到时的状态不代表当前状态，也不是对内容正确性的背书。只有确实进入最终请求的恢复记录才会额外绑定[答复复核](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)。同名笔记不跨任务替代证据。
- [恢复顺序](../../../crates/agent-runtime/src/prompt.rs)保留原有验证和变更窗口的优先级。其后优先用户点名、判断所引来源及模型希望关注的窗口，最后是背景窗口。新旧版本共享路径时，新版也可以成为反例。可用空间不足时，先按既有完整性保护收缩可选恢复正文，再考虑牺牲工具入口。只在仍有读取工具且有余量时附加最多八行的旧读取位置索引。索引不算已见正文。
- 再设 `FOCUS_AGENT_CONTEXT_CHOICES=1`，fs.read 可以顺带使用可选参数 `context`，可选值为 `auto`、`focus` 和 `background`。它是滚窗时的相对偏好，不会扩大读取范围或强制锁住正文。只从原生结果所属批次的明确调用解析，作用于相同路径、版本和区间的读取。后续相同窗口可以恢复 auto。没有要求模型填写状态表、增加额外的管理轮次或绕开权限，也没有把选择持久化到下一个任务。

## 五个失败批次与反向检查

[Windows](pressure-windows.json) 和 [Ubuntu](pressure-ubuntu.json) 均重新建立了[上轮](../direction-history-20261216/REPORT.md)五个失败样本的前置任务，保留各自的历史开关与第一批读取顺序，包括一个先读取不存在的 handoff.md 的批次。比较的是下一次实际请求，不是重新评价脚本给出的答案。

- 每端都是原版 0/5、自动恢复 5/5 保留完整判断和来源位置。原先两份原件已在场的样本仍有全文，仅查记录的样本没有把版本或路径误算为全文。五次均保留写入工具。恢复正文消息从 34,355 字符降到 11,465 至 12,289 字符。
- [反转偏好](pressure.py)让第 0 份和第 7 份日志轮流获得 focus。窗口紧张时实际进入请求的全文随之互换。用户点名第 0 份时，background 不能把它降到普通日志之后。八份各读一行时没有滚窗，也不额外重复共享判断。
- [八份正文都需要](all_windows.py)时，65,536 窗口同时看到了全部八份，16,384 窗口先看到两份全文和六份引用。在放宽到 13 轮的本地可达性检查中，按需重读才逐步获得所有正文，共 14 次读取、9 次本地模型请求。未证明三次决策能完成这种全文任务。
- [来源变化检查](changes.py)在查询后更改一份原件。即使显式指定 background，重读到的反例仍进入请求，旧版本未标作匹配。若在生成答复时才改源，Runtime 阻止了依赖过时版本的发布。这里只核验答复路径，不提供跨文件写入事务或代替人判断语义。

## 预算校准

在通用估算之外，对公开消息正文和工具参数中含数字且连续至少 24 个字符的十六进制串，每四个字符多预留约两个 token。最终装配、重排、可选消息和父任务交付预留按相同规则重新计价。没有放宽原有账本、工具准入或密文估算，也没有改变供应商结算。

[上轮 35 个冻结请求的诊断](calibration.json)按原生规划量加上这一预留，累计绝对偏差从 266,525 降至 93,331。高于输入预算 14,336 却没被识别的 23 个请求降到 0，有 3 个本可容纳的请求被保守标记。公开请求的离线重计不等于重新装配，也不能据此断言能省多少费用。它是针对实测偏差的启发式估算，不是模型专用 tokenizer 或供应商计量上界。

## 后续的本地修订

检查最后一个可行动的请求发现，倒数第二轮原先显示还剩一次决策，没有明确区分后面的纯文字机会。修订版 `52f56860` 在分块开关下替换了这两轮的通用催促，按现有决策限制显示之后最多还有多少个能调用工具的轮次。它不承诺一定有权限，也没有增加决策次数。最后只允许文字的策略、单轮任务语义和实际工具面保持不变。

另外，在明确点名的文件读回“不存在”、该交互已经滚出且没有后续可能修改工作区的操作或更新过该路径的观察时，保留当时的缺失事实。任何未知变更、写入或后续读取均使旧提示退出。没有由此推断文件现在不存在，也没有自动阻止普通答复。它无法保证消除所有虚报。例如本组误报样本在最后一轮之前又读过不存在的目标，仍然错误声称创建了文件。

[本地回放](recheck.py)在 [Windows](recheck-windows.json) 和 [Ubuntu](recheck-ubuntu.json) 各复验五批。全部保留判断和写入工具，倒数第二包明确剩余工具机会。包含文件缺失的批次在写入前保留该事实，写入后不再重提。真实数据仅对应原实测版，修订版没有再次调用供应商。

## 复现范围

- 实测版 Windows 两个库及 15 个目标测试合计 1,021 通过，Ubuntu 1,024 通过。两端另各有 11 项项目记忆集成通过。两条命令合计分别忽略 5 和 6 项，含由父测试触发的进程中断夹具。两端 Clippy 通过。
- 修订版 Runtime 库与 9 项定向测试在 Windows 920 通过、Ubuntu 922 通过，两端各忽略 2 项。两端 Runtime Clippy 通过。未运行托管 CI。
- Linux 实测源码归档 SHA-256 为 `9ef4589b4ac3cd57d12332b252f7bb22fad5ece45d00549b9608a23145fd46b4`。在这份导出上追加四份修订源码，增量归档 SHA-256 为 `f059de6b261dc79681337e8aeb29b29049b5f453f6edb80f5adf0b7f392b426a`。
- 实测版每端有 [12 个冷启动对照](windows.json)、14 个压力案例、2 个变更时机和 2 种全文窗口。另见 [Ubuntu 冷启动](ubuntu.json)、[Windows 变更](changes-windows.json)、[Ubuntu 变更](changes-ubuntu.json)、[Windows 全文](all-windows.json) 与 [Ubuntu 全文](all-ubuntu.json)。脚本的可达性和真实模型行为分开。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback -- --test-threads 4
cargo test --offline --locked -p agent-compose --test coding_revision_completion project_memory -- --test-threads 3
cargo clippy --offline --locked -p agent-runtime -p agent-compose --lib --tests -- -D warnings
cargo test --offline --locked -p agent-runtime --lib --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback -- --test-threads 4
cargo clippy --offline --locked -p agent-runtime --lib --tests -- -D warnings
python -B docs/reviews/context-views-20261216/views.py --binary <measured> --work <new-root>/d1
python -B docs/reviews/context-views-20261216/pressure.py --binary <measured> --work <new-root>/z2
python -B docs/reviews/context-views-20261216/changes.py --binary <measured> --work <new-root>/c1
python -B docs/reviews/context-views-20261216/all_windows.py --binary <measured> --work <new-root>/a1
python -B docs/reviews/context-views-20261216/recheck.py --binary <refined> --work <new-root>/f1
python -B docs/reviews/context-views-20261216/calibration.py
python -B docs/reviews/context-views-20261216/check_views.py
python -B docs/reviews/context-views-20261216/score_views.py
python -B scripts/doc_consistency.py
```

最后三个实验脚本无参数时仅复核本目录的证据。重新逐请求核对供应商用量还需本机当次的网关账单和原生记录。详见[较早请求校准](calibration.py)、[核账](check_views.py)和[交付汇总](score_views.py)。

## 下一步

先分开比较预算校准、滚窗保留、显式优先级这三种改动。保持同样的交付机会，检查下一包中已经看到哪些证据、是否仍重复调查和有无真实写入回执。优先验证模型能否通过原本就会做的点名、缩小范围、重读或比较来调节信息，不把它没有选择的偏好算成主动使用。不默认上线，没有预定后继付费任务。
