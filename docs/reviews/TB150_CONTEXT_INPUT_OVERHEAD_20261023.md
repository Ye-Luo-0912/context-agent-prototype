# TB150 Context 实际输入开销与重复检查

2026-10-23。本轮确认并修复两处问题：普通成功工具回执在 Context 与当前协议中重复携带全文，以及完整 foreground 正文被普通选材再次计费、随后删重却未补选。前者减少重复输入内容，后者提高既有预算的利用率；两者都不等于模型会减少工具调用或供应商账单必然下降。

最终源清单 SHA 为 `a0fe15afeb515f706f6d132df4d6dd63266dfce0f23317044d0289907bb201f0`：729 个源码/配置文件，5 个已有文件修改、3 个新增，721 个开工文件保持原字节。见 [源增量](../../experiment-evidence/tb150-context-input-overhead-20261023/source-delta.json)。共享工作树既有改动、旧实验封存和历史 unknown 保留；没有暂存、提交、release 或 tag。

## 实际输入检查

先只读核对 TB149 的全部 33 份最终 HTTP 请求正文、33 笔供应商回执与四个 Native 事件流，逐份验证正文 SHA/字节数。它们确实使用 `gpt-6.1-sol / high`；请求 priority，实际响应均报告 default。旧窗已知输入 419,035、输出 3,392，新增 unknown 为 0。这些是旧窗事实，不是 TB150 修复后的成绩。

四个实际任务都只调用一次 `fs.list audit`，但 15,799 字节的 300 行目录回执在后续 29 份请求中同时出现在工具结果与 SELECTED WORKING CONTEXT。累计重复内容 458,171 字节，按仓库估算器为 114,550 tokens；加上其他精确回执副本，总重复内容 459,237 字节。这里计量的是提交正文内重复的内容字节，不能直接当作减去引用后 HTTP JSON 的差额或发票费用。

供应商可选条目归因按返回顺序与输入顺序配对，并核验保留的显式 ID、类型和总量；这种配对属于有证据约束的推断。工具结果占报告输入的 39.34%，selected Context 占 31.88%，合计 71.22%；工具 schema 占 11.34%。大目录的两份全文是明确可避免部分，不能据此删掉必要 schema、权限说明或全部历史。详细数据和逐请求轨迹见 [实际输入审计](../../experiment-evidence/tb150-context-input-overhead-20261023/wire-audit/review.md) 与 [汇总](../../experiment-evidence/tb150-context-input-overhead-20261023/wire-audit/summary.json)。

## 两处修复及免费证明

**成功回执共享。** Runtime 仅对精确来源、精确全文、非 partial 的 ToolObservation 使用 `tool_receipt_reference`。引用必须指向本次 retained 协议内唯一成功的同工具结果，且经实际 `TurnFrame::messages()` 渲染后仍保留完整原字节；已变成 read-body reference 的结果不能充当全文见证。Error、Note、来源/正文不符、artifact、缺失/重复 ID、已压缩来源和不划算的短回执保留原文。Context 身份头、存储原文和既有文件/编辑正文共享保持，选材沿用 source/SHA 绑定的投影成本；不增加权限、ACK 或 FileBodyWindow。

同一真实 builtin fs.list + 默认 SimpleContext/PromptAssembler fixture 中，5,039 字节目录正文由 2 份降至 1 份，Context 文本由 5,228 降至 311 字节，文件覆盖窗口仍为 0。最终相同 8 项 fixture 在精确旧源为 3 过/5 项预期失败，修复为 8/8；实际 Core/RuntimeActor/内建工具路径也在旧源复现 2 份正文，修复路径通过。见 [机制与覆盖](../../experiment-evidence/tb150-context-input-overhead-20261023/prompt-audit/audit.md)、[旧源最终红测](../../experiment-evidence/tb150-context-input-overhead-20261023/prompt-audit/baseline-final-red.log)、[修复定向检查](../../experiment-evidence/tb150-context-input-overhead-20261023/prompt-audit/shared-final-focused.log)、[Actor 旧源红测](../../experiment-evidence/tb150-context-input-overhead-20261023/actor-baseline-red.log)。定向检查后的微小 needless-borrow 清理由最终封存源码验收覆盖。

**foreground 避免重复计费。** 900-token query 已承担 400-token 完整 foreground 正文，旧版又给同一 resident owner 收取 400，导致可装入的 210-token 独立观察被挤掉；删重后只剩 400。修复只提前排除与实际完整 foreground 在 ID、全文、kind/scope/retention/attention/source/semantic、路径、版本和行范围上均一致的可选 owner，并覆盖 primary、Continuation reserve 和两次 expansion。Pinned、PromptRequired、partial 和不同身份保持原路径；最终 pending/ACK 按实际普通条目及 foreground 条目分别验证。

公共 fixture 的实际选材由 400 增至 610 估算内容 tokens，包含一项普通 selected 上限的场景；另有 foreground 作为 Continuation target 的 fixture 返回 710。它证明能装入更多有用材料，不能作为实际输入降低的证据。旧源公共三项为 1 过/2 项预期失败，最终五项 foreground 测试全部通过，含 11 类身份/partial 控制及普通 ACK 身份拒绝。见 [Context 审计](../../experiment-evidence/tb150-context-input-overhead-20261023/context-audit/audit.md)、[旧源红测](../../experiment-evidence/tb150-context-input-overhead-20261023/context-audit/baseline.log)、[最终五项定向检查](../../experiment-evidence/tb150-context-input-overhead-20261023/context-audit/focused-final.log)。

独立交叉复查还发现初版修复会移除 foreground owner 自身的出向 Continuation seed 作用。随后动态验证得到：旧版 foreground400 + 隐藏 target99 = 499；初版修复只剩 400，target 缺失；最终保守 guard 恢复 499。最终对任何带出向 prompt-body edge 的 owner 保留旧选材/展开路径，因此该小类仍保留原重复预算浪费；没有新建 foreground 调度权威。默认 Native 未证实产生此类边，因此不将它说成常见 Native 故障。见 [交叉复查](../../experiment-evidence/tb150-context-input-overhead-20261023/prompt-audit/cross-review-context.md) 和 [动态复现、guard 与适用限制](../../experiment-evidence/tb150-context-input-overhead-20261023/context-audit/foreground-seed-review.md)。

## 重复问题的实际结论

TB149 实际 HTTP 正文已看见既有优化生效：96 个 selected 文件描述符省去重复正文，56 个完整编辑正文 reference。两版都已包含早先修复，因此这不是 TB150 的前后收益。

四个旧任务各自只读取四条不同配置路径一次：精确工具参数重复、同路径重读、同版本可见正文重读均为 0。该样本支持没有观察到这类重复，却没有大于 0 的基线可证明进一步改善。fixed-b 多出的 `fs.list services` 与 `fs.list audit` 的路径、参数和内容不同，属于发现服务文件名的动作，尚未确认冗余；不能直接记成重复 bug 或归因给 TB149 代码。新对照继续分别统计正文副本、精确参数重复、版本/范围重读和全任务调用次数。

## 最终验收

首轮通过后，独立复核发现未覆盖的 outgoing seed 行为。guard 加入后重新封源并执行最终检查；首轮日志和 `source-after-first-pass.json` 保留，最终结果不借用首轮通过代替。

| 最终检查 | Windows | Linux |
|---|---|---|
| Context 完整 lib | 503 通过 | 503 通过 |
| Runtime 完整 lib | 655 通过、1 既有忽略 | 657 通过、1 既有忽略 |
| 8 个 Runtime 集成 targets | 27 通过 | 27 通过 |
| context-contextcore lib | 10 通过 | 10 通过 |
| context-service service/full_contract | 2 通过、18 过滤 | 2 通过、18 过滤 |
| conformance builtin/dependency_boundaries | 5+3 通过 | 5+3 通过 |
| Contracts/Context/Runtime all-target Clippy -D warnings | 通过 | 本轮未执行 |
| agent-tui Native 构建 | 本轮未执行 | 通过 |

命令、退出码、测试计数、日志 SHA、源码前后检查及最终 ELF receipt 见 [validation-summary.json](../../experiment-evidence/tb150-context-input-overhead-20261023/validation-summary.json)。Contracts 源文件未改，本轮未重跑其独立测试；上表不是全工作区 CI。所选 8 源文件格式检查及已有修改源文件 diff 检查通过。

最终 ELF SHA：`025139fe6f645440c34ec11a642ff3ec7525acd1c528cf2ee4835f441c4246db`，对应最终 729 源清单。第一次 Actor fixture 错用 ModelRequest 字段导致的编译失败、隔离 workspace lock/mtime 问题及过大的 seed fixture 均保留在证据与各审计说明中，未将构造失败当行为红例。真正 Actor 红例是同一正文 2 份而非 1 份。

## 新的有界真实任务对照

四个 fresh Tasks 按 baseline-a → fixed-a → fixed-b → baseline-b 执行；同 seed 的提示和初始文件字节一致，基线使用 TB149 精确 726 源 ELF。原本地 8317，两版实际请求均 `gpt-6.1-sol / high / Responses`；requested priority，响应报告档位为 `{'default': 34}`。

每 Task 12 决策/900 秒，全窗 56 attempts / 输入 admission 1,000,000 / 输出 admission 262,144；额外重试每请求 10、全局 20。没有 process grant，仅原五个文件写入授权。helper 初始 Windows/Linux 各 19 项含真实随机端口 HTTP 回环通过，最终审计增量各 11 项通过；准备及循环回放不请求供应商。冻结计划和当前源码/两 ELF/原任务 bytes/controller/build receipt 均绑定 SHA。[计划](../../experiment-evidence/tb150-context-input-overhead-20261023/paid-live/plan.json)、[准备说明](../../experiment-evidence/tb150-context-input-overhead-20261023/paid-prepare/README.md)。

| 本窗实际结果 | 基线 2 Task | 修复 2 Task |
|---|---:|---:|
| 独立产物通过 | 2/2 | 2/2 |
| 模型决策 / 工具 / fs.read | 18 / 22 / 8 | 16 / 20 / 8 |
| 供应商报告输入 tokens | 228,740 | 151,252 |
| 供应商报告输出 tokens | 1,770 | 1,727 |
| 实际 HTTP 正文字节合计 | 943,788 | 642,890 |
| 精确回执重复内容字节 | 253,968 | 316 |
| 经原协议/Native 原文校验的新引用 | 0 | 14 |
| 转发 / 重试 / unknown | 18 / 0 / 0 | 16 / 0 / 0 |

修复组已知输入相对基线变化 -77,488（-33.88%）。这是本次有界样本的实际输入观察。按同 seed 的 audit/read/patch/write 成功状态、文件 revision/范围对齐首个逻辑请求，共 16 个状态；其中已列目录且已知输入的 14 个状态，14 个修复输入更少。额外发现、额外同状态请求、重试都仍在全任务总量，不通过对齐隐藏。14 个已列目录的对齐状态分别减少 3,752 至 4,107 报告输入 tokens。基线两 Task 各多做一次不同范围的 `fs.list services`，修复两 Task 没有该动作；这解释了两次工具/模型决策差异，但不是精确重复调用，也不能把这份小样本的探索行为变化认定为稳定代码因果。对齐情况及每次请求原字节/用量/引用见 [actual-input-audit.json](../../experiment-evidence/tb150-context-input-overhead-20261023/paid-live/actual-input-audit.json)。

新引用逐个与实际请求中唯一的完整成功协议结果、在该模型请求之前发生的 Native 原回执核验；没有只凭调试 ModelInput 或 Context 自称作证。Error/partial/已变换结果不能作为引用见证。小回执若引用不划算会保留字面量，因此不要求所有精确重复内容归零。主机制是大回执的 Context 副本改为引用，实际工具结果原文继续保留。

执行重复另行统计：基线 `{'exact_extra_tool_repeats': 0, 'same_path_extra_read_calls': 0, 'same_revision_range_extra_successful_reads': 0, 'runtime_body_visible_current_reads': 0}`；修复 `{'exact_extra_tool_repeats': 0, 'same_path_extra_read_calls': 0, 'same_revision_range_extra_successful_reads': 0, 'runtime_body_visible_current_reads': 0}`。字段依次覆盖精确参数额外重复、同路径额外读、同版本/范围额外成功读、Runtime body-visible-current 读取。0 对 0 不证明重复调用进一步改善，路径相同也不自动等于无用重读。不同范围的 services 目录发现仍单列。cached-input 报告合计为基线 2,304 / 修复 4,608，缺失次数为 0 / 0，不是缓存因果或账单。

本窗终态为 `four_fresh_arms_observed`，四个 Native 退出码 `[0, 0, 0, 0]`；独立字节/类型 oracle 的完整比较结论为 `True`。Task/Run 身份、checkpoint checksum 和事件 drain 独立检查，普通 final 不作为持久 Task 完成。总 34 次转发，已知输入 379,992 / 输出 3,497，新增 unknown 0；输入/输出预留 0 / 0。relay closed、active=0，账本未超预算。[完整结果](../../experiment-evidence/tb150-context-input-overhead-20261023/paid-live/live-comparison.json)、[账本](../../experiment-evidence/tb150-context-input-overhead-20261023/paid-live/ledger-audit.json)。

此前 TB147/TB148 四笔 unknown 的输入 256,933 / 输出 98,304 预留保持，不释放、不重放；TB149 的 0 unknown 已关闭窗口也保留为历史引用。三个旧封存共 9,252 个文件逐份校验保持。代码及业务质量、请求内机制、已知用量、unknown 预留和发票费用分开陈述：此窗口未验证账单、稳定缓存因果或长程普遍降费，没有自动付费后继。

独立终态复核未导入或执行冻结 controller，直接重算原始 wire、Native 事件、账本、checkpoint 和候选文件：34 次准入/34 次终态、70 条哈希链闭合，14 个新引用全部通过。audit 大列表单独核对为基线 16 次各 1 协议+1 Context 正文，修复 14 次各 1 协议+0 Context 正文，重复大列表字节 252,784→0。最终 729 源、两 ELF 与三份历史封存 9,252 文件通过。见 [独立复核](../../experiment-evidence/tb150-context-input-overhead-20261023/independent-terminal-review.md)、[独立明细](../../experiment-evidence/tb150-context-input-overhead-20261023/independent-terminal-review.json)。

## 审查覆盖与剩余限制

完整读取的对象是上述 33 份实际最终请求/回执与四个事件流，以及改动相关的完整生产函数：PromptAssembler 装配、selected/working-state 渲染、回执与 read-body 投影、成本生成；Context 候选/成本/foreground 计划与实现、required overlay、Continuation 打包、去重、pending/ACK；另有直接调用和相关契约/回归。大型源码文件的其他区域为局部读取或检索，未宣称全文件、完整 Context 生命周期或全仓审查。

已执行的免费红绿证明、首次双平台检查、最终 guarded 检查及付费真实任务属于不同证据阶段。旧测试不能证明未覆盖的 seed 行为，定向机制也不能替代真实质量或账单。出向 prompt-body owner 的旧重复预算浪费有意保留；原成功回执离开最终 retained 协议后，通用共享立即失效并回到原文。没有放宽必要证据、版本、范围、完整性、权限或未知副作用边界。
