# TB143 后续优化复查

日期：2026-10-23。用户要求继续查看还有哪些地方需要优化。本轮检查 TB142 后的当前实现并运行隔离测试，没有修改生产源码或重跑付费实验。分支 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`；开工 796 项共享状态保持，717 项源 SHA 与 TB142 最终清单一致。

## 优先级

| 项目 | 优先级与证据 | 下一步验收切片 |
| --- | --- | --- |
| 只读查询失败使请求内正文去重退化 | P1 优化，当前真实 Native 已复现 | 对可信只读控制失败保留可共享正文键，保留失败回执；未知副作用、变化版本和不完整正文继续隔离 |
| 完整编辑正文未进入统一可见性/去重事实 | P1 一致性，当前 Native + 生产接线证实 | 接入有版本、范围、完整性和已提交状态的正文事实，统一最终装箱覆盖确认及正文共享 |
| Windows 清理时序根因未收口 | P1 可靠性，既有间歇失败仍未定位；本轮只确认保守状态分支 | 先记录 helper、根进程退出与子树确认各阶段耗时和结果，再用受控并发复现 |
| 新 schema 的供应商接收和真实模型效果 | P1 验收缺口，TB142 明确只有本地非严格请求验证 | 后续真实模型验证先做有上限的准入/短任务检查，分开记录兼容性、质量与费用 |
| 混合长序列验收 | P2 验证范围，当前新探针为短流程 | 将 GC、压缩、动态工具、未知副作用、取消/恢复组合为固定的免费长序列，再判断实际任务验证范围 |

前两项是本轮新测得的输入冗余/事实接线缺口。后三项分别是待定位问题和验证范围，不把它们写成新确认的代码缺陷。建议先做第一项的小切片，再统一完整编辑正文事实；Windows 恢复问题单独验收。

## 1. 只读失败仍清空正文共享键

[`model_read_projection.rs`](../../crates/agent-contracts/src/model_read_projection.rs) 的 `ReadBodyProjection::content` 在任何 `!output.ok` 时清空已保存正文，即使可信事实已经明确 `may_mutate_workspace=false`。TB142 修的是批范围提示的消费端，该请求内正文投影是另一个消费端。

使用最终 TB142 ELF（SHA `7fa250817014b10a7b7568af85eccfe087ce104a4baa68dc6d32e074616130cc`）启动两个新 Task：`fs.read a.txt → capability.manage inspect → fs.read a.txt → final`。仅查看目标不同：一个命中 `fs.read`，另一个未命中 `unknown.tool`。文件始终未变，两次读取的内容、版本和原始回执相同；查看结果均携带可信非修改上界，未命中分类为 `no_search_match`。

| 当前最终请求中的读取回执文本 | 查看命中 | 查看未命中 |
| --- | --- | --- |
| 原始单份正文 UTF-8 字节 | 3758 | 3758 |
| 正文共享引用 | 1 | 0 |
| 两个读取回执文本 UTF-8 合计 | 3997 | 7516 |
| 原始文件变化 | 无 | 无 |

该样例多发送 **3519 字节读取文本**。这里统计解码后的函数结果文本，不是完整网络请求字节、token 或账单。两个流程都执行了两个读取，动作由脚本固定，因此没有证明模型多做了一次调用，也没有证明真实降本幅度。

安全的优化范围是已由自有生产者证明只读的控制失败。失败结果本身仍完整呈现，不用失败枚举推断空集，不取消显式读取，不共享错误版本、裁剪结果或未知副作用边界之后的历史结果。

## 2. 完整编辑正文与可见性事实分离

[`patch_content_observation`](../../crates/tool-runtime/src/tools/patch.rs) / [`full_text_snapshot`](../../crates/tool-runtime/src/tools/mod.rs) 已在能完整容纳时发出 `content_coverage=complete_utf8` 和 JSON 编码的精确正文。实际接收链路仍有以下分离：

- [`ActiveTurn::record_protocol_body`](../../crates/agent-runtime/src/actor/mod.rs) 只记录成功 `fs.read`；其注释仍统一把编辑输出当成 patch echo。
- [`file_read_body_identities`、`file_read_body_windows` 与曝光窗口](../../crates/agent-runtime/src/prompt.rs) 只接收 `fs.read`。
- 请求内正文共享也只为 `fs.read` 建键。因此编辑正文虽实际出现在请求里，相关覆盖/去重机制没有统一接入。

本轮另一个新 Task 执行 `edit.patch → fs.read → final`。编辑成功提交，新文件和完整正文快照 SHA 一致；下一请求同时出现工具回执和 User 工作上下文的同一正文，完整正文标记行 217 UTF-8 字节各一份。随后相同版本的读取实际执行，动机为 **`checked-fresh`**，未识别成 `body-visible-current`。

原探针预期 `descriptor-only` 的假设被实际记录否定，末尾断言失败已保留。离线审计保留实际 `checked-fresh`，校验原始请求、提交后文件和 checkpoint 后通过，没有重跑 Native、修改候选或改写原结果。这里证明的是可见性识别和重复输入缺口，不是模型必然会重读。

下一切片应从可信类型化正文观察接入，保留每次操作的结果、版本和范围，共享正文载荷。预提交候选、部分提交、未知 effect、失败恢复和预算裁剪不能自动取得完整正文资格；最终真正进入请求的正文才能确认覆盖。不能通过解析任意 `model_content` 文本来授予事实或直接禁止读取。

## 3. 其他待办的证据边界

Windows 的 [`windows_signal_tree` / `wait_for_tree_helper` / `terminate_observed`](../../crates/agent-process/src/lifecycle.rs) 仍使用有上限的系统树 helper，失败后保持 `Unconfirmed`；持有的根进程句柄不代表整棵子树已确认。本轮没有重新做并发时序压力测试，也未证明此前超时就是某个具体阶段导致。现有保守状态测试通过只说明“信号失败不能当清理完成”的规则保持，不能代替根因定位。

TB142 新条件 schema 的本地编译、Core 拒绝和 Native 请求发送已有证据；真实供应商接收尚未执行，本轮也没有供应商调用。它是下一次真实验证前的验收缺口，不据此推断供应商一定接受或拒绝。

仓库已有长投影和恢复相关单测；本轮新 Native 是 4、4、3 请求的短流程。不能用这些结果替代跨 GC/压缩、动态加载、取消恢复等组合的长序列结论，也不把缺少本轮长序列证据说成所有既有测试都不存在。

## 本轮验证与覆盖

共三个新隔离 Native Task、**11 个合成请求，供应商调用 0**；进程均按预期退出 0，checkpoint 保存，普通 final 未变成持久 Task 完成。只读流程原始文件字节保持；编辑流程仅按临时精确授权修改测试工件。没有原任务续跑、unknown 重放或自动后继。

本轮执行 7 项已有 Windows 定向测试，均通过：

- `cargo test --offline --locked -p agent-contracts --test read_body_projection`：5 项，含变化版本、裁剪、未知变更边界与尾部选择重建引用。
- `cargo test --offline --locked -p agent-runtime --test read_reuse_feedback`：1 项，含精确编辑、真实陈旧版本拒绝和显式重查。
- `cargo test --offline --locked -p agent-process --lib a_failed_tree_signal_does_not_become_a_cleanup_receipt`：1 项，模拟 helper 失败的保守状态。

完整读取了请求内正文投影、正文缓存记录入口、编辑快照构造、读取动机分类和清理 helper/确认关键函数；Prompt 装箱与 Context、Core 的其他调用位置为必要段落读取，相关测试有完整执行和局部源码读取之别。不是全仓库源码审查或全工作区 CI。

证据目录：`experiment-evidence/tb143-followup-optimization-review-20261023`。`native-read-projection/summary.json`、`native-edit-body/audit.json` 为新实测，原始脚本、失败假设和完整请求/事件保留。`FINAL_REVIEW.json`、`FINAL_SEAL.json` 记录源码完整性、检查和旧 TB142 封存核验。本轮生产改动 0，717 源 SHA 保持；本报告中的优化均尚未实施。
