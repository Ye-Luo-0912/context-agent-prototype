# TB213：真实 APK 长程静态逆向与 agent 修复

2026-11-07，分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。用户提供 APK，明确授权由仓库 agent 做真实逆向、直接使用现有供应商额度，并在观察实际执行后调整仓库。本轮在共享工作树中完成，未暂存或提交其他改动。

最终产物包含约 2.25 万字符中文静态报告、结构化发现、12 项结论复核记录、25 项证据和可复现脚本。最后一个 Task 通过实际 `verify.run`、Core verified completion、公开 checkpoint 恢复后的 Completed 和终态拒绝续行检查。过程经历多次失败、独立 Task 承接文件及模型切换；不是首个 Runtime 一次执行成功，也不是完整 Dart 业务源码恢复。

## 用户交付与实际范围

输入文件大小 39,239,070 字节，SHA256 为 `6be02820554fef25d77c3887ac6c0a66fd835b598fb806eb49382aa17ccd3c56`。原文件和所有运行副本的摘要均核对未变。

- [可下载交付包](../../artifacts/tb213-apk-static-20261107/apk-static-review-20261107.zip)：45 个文件，39,455,489 字节，含原 APK 副本、最终交付、引用证据、脚本及工具版本；ZIP 逐项摘要已验证。
- [最终报告](../../artifacts/tb213-apk-static-20261107/deliverables/REPORT.md)、[复核说明](../../artifacts/tb213-apk-static-20261107/deliverables/REVIEW.md)、[复现说明](../../artifacts/tb213-apk-static-20261107/deliverables/README.md)。这些文件是 agent 产物的逐字节副本，宿主未手工改写分析内容。
- [结构化发现](../../artifacts/tb213-apk-static-20261107/deliverables/findings.json)、[12 项审阅记录](../../artifacts/tb213-apk-static-20261107/deliverables/review.json)、[请求与完成审计](../../experiment-evidence/tb213-apk-long-task-20261107/live-audit.json)。包内 `PRE_REVIEW_REPORT.md` 是保留错误的历史稿，当前稿为 `deliverables/REPORT.md`。

机械交叉核对支持的基础事实：应用名“野果短剧”，包名 `org.ypeio.jsqsqk`，版本 1.0.0/code 1，minSdk 23、targetSdk 35，入口 `com.hdxy.ygdj.MainActivity`。APK 含单个 DEX、双 ABI native 库及 Flutter/Dart AOT 业务载体；Java 层可读部分主要包含框架、插件和音量桥接。

模型复核修正或限定了“只有一个自有类”“默认 Application 排除其他初始化路径”“库存在即实际使用”等结论，并保留混淆类归属、真实网络主机、HTTP 方法、token 落点、TLS/pinning、运行时标识符采集等未验证项。清单/ZIP/证据定位由宿主机械检查，语义复核由另一个 Task 的模型回读现有证据；这两者都不能证明每一句推断正确。最终报告仍含需要读者审慎复核的措辞，未作为完整安全审计或已确认漏洞交付。

宿主制定复核要求、指明最后一条记录错位，并准备便携 Java 21.0.13、JADX 1.5.6、Python 3.12.3/Androguard 4.1.4、任务和固定验收器；解包、反编译、脚本、报告及修订由仓库 agent 执行。初始角色仅允许指定 Python/Java 程序及限定目录写入；后期复核角色只提供文件工具与固定验收工具。进程程序白名单不是 OS 文件系统/网络沙箱。任务要求离线静态分析，实际轨迹未执行 APK 或访问提取出的业务端点；供应商请求及宿主下载工具另属准备环境。

## 实际故障与生产修复

1. **清洁 Windows 子进程不能导入工具依赖。** 去除全部环境变量后 Python 的 `asyncio`/SSL/Androguard 导入报 WinError 10106。因果探针中，仅恢复 `SystemRoot` 即成功。`tool-runtime/src/child_env.rs` 在清洁模式保留该 OS 启动变量，随后显式 remove/override 仍优先，应用配置和凭据仍按原清洁策略处理。
2. **模型只在触顶后才得到分段反馈。** `agent-runtime/src/actor/model.rs::model_output_preparation_note` 现在在自治首次决策前声明实际输出 cap，给出 `cap/4`、限制在 64–2048 字符的保守新文本目标，提示以完整小段持久化并增量修改。提示同时进入焦点成本和最终装箱统计。字符目标不是 tokenizer 保证，真实 4k 窗口仍发生触顶；半截工具参数始终不执行。
3. **大 JSON 反复猜文本锚点，修订失败。** 新增可选目录工具 `edit.json`，以当前 `fs.read` 的 `base_revision` 和 RFC6901 pointer 替换已有节点，至多 16 个 hunk。`hunks[].new` 是 JSON 编码后的字符串值，沿现有 workspace 预备事务、Host effect binding 和 Core 审批/提交，无文件正文回显。拒绝过期版本、缺节点、非法 pointer、重复键及非整数/超范围数字，避免静默数值损失；支持整数、字符串、数组、对象、布尔和 null。格式与键序可能规范化。本切片不提供新增节点或任意 JSON Patch 操作。
4. **未派发的重复请求被错误计为新失败命令，阻塞完成。** I 阶段验收已通过，`duplicate_no_progress` 仍留下合成 failed-command，Core 继续拒绝完成。`actor/tools.rs` 为该 Runtime 原生拒绝附加无变更事实；`execution/freshness.rs` 仅在 `executed=false` 且原生 facts 确认无 mutation 时排除这条新执行债务。事件/停滞提示仍保留，先前真实失败和 unknown 不被清除。生产 Actor/Core 回归验证“坏锚点 → 重复抑制 → JSON 修复 → checkpoint 无新债务”。

另修正两处**测试宿主**接线：B 阶段漏用既有生产 `RetryingTransport`，后续按原有有界格式再决策及 fully-reported-usage 门禁接入；L 阶段只读事件订阅落后 943 条时错误取消任务，改为记录观测缺口并继续，以 Core 持久日志核对完整事实。M 阶段仍观测到 1577 条 live 事件落后，但任务完成；没有把缺失订阅事件当作完整轨迹。

## 运行结果与失败保留

每一阶段均是独立身份和新 Task/Native，复制上一阶段文件前逐字节核对，未冷恢复已经退出的旧 Runtime。失败阶段维持原 Active/未完成状态，未补造 CompletionRecord。

| 阶段 | 模型 / 单次输出 cap | 实际转发 | 结果或停止原因 |
|---|---|---:|---|
| A | Flash / 4096 | 88 | 清洁环境与长输出失败，7 次输出触顶 |
| B | Flash / 4096 | 15 | 1 次触顶后工具 JSON 格式失败；宿主缺生产格式恢复层 |
| C | Flash / 4096 | 30 | 首次机械验收和 Core 完成；之后另开语义复核 |
| D | Flash / 4096 | 33 | 复核验收器默认 GBK 读取 UTF-8 失败，随后输入余量拒绝 |
| E | Flash / 4096 | 27 | 同一验收器编码错误与余量拒绝，原失败保持 |
| F | Flash / 4096 | 20 | 复核文件已写入，决策额度耗尽 |
| G | Flash / 4096 | 20 | 原文摘录/证据 ID 不匹配，额度耗尽 |
| H | Flash / 4096 | 39 | 文本锚点反复失败，后因输入余量停止 |
| I | Flash / 4096 | 60 | 复核验收通过，合成重复请求债务阻止 Core 完成 |
| J | Flash / 4096 | 3 | 修复后通过验收及持久完成；额外发现一条审阅理由错位 |
| K | Pro / 4096 | 13 | 聚焦该条校对仍发生 6 次输出触顶，无候选修改 |
| L | Pro / 16384 | 3 | 有效响应，但宿主订阅落后触发取消 |
| M | Pro / 16384 | 11 | 小范围修正、重新验证、Core 完成及恢复终态通过 |

最后一阶段 75.839 秒 agent 时间，发生 1 次文件读取范围拒绝和 2 次 JSON 修改拒绝，模型自行纠正。没有手工修改候选或注入临时 APK 事实。`reviewed_claims[4]` 的理由及引用现在对应其播放器库原文。最后成功修改的摘要与实际交付一致。

L 阶段取消后的 checkpoint `resume.autonomous_budget.decisions_used` 为 1，而持久用量和客户端记录有 3 次逻辑决策。审计保留并显式报告这一快照差异，不以 checkpoint 数字覆盖实际花费。该 Task 未被继续或恢复；同 Native 的准入仍依赖 Runtime live budget，跨 Native 自治续行仍不是本次验收范围。其余阶段的 checkpoint 决策计数与逻辑操作核对一致。这项取消快照差异是后续独立免费检查方向。

## 用量、缓存与归因范围

13 阶段合计 **362 次物理转发、364 次逻辑决策、446 条工具结果**，14,597,129 输入、9,528,960 缓存输入、197,212 输出 token，缓存输入比例 **65.28%**。原始阶段规划的 8M 输入/200 请求并非用户硬性上限；在用户直接使用额度的持续授权下，宿主逐阶段显式扩展自身规划至 19M/410，实际总量在该范围内。未把扩展后的额度写成“保持原预算”。

| 模型 | 物理请求 | 输入 token | 缓存输入 token | 输出 token | 统一峰时费率估算 |
|---|---:|---:|---:|---:|---:|
| DeepSeek Flash | 335 | 14,043,060 | 9,519,744 | 162,290 | $1.608861 |
| DeepSeek V4 Pro | 27 | 554,069 | 9,216 | 34,922 | $0.857903 |
| 合计 | 362 | 14,597,129 | 9,528,960 | 197,212 | **$2.466764** |

按 2026-11-07 核对的[供应商公开价格](https://api-docs.deepseek.com/quick_start/pricing/)统一峰时费率换算，未按实际峰谷时段或账户账单结算。全部失败响应照实收费计入，累计 18 次输出触顶没有删除。

362 个最终 HTTP 请求摘要与 relay 全部匹配，物理请求按 operation_id 与 Core 主模型用量聚合核对。供应商账本未决/unknown 为 0，全部 closed/active0；Core 中另有 **3 条 unknown 用量观察**来自 relay 明确未转发的输入余量拒绝，保守记录原样保留，没有退款、清零或重放。两种 unknown 口径分别报告。

当前 ProtocolBeforeContext 布局、预算约束历史和最终 wire 诊断在本任务中实际执行。Flash 相邻 tools 不变请求的缓存比例为 73.26%，变化/首请求为 4.46%；Pro 仅 1.66% 的总体缓存比例与 Flash 差异很大。这是观测关联，任务阶段、输入、tools 和模型均有变化，不能推出工具变化是唯一根因，也不能把 65.28% 命中率当作本轮降本幅度。本轮没有新增缓存布局算法或缓存效果 A/B；可审查的新增成果是分段提示、小范围 JSON 修改、完成故障修复和完整 wire/费用证据。

## 免费验证、可重放交付与限制

Windows **110**、Linux **109** 个不同定向测试通过：Windows 清洁环境真实 Python 导入、输出准备/恢复、42 项自治、最终装箱、格式恢复用量门禁、JSON 数值/版本/原子性/取消、真实 Core 审批、重复拒绝债务及本任务范围拒绝。两平台数量差一来自 Windows 专属导入回归；重复执行同一个测试不重复计数。最新 scope 回归在最终观测宿主修改后重跑。

Windows 对受影响库、JSON 工具测试及两个 Compose 流程做严格 Clippy，通过。实际命令及退出码见 `run_checks.py`、各 `*-checks.json` 和 stdout/stderr；文档、选定源码格式、补丁检查/精确重放、冻结证据及交付包检查见 `validation.json` / `FINAL_REPAIR.json`。选定补丁包含本任务新增测试引用的任务文本，避免只交源码而缺 `include_str!` 资源。

完整读取新增 JSON 工具及测试、修改的生产函数和直接调用方；大型 Runtime/registry 文件为局部阅读，不声称全仓源码审查。已执行定向验证，不声称全仓测试、远端 CI 或 main 已合入。旧 TB212 证据和各历史阶段候选/费用保留；真实请求不是受控因果对照，不能据此承诺任意 APK、任意长输出或跨进程恢复均会正确完成。

本轮交付收口。后续可独立验证取消后的预算快照、长文档语义一致性，以及固定工作量下的缓存/输出分段对照；不由本报告自动新开供应商窗口。
