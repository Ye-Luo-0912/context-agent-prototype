# TB149 Context 选材与正文边界修复

日期：2026-10-23。用户要求继续检查 Context，发现问题后修复，并使用本地中转站做有界对照。本轮限定为四处已复现的问题：Continuation 预算闲置、失败读取被当作 foreground 正文、近期外置引用被旧候选挤出，以及替换 ContextEngine 的精确副本判断遗漏渲染身份。生产实现已接线；声明范围的双平台验收通过，四个新真实任务均正常退出且独立产物检查通过。实际请求统一为 `gpt-6.1-sol / high`。本窗未证明降费：修复版输入与工具次数稍高，机制效果与真实任务回归结果分开陈述。

共享工作树基线为 `main` / `50bccd2086bb7a6cce6adb7638635bb74440f027`。按 TB149 `before/` 精确字节审查本轮差异，保留其他未提交改动及先前封存证据；未暂存、提交或创建 release/tag。

## 已复现的问题与修复

| 问题及触发条件 | 修复前证据 | 最终实现与边界 |
| --- | --- | --- |
| 任一候选携带 Continuation，固定预留使主选材选不进 seed，预留又不返还 | 900 预算下，合计仅 8 token 的 seed/target 全未选入；1500 预算下，超大 seed 使独立 560-token 观察也被排除 | 新 `materializer/dependency_packing.rs` 仅为可容纳的 live 直接依赖预留，留出 seed 空间，把未用预算返还主选材；补选的新 primary seed 可考虑直接依赖。两阶段共用总计 8 项扩展上限、去重和 `max_selected_items`，不递归扩展 target；无可容纳 Continuation 时保留单次普通选材路径。 |
| 成功 fs.read 后出现更新的同路径失败读取，Error 被选作 foreground 正文 | 公共 ingress 加受控 owner fixture 中，foreground 只有 `TEMPORARY_READ_FAILURE`，成功正文缺失，且没有 optional miss | Resident、Warm、retry、Stored、resolved-cold 的候选与最终 realization 均检查可承载正文的 kind 及原有文件身份；保留无 source 的 Note/path-header 旧 replay 契约。Error 仍可普通选材和显式 fetch；部分正文仍明确 partial。旧消费 ACK 已拒绝 Error，因此本项是正文选材错误，未证明产生虚假成功曝光。 |
| 同一 hot/checked 实体超过 32 条历史引用，候选先收最旧 32 条再排序 | 公共 restore/materialize 探针：40 项 hot 返回 tick32..5，最新 40 不可见；相同历史 cold 返回 40..13。最新标为 OpenLoop 仍被候选截断挡住 | 同实体索引、Warm buffer 与近期 tail 从新端取候选；32 行/512 估算 token 上限不变。遇 oversized 可选描述符继续寻找后续可容纳项。只改善有界候选窗口，不扫描全历史或声称全局 OpenLoop/访问时间最优。 |
| 最终装箱把同 ID/原文字节但渲染身份不同的行当作精确副本 | 支持的替换引擎可提交实际契约接受的 Error/文件观察同 ID frame：Error 被删后，剩余文件观察正文因协议窗口已可见而省略，旧精确副本分支却不记 required miss | Runtime `record_final_pack_drop` 的精确副本分支增加 kind、scope、source、semantic 相等条件，保留独立的真实完整文件窗口覆盖判断。未改变 Core 授权、提交、ACK 构造或恢复权威。 |

Pinned、PromptRequired 与普通候选的每次 primary 优先级保持。预留可能暂时挤出较大 Pinned 候选，最终服务路径仍由既有 `apply_required` overlay 排除可选项后补回 mandatory，确实装不下时报告显式 miss；不能把 helper 单独描述为全局最优选材器。

## 已执行的局部证据

- Continuation 隔离定向 16 项通过，其中 5 个新增用例；foreground 最终隔离模块 17 项通过，其中 4 个新增用例，含 14 种 replay 类型/来源/owner 形状。重复执行不叠加为新增覆盖。[生命周期复现与实施](../../experiment-evidence/tb149-context-followup-repair-20261023/lifecycle/review.md)、[实现验收说明](../../experiment-evidence/tb149-context-followup-repair-20261023/lifecycle/implementation.md)。
- 相同 external-ref 新测试，精确旧 materializer **0 通过/5 失败**，当前生产 **5/5 通过**；Context lib/tests Clippy `-D warnings` 通过。[旧版红控](../../experiment-evidence/tb149-context-followup-repair-20261023/retrieval/baseline-regression.log)、[修复绿控](../../experiment-evidence/tb149-context-followup-repair-20261023/retrieval/shared-regression.log)、[Clippy](../../experiment-evidence/tb149-context-followup-repair-20261023/retrieval/clippy.log)。
- 相同 Runtime final-pack fixture，旧版 **5 通过/2 失败**，修复后 **7/7 通过**；含真实契约校验与 PromptAssembler 渲染，属于 crate 单元回归，不是完整 Actor 生命周期。[边界说明](../../experiment-evidence/tb149-context-followup-repair-20261023/consumption-audit/review.md)、[前后命令与 SHA](../../experiment-evidence/tb149-context-followup-repair-20261023/consumption-audit/local-validation.json)。
- 独立精确 delta 初审未发现必须修正项，但完整套件随后发现下面的真实兼容回归，复核记录已补充纠正经过。已读 direct expansion、总上限、返还预算、mandatory overlay、foreground owner/blob 双门、external 界限及 Runtime alias。[最终复核](../../experiment-evidence/tb149-context-followup-repair-20261023/retrieval/final-delta-review.md)。

初次探针 manifest 相对路径错误、共享接线中途的 mandatory ContextKind 类型错误及旧 fixture 赋值错误均已单独保留，没有覆盖原失败或把构造失败算为行为验证。

## 最终验收与纠正记录

首轮 Context 双平台均为 **496 通过、1 失败**，失败为 `tests::batch_required_plan::mixed_exact_entity_and_path_refs_survive_batch_demotion`。原日志保留为 [Windows](../../experiment-evidence/tb149-context-followup-repair-20261023/windows-context.log)、[Linux](../../experiment-evidence/tb149-context-followup-repair-20261023/linux-context.log)。

该失败后来定位为本轮新 kind gate 引入的真实兼容回归，不是环境噪声：`index/entity.rs` 明确支持无 source 的 `path\nbody` replay 正文，既有混合冷页 fixture 用 Note 表达该合法来源，而最初只允许 ToolObservation/FileObservation 的新 gate 错误排除了它。修正加入仅限 `kind=Note && source=None` 的窄例外，并继续要求既有文件正文谓词；无 source 时仍必须有独立路径首行，单纯盖 file_path 不足。Error 无论 source 如何仍被拒绝，有 source 的 Note 也不获例外。原失败测试保留，不通过改写期待或忽略用例消除失败。独立复核已对照上述 index 契约确认该例外范围；不新增系统指令或授权。

最终原失败用例隔离通过，foreground 17/17，双平台完整 Context 各 498/498。[兼容修正及字节证据](../../experiment-evidence/tb149-context-followup-repair-20261023/lifecycle/legacy-replay-correction.md)。

| 检查 | Windows | Linux |
| --- | --- | --- |
| Contracts lib / read_body_projection / verification_progress | 236 / 7 / 2 通过 | 236 / 7 / 2 通过 |
| context-simple 完整 lib | 498 通过 | 498 通过 |
| agent-runtime 完整 lib | 647 通过、1 既有忽略 | 649 通过、1 既有忽略 |
| 7 个 Runtime 集成 targets | 26 通过 | 26 通过 |
| context-contextcore lib | 10 通过 | 10 通过 |
| agent-context-service service target 的 full_contract 过滤 | 2 通过、18 过滤 | 2 通过、18 过滤 |
| conformance builtin / dependency_boundaries | 5 / 3 通过 | 5 / 3 通过 |
| Contracts / Context / Runtime all-target Clippy -D warnings | 通过 | 本轮未执行 |
| agent-tui Native ELF build | 本轮未执行 | 通过 |

实际命令、退出码、日志 SHA 和源码前后校验在 [validation-summary.json](../../experiment-evidence/tb149-context-followup-repair-20261023/validation-summary.json)。Contracts 在兼容修正前已通过，相关源文件未变；修正后不重复执行。Linux 通过固定 Docker builder、`--network none`、Cargo `--offline --locked` 构建。此表不是全工作区 CI。

所选 9 个文件的 `rustfmt --edition 2024 --check --config skip_children=true` 与所选已有源文件 `git diff --check` 均通过。一次误用 edition 2021 的格式化递归触及 11 个无关测试文件；仅撤回该次格式变动，全部恢复为开工清单的精确 SHA，之后重新封源并完成上表验证。[恢复清单](../../experiment-evidence/tb149-context-followup-repair-20261023/format-incident/restoration.json)。

最终 726 个源/配置文件：6 个已有文件修改、3 个新增、717 个开工源保持。最终源清单 SHA：`4b1c30b09d903c2abaf38fce86ccc07a7fd9a80fe64252194e1eb8cdcdec4d7c`；fixed ELF SHA：`3bb37ba7f12d684aaf63d5c4a2e1169c4540e87976c61dd71311fca1ea7a1e8d`。源码副本、差异和原初验清单都保留在证据目录。[source-delta.json](../../experiment-evidence/tb149-context-followup-repair-20261023/source-delta.json)。

## 有界真实任务对照

这是用户已授权的新窗口，使用原本地 `http://127.0.0.1:8317/v1`，两版均为 `gpt-6.1-sol / Responses / high`，请求 `service_tier=priority`；33 次上游响应均报告 `default`，不认定实际 priority 服务或计费档位。顺序固定为 `baseline-a → fixed-a → fixed-b → baseline-b`；同 seed 的初始字节和任务提示相同。使用 TB147 精确原 ELF 与本轮新 ELF，每个新 Task 独立状态；未重跑旧 Task 或改写历史证据。[冻结计划](../../experiment-evidence/tb149-context-followup-repair-20261023/paid-live/plan.json)、[实际请求审计](../../experiment-evidence/tb149-context-followup-repair-20261023/paid-live/wire-audit.json)。

全局上限 56 attempts / 输入 admission 1,000,000 / 输出 262,144；单逻辑请求额外重试 10、全局 20；每 Task 12 decisions / 900 秒。无 process grant，仅五个文件的受限写入。准备阶段 Windows/Linux 各 8 helper unit + 1 实际本地 HTTP 集成通过，并在冻结前修正了 durable ledger 缺少 input_bytes 导致的审计 KeyError；生产 relay/scenario 副本保持 TB148 原字节。[helper 复核](../../experiment-evidence/tb149-context-followup-repair-20261023/paid-prepare/final-helper-review.md)。

| 本窗实际结果 | 基线 2 Task | 修复 2 Task |
| --- | --- | --- |
| Native exit 0 / 独立字节与类型 oracle | 2/2 / 2/2 | 2/2 / 2/2 |
| 模型决策 / 工具 / fs.read | 16 / 20 / 8 | 17 / 21 / 8 |
| 重复相同调用 / 工具失败 | 0 / 0 | 0 / 0 |
| 供应商报告输入 / 输出 | 203,111 / 1,687 | 215,924 / 1,705 |
| 转发 / 重试 / unknown | 16 / 0 / 0 | 17 / 0 / 0 |

四组均 checkpoint checksum 有效、事件 drain 完整，Task/Run 身份各自唯一；普通 final 后 `task_completed=false`，没有将产物通过伪装成持久任务终态。总 33 次转发，已知输入 **419,035**、输出 **3,392**；新增 unknown 及输入/输出预留均为 **0**。relay 已关闭、active_calls=0；ledger 与 receipt 已知/预留总额一致且预算未超。[完整比较](../../experiment-evidence/tb149-context-followup-repair-20261023/paid-live/live-comparison.json)、[账本审计](../../experiment-evidence/tb149-context-followup-repair-20261023/paid-live/ledger-audit.json)、[独立终态复核](../../experiment-evidence/tb149-context-followup-repair-20261023/independent-terminal-review.md)。

修复 A 与基线 A 调用序列相同；修复 B 多一次不同参数的 `fs.list`，因此多一个模型决策，修复组输入合计比基线多 12,813，未观察到用量下降。reported cached-input 合计为基线 2,304 / 修复 4,608，这不是账单或缓存因果证据。全部逐次实际 HTTP 请求字节都校验了 model/high/tier，并与 durable ledger SHA 绑定，未捕获认证 headers 或密钥。

此前 TB147/TB148 的 4 个 unknown 及输入 256,933 / 输出 98,304 预留保持，不释放、不重放、不计入本新窗口。两份历史终态清单已在启动前核验不变；终态独立复核再次校验。免费 Native foreground 探针的 invalid-range 错误没有 path/resource touches，原正文仍在协议中，未隔离本轮 foreground 修复；保留该负结论。

默认 Native 当前只自然生成 SharesEntities/DerivedFrom，未找到默认 Continuation 生产者。其免费 typed-state/checkpoint 复现成立，但普通短新 Task 不证明该分支在真实模型中触发。同样，普通短任务也未必有超过 32 条同实体历史引用。替换引擎 alias 缺口已在支持的 adapter 边界复现，尚未从默认 SimpleContext 生产路径复现；默认引擎通常克隆同一条目的元数据并移除完整重复项，不能把该 fixture 说成日常运行普遍故障。

因此，普通四 Task 付费结果首先是**真实模型回归 smoke**。只有实际 admitted history 与 wire ref/selection 记录证明触发，才能另报对应机制效果。质量、模型决策数、工具数、已知用量、未知预留、传输恢复与持久 Task 完成分别陈述；小样本不能推出稳定降费、原题原裁判成绩或长程普遍收益，不自动创建付费后继。

## 源码审查实际覆盖

完整函数读取包括：materializer 的候选/主选材与新 dependency helper 全部函数；`packed_item_tokens`、receipt/descriptor 计价；foreground 规划、实现与身份/version helpers；`apply_required`、required budget/eviction、duplicate foreground；Context materialize、ACK 与 complete-window/descriptor 判定；external-view 收集/排序/装箱；catalog search/Stored residual 计划与匹配、inspect/fetch、access stamp 和 dependency ingest；Runtime `record_final_pack_drop`、`final_pack_window_covers`、selected-body 计价及候选选择；相关 prompt 渲染、省略与精确回执投影，以及实际 materialization 契约校验。

局部文件读取包括：Runtime 装箱调用方、最终 ACK 构造；Context ingest 分类、cold resolution、存储 IO/GC、checkpoint 校验、窗口与 pending capture；相关 contracts 字段、工具 schema/dispatch、RuntimeServices 配置及必要测试。完整读取上述函数不等于完整读取其文件或全部 crate。未把静态推导冒充运行复现，未把免费探针、局部测试或接口存在替代完整验收、默认启用、实际质量或供应商降本结论。
