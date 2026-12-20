# 写入交付物之后，哪些搜索依据仍能支持答复

2026-12-17。实现 `2f530db89fc6d6eb8b771122cd19d902a3d65b51`，默认关闭。**在同样搜索一次、写一次、回读一次的四套原生动作下，Windows 和 Ubuntu 都从 0/4 交付到 4/4。** 这是固定动作本地回放。模型真实表现见[滚窗实测](../investigation-views-20261217/REPORT.md)和[后续冷恢复实测](../harbor-20261217/REPORT.md)。这两份真实数据均采自改动前。

## 先区分两个问题

旧模型会话在整个工作区完成搜索，再新建 handoff.md。原件没变，根目录的成员已经改变。三次有真实末轮输出却未交付，另一次末轮网络中断。将搜索限到 records 的本地对照解决了这四道实例，但模型若要在整个工作区找反例，缩小范围会漏检。后续 Harbor 基础组确实自主选择了 records，也没有必要把这条选择强加给所有查询。

另一个风险来自滚窗。初版在读回后再批量读六份文件，搜索、交付物及其原文全部离开最后的工具协议。此时换掉分配记录，两个平台都错误地允许原答复通过。修订版保留与点名写入相连的核验依据。相同压力下，原件保持不变可以交付，改动原件不能交付。

## 实际路径

在本地 operator settings 的 environment 中设置 `FOCUS_AGENT_SEARCH_SCOPE=1`。可独立开关。没有更换系统提示词、改写用户问题、自动缩小查询或追加工具调用。

1. [模型请求](../../../crates/agent-runtime/src/actor/model.rs)在同时提供搜索和写工具时，可用用户层结构化数据列出已在当前包可见的文件父目录、默认搜索范围以及目录成员是核验对象的事实。最多四个目录，不把目录名当作指令或覆盖证明。模型仍能选择全局搜索、限定范围或不搜索。
2. [搜索范围检查](../../../crates/agent-runtime/src/actor/model/search_scope.rs)只接受最终保留的原生完整正向搜索、成功写入用户点名的单一新文件、随后完整读回同一版本的组合。核对原始查询、调用身份、完整输出、精确字节与实际可见窗口。复用[原工具](../../../crates/tool-runtime/src/tools/search.rs)与[共享查询语义](../../../crates/agent-contracts/src/grep.rs)，只在已经完整读回的文本上匹配。路径过滤不通过会显示该事实，通过时列出匹配行号。不会再读取原件或整库搜索。
3. [工作区](../../../crates/agent-workspace/src/lib.rs)在受限目录内计算现在的完整成员摘要，只有去掉这一项普通文件后恰好得到原摘要，才能证明只增加了这一项。[可替换接口](../../../crates/agent-contracts/src/context.rs)默认不提供这种证明。多一项、少一项、类型替换、权限不足、超时或超限均不会产生证明。新增一次有界目录检查，仍需最终核验。
4. 增量说明与目录提示都受 512 字节上限及最终输入预算约束。未进入请求的说明不产生新的核验证据。原查询结果始终表示写入之前的观察。交付时[重新核对](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs)全部原件、其他目录、包含新增文件的完整目录摘要和交付物版本。缺失的验证不能按成功处理。
5. 模型做出点名写入时，若当时只有一项完整目录搜索，本回合保留该查询的文件版本和成员摘要。已确认模型收到的增量可以随它继续参与核对。正文退出不授予当前包的阅读覆盖，不复制旧正文，不把新增记录带到新用户方向或下一回合。实际重新执行同一查询并得到新的完整观察可以更新依据。一次增量不能解除先前已经未决的搜索。

## 双平台反例

[原生脚本](scope.py)从之前冻结的四个模型会话取得原始搜索参数和实际交付字节。最后由脚本提供一致答复，断网样本也仅用作本地机制测试。没有把新的回答写回冻结会话。[逐项观察](verified.json)保存了早期错误样本、终版两端散列、共同判定和各自的请求字节。34 个场景中预期放行 12 个、预期拦截 22 个。两端实际结果符合各项断言。

| 每个平台的场景 | 观察 |
|---|---|
| 四套原始动作，关闭开关 | 0/4 交付，均为搜索未确认 |
| 相同四套动作，打开开关 | 4/4 交付，无附加搜索 |
| 明确选择 records 的四套动作 | 4/4 交付，无需根目录增量 |
| 真实需要全局枚举 | 报告自身的新增匹配可见，末轮再加入另一份匹配材料会拦截 |
| 未获证明的变动 | 根目录多出无关文件或反例、下级目录多出文件、原件版本变化、替换或删除交付物均拦截 |
| 证据不够 | 不回读、只回读一行、无命中的原搜索、未点名输出、两次写入均不能靠此路径解除阻塞 |
| 滚窗后 | 依赖不变及完整重搜可以交付。改动原件、再添材料、换掉交付物、缺失读回均拦截。限定目录的查询不受范围外新增文件影响，但目录内改源仍被拦截 |

四个未限定路径的例子中，新增交付物分别匹配第 1、5 行，第 1、3、5 行，第 1、3、5、6 行，最后一个被原路径过滤条件排除。测量本地 JSON 序列化体积，调查首包多约 157 字节，末包多约 233–238 字节，原件正文没有重复插入。指标只覆盖这两个时点，不能折算成供应商 token 或账单收益。

## 限制与验证

两端各执行 23 个 Cargo 测试目标，按每个目标的末次汇总统计，剔除内部启动的子进程重复计数。Windows 1,969 通过、10 忽略，Ubuntu 1,970 通过、7 忽略，均无失败。两端各 4 个定向单测包含在上述总数里。Clippy、所改 Rust 文件的格式、文档及差异检查均通过。另用修订后的二进制复跑视角切换、同文件行段隔离与六次离线预演，均通过。

只覆盖有界完整搜索、一个明确命名并成功写入的文件和同回合的完整读取。新增查询说明要求参数不超过 512 字节、读回不超过 4,096 字节、最多 16 条匹配。目录额外核对最多 150 毫秒。没有将零命中或部分搜索改成完整证明。当前机制没有判断答复文字中的每一项语义主张，也没有证明长任务跨进程会继承本回合新增的核验状态。仍需实测模型在提示出现后会否选择更合适的范围。

当前候选尚未运行新的供应商组或托管 CI。两端从同一工作树源码构建，Ubuntu 用 git archive 基线和逐项同步的选定文件，核对了改动源码与脚本的 SHA-256。额外一个仅在测试中编译的滚窗单测在构建回放程序后加入。以下命令从仓库根目录执行，B 为原生 agent-session 的绝对路径，T 为临时父目录，各子目录初始不存在。

```sh
cargo build --offline --locked -p agent-tui --bin agent-session
cargo test --offline --locked -p agent-runtime -p agent-workspace --lib search_scope -- --test-threads 2
cargo test --offline --locked -p agent-contracts -p agent-workspace -p tool-runtime -p agent-runtime -p agent-compose --lib --test user_direction_cas --test user_direction_chain --test user_direction_evicted_cas --test file_revision_resume --test batch_refusal_continuation --test cache_budget_restore --test task_note_write_liveness --test complete_body_observations --test context_retained_receipts --test final_pack_body_coverage --test fs_read_feedback_budget --test fs_read_protocol_exposure --test input_budget_repacking --test failure_working_set_feedback --test task_manage_schema_feedback --test read_body_projection --test long_task_repeat_projection --test context_argument_feedback -- --test-threads 4
cargo clippy --offline --locked -p agent-contracts -p agent-workspace -p tool-runtime -p agent-runtime -p agent-compose --lib --tests -- -D warnings
rustfmt --check --edition 2024 --config skip_children=true crates/agent-compose/src/lib.rs crates/agent-compose/src/operator_settings.rs crates/agent-contracts/src/context.rs crates/agent-contracts/src/lib.rs crates/agent-contracts/src/grep.rs crates/agent-runtime/src/actor/model.rs crates/agent-runtime/src/actor/model/reply_evidence.rs crates/agent-runtime/src/actor/model/search_scope.rs crates/agent-runtime/src/actor/tools.rs crates/agent-runtime/src/services.rs crates/agent-workspace/src/lib.rs crates/tool-runtime/src/tools/search.rs
D=docs/reviews/search-scope-20261217
V=docs/reviews/investigation-views-20261217
python3 -B "$D/scope.py" --binary "$B" --work "$T/verified"
python3 -B "$V/range_control.py" --binary "$B" --work "$T/ranges"
python3 -B "$V/recovery.py" --binary "$B" --work "$T/views"
python3 -B "$V/window_pairs.py" --binary "$B" --work "$T/dry"
python3 -B scripts/doc_consistency.py
```
