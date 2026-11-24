# TB141 后续优化点只读审查

日期：2026-10-23。用户选定任务：继续查看哪些地方需要优化。本轮仅检查当前代码、冻结真实记录，并运行本地探针和已有定向测试；没有修改生产源码，没有供应商调用，也未重跑旧实验。

当前分支 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。开工 793 项共享工作树状态保留，TB140 的 717 项源 SHA 均与当前实现一致。本报告列出待实施项，不把建议标为已修复。

## 优先级与证据

| 项目 | 优先级 | 证据强度 | 下一步验收切片 |
| --- | --- | --- | --- |
| Runtime 自有控制操作的执行事实缺失 | P1 | 当前源码、真实 facts=null、本地合成投影复现 | 搜索/查看等明确无工作区修改的控制操作产生可信事实；外部能力继续不受信任 |
| 能力可用性及参数契约不精确 | P1 | 当前组合接线、真实失败、实际 SchemaProfile 探针 | 配置状态与公开 op 一致；按 op 校验必填参数、目标类型和引用格式 |
| Windows 进程树清理超时 | P1，独立可靠性项 | 历史失败与当前控制流；本轮未重新制造超时 | 分阶段耗时与退出/子树证据，再定位超时原因 |
| 完整编辑快照尚未接入统一正文事实 | P2 | 当前代码和真实请求重复；收益尚待验证 | 类型化完整快照接入可见性、消费 ACK 和有界复用 |
| Host recipe 状态仍易被理解为业务未完成 | P2 | 一次真实 final 与当前渲染模板 | 明确 recipe 状态的命名和适用范围，不推断 PASS |
| 长序列验证覆盖不足 | P2，验收基础 | 最终对照仅两类短任务、每版四样例 | 固定长序列和压力矩阵，独立统计正确性、冗余与成本 |

## 1. Runtime 自有控制结果缺少事实，是最先值得处理的缺口

TB140 `exact_eof-fixed-a` 中，`capability.manage` 的 search、inspect 和失败的 read_skill 三个真实结果都记录为 `facts: null`。这些控制操作由 Runtime 的 [`CapabilityAwareDispatcher`](../../crates/agent-runtime/src/capability/mod.rs) 产生，但 `execution_facts` 又将非动态能力结果交给 base dispatcher；Builtin 的事实入口只认自身拥有的工具和事实。

这不仅影响统计。TB140 的 `unresolved_batch_scope` 在没有可信事实时会保守退出；这种保守性本身应保留。本轮用冻结真实 Core 拒绝结果和真实 search 结果，构造公开 `PromptAssembler` 的合成输入序列，实际得到：

- 批量拒绝后，范围提示存在。
- 插入带实际空事实的 search 结果后，范围提示消失。
- 对照只将该控制结果改为已知无工作区修改的事实，范围提示保留。

这是免费合成投影复现，不是声称该序列已经发生在原付费窗口，也没有执行新工具或更改授权。探针结果见 [control-probe-result-v2.json](../../experiment-evidence/tb141-optimization-review-20261023/control-probe-result-v2.json)。

建议由拥有该控制操作实现的 Runtime 路径生成有限、准确的事实及失败类别，避免依赖不产生该结果的 base 去解释。先覆盖能明确证明无工作区修改的 search/inspect/read_skill；load/unload 的委托行为需单独核对。不能仅按工具名、ToolSpec 的 ReadOnly 声明或输出文字认定无副作用，也不能把外部 capability 输出升级为可信事实。

验收应包含实际 Core/Actor 的“批拒绝→搜索/查看→报告→独立处理”，以及未知外部操作、伪造事实、失败控制调用的负例。保持未知副作用边界，不以放松 Unknown 来保住提示。

## 2. 能力与参数契约应更贴近实际支持范围

已确认的四个缺口：

- Native 组合在 [`main.rs`](../../crates/agent-tui/src/main.rs) 使用 `plugins: None`，Compose 仅在 Some 时接入插件目录；控制 schema 仍无条件公开 `read_skill`。真实调用 `read_skill name=edit.patch` 因没有目录失败。
- `capability.manage` 的 schema 只要求 `op`，没有按 inspect/load/unload/read_skill 要求 `name`。实际 SchemaProfile 接受 `{"op":"load"}` 和 `{"op":"read_skill"}`，执行实现随后才拒绝缺少 name。
- `name` 的描述仅说明工具名，read_skill 实际需要技能 ID，两个命名空间容易混淆。配置目录缺失的真实失败又被通用显示层提示为“按 schema 修参数”，而该调用已经符合当前 schema。
- [`artifact.read`](../../crates/tool-runtime/src/tools/artifact.rs) 的 reference 仅声明 string，实际 SchemaProfile 接受 `"none"`，ArtifactLocator 解析器拒绝。真实窗口已出现这一调用。拒绝发生在制品读取前，未发现越权读取。

本轮直接使用已构建的实际 `SchemaProfile` 与 `ArtifactLocator` 运行探针，而非另写一个近似校验器。上述输入被接受；未知 op、错误 reference 类型则正常被拒绝。结果见 [schema-probe-result.json](../../experiment-evidence/tb141-optimization-review-20261023/schema-probe-result.json)。

建议先处理“完全没有插件目录”这个确定状态，再考虑动态技能启停；动态变更需要与 surface revision、捕获的 schema 和现有 Core 检查一致。参数按 op 区分必填字段及目标类别；制品引用补精确的语法约束，同时保留已有 context:// 命名空间纠正能力、sealed/draft 身份、恢复谱系和 digest/confinement 检查。

预期作用是减少错误调用机会和无效纠错轮次，实际减少多少尚未重新测量。schema 更严格不意味着调用自动得到权限，也不能代替执行期的安全校验。

## 3. 完整编辑快照的复用仍有结构性空间

TB140 的 `scoped_edit-fixed-a` 在 `allowed.txt` 的完整编辑回执已经进入前一份请求时仍再次读取，动机记为 `descriptor-only`。这是当前正文事实接口主要面向 fs.read 的范围限制：

- [`actor/mod.rs`](../../crates/agent-runtime/src/actor/mod.rs) 的 `record_protocol_body` 只记录 fs.read，其他编辑结果在应用修改失效后不入正文缓存。
- [`prompt.rs`](../../crates/agent-runtime/src/prompt.rs) 的正文身份、窗口与重注入选择同样主要来自 fs.read。
- 新的 `complete_utf8` 回执已经能向模型提供精确内容，但尚未成为统一的类型化完整正文事实。

另对最终四个修复样例的请求做了逐条精确字符串核对：9 份请求同时在 Tool 消息和 User 工作上下文中携带同一完整编辑回执，累计多出 3085 UTF-8 字节。见 [snapshot-duplication-audit.json](../../experiment-evidence/tb141-optimization-review-20261023/snapshot-duplication-audit.json)。这是重复载荷观测，不能直接换算为供应商 token 或费用节省。

下一步可把可信原生完整快照接入可见性、消费 ACK、有界复用及请求内去重。必须验证 Core 提交结果、路径/revision/精确字节、最终打包后的实际可见性；部分预览、失败/未知提交、被截断回执和过期版本不具有完整覆盖。不能只匹配 `full_text_utf8` 文本或复制几个元数据字段来伪造 fs.read 事实。

需要覆盖多文件、空文件、CRLF/EOF、部分截断、checkpoint/GC 后再注入、外部变化和显式重读。当前正文已经可见时模型仍可能选择复核，因此这项接线并不保证消除所有重读，不能强制跳过读取来制造收益。

## 4. Windows 清理应先补观测，再决定算法或超时调整

历史 TB138/TB139 多次出现 `tree helper timed out`，降低测试并发后通过。本轮没有重新做进程压力试验，未确定超时根因。

当前 [`agent-process/lifecycle.rs`](../../crates/agent-process/src/lifecycle.rs) 调用系统 taskkill，等待预算为 2 秒；之后可能通过已持有句柄终止根进程，但 helper 失败仍使整体清理返回 Unconfirmed。这个结果不能改成成功：根进程退出不证明整棵树已被清理，PID 身份与子树证据也不能省略。

建议单独记录 helper 启动、等待、返回码、根进程状态和清理确认的阶段耗时，复现冷/热启动及串行/并发场景。先区分调度/启动延迟、helper 执行和真实清理失败，再评估处理方式；直接增大等待值或忽略 Unconfirmed 不构成根因修复。

## 5. 完成相关提示与验证矩阵仍可改善

一个 TB140 对照 final 在精确文件任务已经交付后，仍把 host verification pending 当作未解决项。当前模板虽已明确 `scope=recipe_only ordinary_final_gate=false`，前面仍以通用 `VERIFICATION STATE` 标题呈现。可进一步将命名和说明限定到 host recipe 状态，保留真实失败和未知值，不制造 PASS，也不把普通 final 当作持久 Task 完成。

现有最终真实对照为两类短文件任务、每版四个样例。下一轮实现验收应补固定的长序列：多文件交替读取、不同窗口、主动/未知修改、动态能力、上下文压力、checkpoint 和取消恢复；分别统计实际正文可见性、同版本读、调用失败、交付质量、输入输出与 unknown。先用供应商无关序列验证机制，再按新的选定任务决定真实配对；本轮没有新付费窗口。

## 本轮验证和建议顺序

执行了两个本地探针，以及 Windows 已有测试：技能读取 1 项、ArtifactLocator 4 项、context:// 命名空间隔离 1 项，共 6 项通过。控制投影探针的初始构建缺少 Windows native link-search，随后发现需要解包事件 facts 的 version envelope；探针修正及原失败记录均保留，没有修改生产代码。

完整读取控制 schema/snapshot、run_manage/read_skill、执行事实分派、正文记录及 Windows helper 等本次关键函数，周边文件和 progress_header 仅定向读取相关片段，并逐条核对相关真实请求。合成投影证据、历史真实行为和静态推导已分别说明；没有做全仓逐行审查或完整 CI。

建议下一个实现切片聚焦 **Runtime 控制事实与能力/参数契约**，先把事实来源、可用性和 schema 对齐；完整编辑快照的统一复用作为后续切片。Windows 清理问题单独按可靠性验收推进。所有项目目前仍是本轮识别的待实施项。
