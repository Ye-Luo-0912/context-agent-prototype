# TB259 上下文、任务记忆和供应商缓存审查

2026-11-16。工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。用户本轮要求更简洁的上下文、长期任务连续性、记忆设计与供应商缓存降本。

## 本轮已落地

| 问题 | 实际修复 | 验证 |
| --- | --- | --- |
| 阶段摘要按最新八条来源选择，连续工具输出可挤掉用户方向和早期约束 | 在同一八条、2,000 字符预算内，方向和语义笔记优先，原始工具及文件观察填剩余空间。选中的来源仍按创建时间渲染。只有完整进入输入的旧摘要才可被替代 | 修复前，12 个原始读取输出使约束完全缺席。修复后的实际 compactor 输入为 1,464 字符，包含原约束和方向，冷恢复后原始约束及来源边可读取 |
| 缓存写入已明确报告为零，缺失空 TTL 分项却导致预算无法结算和后续写入暂停 | 零写入时允许缺失或为零的 TTL 桶。缺失总写入量、冲突桶和非零但不完整的 TTL 报告继续保留未知用量 | 修复前保留了 2,500,000,000 个归一化额外成本单位。修复后仅释放已确认未发生的额外写成本。三轮 Responses HTTP 夹具验证下一请求仍带断点且动态证据完整 |
| 必需正文先复制整组来源形成预览，预览又与最终装包同时驻留 | 两次装包借用同一组来源，foreground 计划完成后立即释放临时预览。预算、缺失报告和消费确认继续使用原实现 | 必需来源类型已去掉 `Clone`，避免调用方重新引入整组正文复制。由既有必需证据、foreground 和装包回归核对输出 |

代码集中在阶段摘要来源选择、必需正文装包和显式缓存用量结算。供应商请求的重试、权限和恢复仍使用各自原有所有者。[阶段摘要](../../crates/context-simple/src/distill.rs) [装包](../../crates/context-simple/src/materializer.rs) [缓存结算](../../crates/agent-contracts/src/model_cache_session.rs)

## 现有系统可复用的基础

- Runtime 保留 TaskAnchor、ExecutionState、完整用户指令、检查点和操作结果。当前文件修订、失败尝试、验证回执及未知效果从这些事实投影到模型。下一步减少重复工作应优先使用这些已有身份来判定证据是否仍适用。[执行事实](../../crates/agent-runtime/src/execution/state.rs) [修订复核](../../crates/agent-runtime/src/execution/freshness.rs)
- Context 已具备任务和会话作用域、语义生命周期、依赖、冷热分层、精确版本正文、按需查找与有界 materialize。终态条目不会因访问热度恢复成当前事实。缺失或未读的冷页会报告覆盖不足。[物化入口](../../crates/context-simple/src/engine.rs) [冷检索](../../crates/context-simple/src/store.rs)
- 请求已有稳定政策、原指令、完整工具协议、Context 工作集和动态状态等层。默认协议位于动态上下文之前，并在完整交换边界分段。按需工具定义、请求预算和不可见正文的回注已有实现。[请求层](../../crates/agent-contracts/src/model.rs) [协议分段](../../crates/agent-runtime/src/budget.rs)
- 供应商侧已有自动前缀和显式断点能力声明、任务与维护路由、请求指纹、读写用量与额外成本账本。冷恢复默认暂停自适应显式写入，因为检查点无法证明之后的每次远程用量。[能力与用量](../../crates/agent-contracts/src/cache_observation.rs) [路由](../../crates/agent-compose/src/cache_routing.rs)

## 记忆设计建议

下一阶段把持久知识的生命周期建在现有 Context 和证据接口上。每条可复用事实先有来源、适用范围和失效条件，再决定是否进入当前请求。Anthropic 的公开实践也强调外部持久笔记、按需检索和定期整理的组合。以下字段与接线是针对本仓库的设计判断。[Context engineering](https://www.anthropic.com/research/effective-context-engineering-for-ai-agents) [Agent memory](https://www.anthropic.com/research/components-of-agent-memory)

| 需要记住的内容 | 现有归属 | 下一步数据与行为 |
| --- | --- | --- |
| 当前目标、约束、已完成工作、未解决错误 | TaskAnchor、ExecutionState、Core 回执 | 恢复先核对原 Task 和操作，再投影一份简短工作状态。已确认结果携带原回执和修订，未知操作显示待对账 |
| 阶段决策、尝试过的方法、失败原因 | Context Summary、Decision、Error 和 DerivedFrom | 为笔记中的事实关联源调用或制品，记录尝试条件。源修订或验证环境改变后改为需要复核。复述同一事实更新引用与观察次数 |
| 跨任务项目知识 | 目前主要是命名会话各自的 Context store | 新增项目级知识目录，按项目及访问范围隔离。由原 Context 接口检索描述符和正文。命名会话通过显式宿主配置引用该目录 |
| 可复用工作步骤 | 当前工具配方、项目指令及已验证结果 | 记录适用条件、参数、预期产物和验证方法。失败时保留失败原因，后续条件变化后再尝试。步骤的执行仍进入 Core 的原权限路径 |

候选记忆的最小字段应包含稳定 ID、类型、项目或任务范围、事实文本、来源引用、依赖修订、观察时间、验证状态、被替代关系和可复核条件。多条来源有冲突时保留冲突关系，并在召回时要求复核。摘要的来源边只能证明曾读取哪些输入，摘要里的每个结论还需要具体证据绑定。

写入与整理的合理触发点是已确认操作结果、一次阶段验证、用户纠正和任务完成。直接复用检查点及已落盘证据，避免每个工具调用后都请求模型重写总摘要。先做确定性的重复合并和旧修订淘汰出工作集，再在有新语义信息时做一次有界摘要。原证据的存储删除仍取决于引用与生命周期。

召回先取当前任务所需的必需证据和未完成事项，再按任务范围、资源修订和相关性取少量记忆描述符。只有实际需要的正文进入工作集。当前会话中已经完整展示的同版本正文继续用现有去重与消费确认。长链读取每个节点、修复后的重新验证和用户明确要求的复查均应保留。

## 缓存与成本方向

保持稳定政策和工具 schema 顺序，追加完整协议，把变化较快的工作状态和召回笔记放在后部。工具发现结果和最新修订会改变实际需求，缓存候选必须在最终装包后重新验证。OpenAI 当前官方接口要求精确前缀匹配，并区分不同模型的自动缓存、显式断点和写入费用。DeepSeek 官方接口自动缓存公共前缀，返回命中与未命中的用量。[OpenAI prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching) [DeepSeek context caching](https://api-docs.deepseek.com/guides/kv_cache/)

本仓库应继续由供应商 adapter 选择已确认支持的控制参数。默认自动缓存和显式付费写入分别接现有能力声明。显式写入预算按实际价格、读写及 TTL 回执结算。原请求存在未知用量时保留占用。冷恢复若要继续显式写缓存，需要扩展原预算的持久请求对账，覆盖所有已发送的 attempt，不能仅依据最后一次摘要或命中重建账本。

总任务成本按主模型未缓存输入、缓存读取、缓存写入、输出、维护压缩以及失败重试合计。以同题同裁判的完成结果为分母，同时观察完成耗时和重复工作的数量。单独提高命中占比可能保留过长且无关的输入。实际用量和最终请求指纹都需要记录，当前修复没有开展付费供应商对照。

## 后续验收顺序

1. 先做结构化任务笔记与证据绑定。用跨文件任务跑过 100–400 次决策、两次冷恢复、一次失败验证和一次源码变化。验收原约束、未完成事项和历史尝试可找回，失效验证会被复核。
2. 再接项目级记忆目录。用两个命名会话在同一项目复用一条知识，同时核对另一项目的隔离。查询被删、过期和冲突来源时报告真实状态。测召回后省下的读取与模型往返，并保留错误召回率。
3. 最后做供应商同题对照。在原预算和同独立裁判下比较缓存、压缩及任务总成本，同时报告未知用量覆盖。按单个通过任务的总费用决定默认策略。

## 审查与验证范围

完整读取了阶段摘要来源选择、协议正文缓存和显式缓存会话规划与结算的生产实现。局部读取了相关回归，以及 Context 物化、冷检索、Runtime 装包与恢复、模型请求布局、供应商适配和路由的直接调用链。跨会话项目记忆和逐事实证据绑定在本报告中是后续设计。

Windows 最终通过 Context 545 项、contracts 291 项、供应商适配 244 项库测试，共 1,080 项，直接集成目标通过 19 项。验证覆盖一万轮任务边界、必需证据预算、重复读取与源码修订、134 次决策的独立长链验收，以及供应商最终请求与缓存用量。三包全目标严格 Clippy、仓库格式及文档检查通过。外部模型请求为零。

Linux 补验通过 Context 547 项、contracts 291 项、供应商适配 244 项库测试，共 1,082 项，同一组直接集成目标通过 19 项，三包全目标严格 Clippy 通过。

```text
cargo test --locked --offline -j 2 --lib -p context-simple -p agent-contracts -p provider-openai
cargo test --locked --offline -j 2 -p agent-runtime --test input_budget_repacking --test long_task_repeat_projection --test context_retained_receipts -p agent-compose --test long_chain_completion --test cache_routing_wire_acceptance --test adaptive_cache_flow
cargo clippy --locked --offline -j 2 -p context-simple -p agent-contracts -p provider-openai --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

本机复现与验证日志位于 `C:\Users\Ye_Luo\.cache\codex-tb259-context`。供应商适配验证使用回环 HTTP 夹具。

首轮 Linux 启动返回 `Wsl/Service/E_UNEXPECTED`，Windows 管理员确认未完成。系统返回取消错误，用户随后说明当时不在屏幕前。该错误不能证明用户主动取消。后续普通权限直接启动原 Ubuntu 成功，`/bin/true` 退出码为 0，完成本轮源码的原生复验。记录见 `wsl-userless-recovery.log`、`linux-libs.log` 和 `linux-integration.log`。
