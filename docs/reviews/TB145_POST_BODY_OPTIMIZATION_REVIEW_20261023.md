# TB145 正文修复后的优化复查

日期：2026-10-23。本轮继续用户选定的优化审查，没有实施新的生产修复。确认一处最终装箱缺失误报、一处 Context 预算利用缺口，并新鲜复现 Windows tree helper 超时；后者底层原因仍未定位。生产源码改动、供应商调用、新 Native 场景均为 0。

开工分支 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，800 项既有共享状态保留。按 TB144 `source-after.json` 逐项复核 719 个源码/配置 SHA，全部一致；其封存清单 223 份文件亦一致。新探针只加在本轮隔离源码副本中，没有运行或改写 TB144 的冻结 helper、捕获或结果，没有暂存、提交、release/tag 或付费后继。

## 1. 优先修复：最终装箱误报必需正文缺失

用户在预算紧张的长回合里，历史文件正文可能已被同版本完整编辑回执覆盖，只剩 Context 描述符。裁掉这个描述符应继续承认请求中实际存在的正文。

当前 [`record_final_pack_drop`](../../crates/agent-runtime/src/actor/model.rs) 的 `still_visible` 只检查剩余 `items` 和 `foreground`（194–240 行），没有取得最终保留协议或实际恢复正文的窗口。这与 [`prompt.rs`](../../crates/agent-runtime/src/prompt.rs) 的完整正文共享规则不一致。

隔离副本中的新不变量探针调用未修改的生产 `PromptAssembler`、可见窗口函数和丢项函数，得到以下事实：

- 同版本、完整文件窗口已经覆盖历史 FileObservation，Context 正文已经省略。
- 删除该 Context 描述符后，最终请求仍保留 **1 份完整正文**。
- 丢项函数却新增 **1 条 required `BudgetExcluded` miss**。

探针因此失败；这是本轮问题复现，**不是修复已通过**。它使用合成 observed facts，没有执行实际 Core 提交或完整 RuntimeActor 预算触发流程。日志：[probe-v3.log](../../experiment-evidence/tb145-post-body-review-20261023/packing/probe-v3.log)，探针：[packing_probe.rs](../../experiment-evidence/tb145-post-body-review-20261023/packing/packing_probe.rs)。

下游生产调用链为静态跟读：1616/1640 行调用丢项函数；1717 行会因 required miss 撤销 settlement 投影；1763 行在尚有准备额度时会因该类 miss 缩尾并重新 materialize；1847/1864 行输出 ContextPrepared/ContextDegraded。尚未在完整 Actor 中实际触发这条链，不能声称已测得额外模型调用或真实任务失败。普通 final、Core 完成权威、授权和未知副作用语义均没有改变。

建议下一切片让缺失判定消费**最终请求中实际存在的正文证明**，同时覆盖保留协议、恢复正文与 Context；缩尾/重装箱后重新判定。必须保留版本、范围、完整性与来源校验，Error/Partial、不同版本、真实丢失仍须报告。验收应补完整 Actor 预算场景，不能仅把局部红探针改绿。

## 2. 随后优化：Context 仍按重复编辑正文原价选材

[`context-simple/src/materializer.rs`](../../crates/context-simple/src/materializer.rs) 的 `packed_item_tokens`（879 行）对可共享的完整编辑回执仍收取原文费用；现有 descriptor 资格来自 `is_file_body_observation`，命名工具来源只识别 `tool:fs.read`（[`index/entity.rs`](../../crates/context-simple/src/index/entity.rs)，161–190 行）。TB144 的精确编辑回执共享发生在后续 Prompt 投影，因此选材预算尚不能利用该项节省。

新公共 API 探针真实执行 `SimpleContextEngine::ingest/materialize` 和 `PromptAssembler`，使用合成原生 observed facts，未手改 engine 状态：

| 度量 | 本地结果 |
| --- | ---: |
| 完整编辑回执的原文预算收费 | 883 个估算 token |
| Context 选材预算 | 983 |
| 实际已选 Context 文本投影 | 66 |
| 独立有用观察的原文费用 | 406 |
| 把独立观察也放入后，两个项的 Context 文本 | 496 |
| 两项对所有消息的边际估算，含相关动态状态 | 560 |
| 当前独立观察是否选中 | 否 |

这确认当前选材会放弃实际上装得下的观察。560 是同一合成请求的消息估算差值，不是供应商 tokenizer、账单或业务质量结果。测试中的手动追加只用于测量容量，不是新生产策略。日志：[context-pricing-final.log](../../experiment-evidence/tb145-post-body-review-20261023/context-pricing-final.log)，源：[tb145_context_pricing.rs](../../experiment-evidence/tb145-post-body-review-20261023/packing/isolated-source/crates/agent-runtime/tests/tb145_context_pricing.rs)。

后续不能只把 `edit.patch` 名称加入 descriptor 白名单：完整文件窗口只证明文件正文，不证明整个编辑回执中的其他信息可丢弃。应沿用受信任的精确回执投影，并把真实请求内成本用于选材或有界补选；保持 ContextEngine 可替换和 Runtime/Core 权威边界。

最终裁剪还有一个较低优先级的估价差异：`largest_final_pack_candidate`（model.rs 96/108 行）仍按原 `item.content` 大小排序。探针中共享编辑回执原价 1328、实际请求边际 59；独立 note 的实际边际 332，当前先裁前者。这里只证明尺寸口径不同；优先去掉冗余历史描述符本身可以合理，尚不能归为质量回归，也不作为独立安全缺陷。

## 3. Windows 清理：超时已复现，修复原因仍需收敛

[`agent-process/src/lifecycle.rs`](../../crates/agent-process/src/lifecycle.rs) 当前保持 2 秒系统 tree helper 界限（324–400 行）。新鲜运行生命周期定向测试为 **9 通过、1 失败**：`windows_cleanup_checks_the_identity_then_confirms_the_owned_process` 得到 `Unconfirmed { reason: "tree helper timed out" }`。

6 个自建样本直接执行当前公共 API，6/6 超时，总耗时 2021–2027ms。另 6 组分段镜像中 4 超时、2 成功：helper 启动 6–9ms，超时等待 2011–2017ms，成功等待 1740/1905ms；owned-root fallback 的已测耗时低于毫秒精度。主要等待发生在 helper 运行阶段。四组含后代的超时样本返回后均观察到 4 个原身份后代仍存活。

当前代码正确保留 `Unconfirmed`，没有把 root fallback 当成整树结束。后续清理只针对 probe 自建且身份匹配的进程，最终实时检查剩余 0。不能把这项运行可靠性问题说成 TB144 引入的回归。

仅补了 4 组 ABBA 环境控制：相同系统路径、参数、cwd 和 2 秒界限，裁减环境等待 1932/1866ms，继承环境 1006/1037ms，均成功。这是受限环境可能影响延迟的线索，样本和控制不足以证明唯一根因。下一独立切片应先收敛最小环境差异与阶段诊断，再按证据修复；当前没有依据直接指定白名单变量、继承全部环境或单纯增大超时。

详细覆盖、实际命令、首次 standalone 链接接线失败及所有样本见 [windows-cleanup/review.md](../../experiment-evidence/tb145-post-body-review-20261023/windows-cleanup/review.md) 和 [timings.tsv](../../experiment-evidence/tb145-post-body-review-20261023/windows-cleanup/timings.tsv)。生产没有修改 deadline、清理围栏或依赖。

## 覆盖、验证与限制

完整文件读取：正文契约 `file_body.rs`、请求内共享 `model_read_projection.rs`、`read_body_projection.rs`、Runtime `output.rs`，以及 Windows `lifecycle.rs`、`supervisor.rs`。Runtime 完整读取的是选定函数：装配、恢复需求/覆盖/来源、精确回执投影、最终装箱候选/丢项、装箱主干、重装配和正文记录。Context 只完整读取选定的计价和资格函数，其他 ingest/选材/相关测试为局部读取；没有完整审查 context-simple 或全仓库。精确范围见 [projection/review.md](../../experiment-evidence/tb145-post-body-review-20261023/projection/review.md) 与 [packing_review.md](../../experiment-evidence/tb145-post-body-review-20261023/packing/packing_review.md)。

| 本轮实际验证 | 结果与口径 |
| --- | --- |
| Windows Contracts：read_body_projection / file_body::tests | 7 + 3 项通过 |
| Windows Runtime 既有装箱/完整正文/Error 定向检查 | 11 个不同用例通过；其中 9 项另复跑一次，不重复累计 |
| 隔离实际源码装箱新探针 | 特征验证 1 通过；正文保留不变量 1 失败，确认上述缺口 |
| Context 公共 API 新探针 | 1 通过，确认计价/投影差异；补强测量后最终日志单列 |
| Windows 进程生命周期定向测试 | 9 通过、1 失败；保留失败原件 |
| Windows 自建进程 | 公共 API 6 组 + 阶段镜像 6 组 + 环境控制 4 组；最终剩余 0 |
| 文档结构/链接与选定 diff 检查 | 最终结果见本轮 `documentation-checks.json` |

隔离装箱探针前两轮因缺少测试导入及修正脚本的 GBK 解码而未成功构建；最终使用原字节替换补齐探针接线，保留各轮日志。这些不是生产缺陷。基线核验助手首轮把旧证据的相对路径误按仓库根解析，修正为原证据目录后全部匹配，不能把首轮路径误报当成封存漂移。

本轮静态与既有回归未发现新悬空引用：重复 call_id 保守处理；先按协议组裁尾，再重建引用；编辑 Context Error/Partial 不共享；prepared 内容只在生产持久提交且无 ack debt 后确认为 observed；最终装箱重算来源和消费窗口。但这不构成所有状态组合的完备证明。

供应商对新条件 schema 的接收、真实模型调用选择/业务质量/费用，以及 GC、压缩、动态工具、未知 effect、取消恢复交错的混合长序列，仍未在本轮重新测量。没有 Linux、全库或全仓 CI；已有定向通过不覆盖新发现的红探针与 Windows 失败。旧付费成绩、unknown 预留和冻结事实保持。

本轮证据目录：[tb145-post-body-review-20261023](../../experiment-evidence/tb145-post-body-review-20261023)。建议先完成第 1 项的有界修复及 Actor 集成验收，再处理第 2 项预算利用；Windows 原因收敛保持独立。这里完成的是审查及免费复现，不是这三个后继修复的交付。
