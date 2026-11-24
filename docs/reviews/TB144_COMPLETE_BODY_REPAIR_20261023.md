# TB144 完整正文事实与请求投影修复

日期：2026-10-23。用户要求继续修复，本轮落实 TB143 的前两个已复现缺口：可信只读失败后的正文共享、已提交完整编辑正文的可见性与去重。生产接线已完成，供应商调用 0。

开工分支 `main`、HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，797 项共享状态保留。先核对 TB143/TB142 的 717 项源 SHA，再改选定文件。最终 719 项源码/配置中，11 个已有文件改变、2 个新文件，706 项原字节保持；其中正文缓存文件只更新说明。没有暂存、提交、release 或 tag。

## 用户动作与修复结果

| 实际动作 | 修复前 | 修复后 |
| --- | --- | --- |
| 读取 → 查看工具未命中 → 同版本相同正文读取 | 失败结果清空请求内正文键，全文发两份 | 可信只读失败完整呈现，后续相同读取共享原正文 |
| 完整 patch/replace 成功后准备下一请求 | 工具回执和 User 工作上下文重复正文 | 工具原始回执保留，精确重复的 Context 正文用当前请求中的正文引用表示 |
| 随后显式读取相同版本 | 归类 checked-fresh | 正确识别 body-visible-current，实际读取照常执行 |
| 提交未应用、正文裁剪、摘要/范围不符或外部伪造 | 需要保守处理 | 不取得完整正文曝光资格，不取消读写授权、恢复或重查规则 |

### 请求内共享不再把已知只读失败当成修改边界

[`model_read_projection.rs`](../../crates/agent-contracts/src/model_read_projection.rs) 现在区分失败结果本身与工作区修改上界。失败内容仍原样渲染；明确可信非修改的失败可以保留之前成功正文的共享键。未知/修改 footprint、无可信事实和未确认的授权检查仍结束共享区间。引用仍在每次尾部选择后重建，原始 TurnFrame 和回执不变。

### 完整正文有类型化描述和提交阶段

新增 [`file_body.rs`](../../crates/agent-contracts/src/file_body.rs)，在原有 `ToolExecutionFacts` 中增加 serde 缺省的有界可选描述。每项记录规范相对路径、内容 revision 和回执中 JSON 字符串的字节范围，不把文件正文再复制到 metadata。每组最多 16 项、字面量合计最多 16 KiB；资源匹配、范围、UTF-8 边界、完整 JSON 字符串和解码后 SHA 都需要通过检查。

`edit.patch` / `edit.replace` 的自有格式化器从实际文件字节生成候选描述。准备阶段为 `prepared`，不能作为完整曝光；[`actor/tools.rs`](../../crates/agent-runtime/src/actor/tools.rs) 仅在消费 Core 的 `Applied + Durable + 无 ack debt` 回执时发布为 `observed`。Core 提交、权限、effect 身份与恢复权威保持。无改动 patch 走实际观察到当前完整文件的无 effect 分支，不伪造提交。已有完整回执的两个编辑工具在本轮覆盖；描述符形式的其他结果不被提升为完整正文。

发布后的描述仍须由 `observed_file_bodies` 对最终输出检查。失败、artifact 溢出、明确裁剪、失效字节范围、摘要不符或资源不匹配都不给完整窗口。外部 capability 的 `_execution_facts` 仍先被清除；Prompt 对新正文类型要求捕获到的可信事实，不从任意 `model_content` 或缺失的事实推导权限/完整性。旧事实和检查点缺少新字段时读为无新观察。

### 缓存、曝光与最终装箱使用同一来源

[`actor/mod.rs`](../../crates/agent-runtime/src/actor/mod.rs) 将有效编辑正文记录到既有当轮缓存；[`prompt.rs`](../../crates/agent-runtime/src/prompt.rs) 将同一类原生正文来源接入可见窗口、截断后的正文需求和恢复选择。原有 4 行、单行 16 KiB、合计 32 KiB 的缓存界限，以及 related/frequency/recency 选择和 Fresh 身份检查保持。未知修改仍挂起，变化版本不能凭旧字节恢复资格。

Context 共享只处理与可信原始回执**全文相同、来源匹配**的副本，并保留操作结果、版本和 manifest。每个替换都指向最终保留的唯一工具回执，或实际恢复出的同版本完整正文；节省不足时保留原文。错误/部分 Context 条目不走该共享。尾部选择/重新装箱后重建引用，源不在请求里就不生成引用。原始 Context 记录不改写，正文和引用继续位于 Tool/User 数据层。

最终消费确认沿用现有公共 `FileBodyWindow` 接口，普通 final、PASS、任务完成和授权没有新含义。选材/存储预算仍沿原有 Context 规则；本轮改善的是最终输入投影，不宣称所有 Context 选择都已降本。

## 真实 CLI 的原场景对照

冻结 TB142 ELF 与最终新 ELF，使用相同初始 LF 字节、相同脚本动作和精确临时授权。在新目录启动 7 个独立 Native Task，共 **25 个本地合成请求、供应商调用 0**：只读未命中、patch、replace 各一组旧/新对照，另补修复版无改动 patch。replace 通过实际 `capability.manage load` 后调用。

| 度量 | TB142 对照 | 修复版 |
| --- | --- | --- |
| 只读未命中后两个读取回执文本 UTF-8 合计 | 7516 字节 | 3997 字节 |
| 同场景正文共享引用 | 0 | 1 |
| patch 下一请求完整正文份数 | 2 | 1 |
| replace 下一请求完整正文份数 | 2 | 1 |
| 编辑后相同版本读取动机 | checked-fresh | body-visible-current |
| 配对最终文件 SHA | 与目标完全一致 | 与对照及目标完全一致 |

读取文本减少 **3519 字节，约 46.82%**；该口径是解码后的读取函数结果文本，不是整个网络请求、token 或账单。三个配对场景动作数分别相同，不能推断真实模型少调用了工具。所有读取实际执行，7 个 Native 均退出 0、checkpoint 字节数与 checksum 校验通过，持久 Task 都没有被普通 final 标成完成。

最终新 ELF SHA：`5767c6b33f56951d022098db1e776ac14deae18839dd8f76dc01ecfbe839d8c1`；源清单 SHA：`23eaae8451f2bf056db73f52149a78998b3184bae06622a1f622e6bee0c58e5a`。构建前后核对全部 719 源，固定 Debian 构建器、`--network none`、`--offline --locked`；对照始终使用原 TB142 ELF，不重写旧捕获。

## 定向验证

| 检查 | Windows | Linux |
| --- | --- | --- |
| Contracts | 233 lib + 9 集成通过 | 相同 |
| tool-runtime | 380 通过、1 ignored | 相同 |
| Core | 172 通过 | 相同 |
| Runtime lib | 638 通过、1 ignored | 640 通过、1 ignored |
| Runtime 定向集成 | 216 通过、1 ignored | 相同 |
| Compose 事实/读取授权边界 | 5 通过 | 相同 |
| Conformance | 8 通过 | 相同 |
| 四包全目标 Clippy，-D warnings | 通过 | 未执行 |

新增契约回归覆盖准备/提交阶段、字节移位和裁剪、摘要/资源不符、恶意/重叠范围、旧格式与外部生产者剥离。新增实际 Core 集成覆盖已提交 patch/replace、提交未应用、无改动 patch 与显式读取。Prompt 回归验证原始数据不改写、当前窗口、尾部裁剪后的受限恢复和源缺失时保留原文。既有陈旧版本、未知 effect、取消恢复、预算重新装箱、完整/部分读取边界均通过定向套件。

原只读失败回归先在旧实现失败，再通过修复。初版新增测试把已拒绝输出一定携带 native facts 当成前提，以及未由测试宿主加载 `edit.replace`，分别出现失败；修正了测试前提，保留原日志。Clippy 首轮仅新增测试的切片写法失败，修正后最终四包全目标检查通过。最后的格式和 Clippy 对冻结源码复核；文档一致性和选定 diff 另检查。不把定向结果说成全工作区 CI。

## 交付与范围

代码、直接调用链、契约和必要测试已接线；其他源码仅按相关段落读取，没有全仓库审查。证据目录：`experiment-evidence/tb144-complete-body-repair-20261023`，核心机器结果为 `source-delta.json`、`native-proof/summary.json`、`FINAL_REPAIR_AUDIT.json`、`FINAL_SEAL.json`。旧 TB143/TB142 封存完整性另核验，旧 unknown 不重放，无后台运行或自动付费后继。

新增描述受原输出预算约束，溢出、裁剪、部分结果或不规范身份会保守退回原文/现有读取路径；不声称每种回执都能共享。真实模型的调用选择、长程业务质量、供应商接收和费用效果没有在本轮重新测量。Windows 清理根因、新条件 schema 的供应商验收与混合长序列仍是独立后续范围。
