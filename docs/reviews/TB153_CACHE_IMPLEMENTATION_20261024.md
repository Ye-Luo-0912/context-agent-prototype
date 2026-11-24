# TB153：缓存架构生产接线与有界验收

日期：2026-10-24，任务在 2026-10-23 开始，证据目录沿用开始日期。用户要求按 [TB152 方案](TB152_CACHE_ARCHITECTURE_20261023.md)落地。

**生产接线、免费行为验收完成；新模式在当前本地中转链路上的实际任务和降费验收未完成。** 新布局和自适应缓存均为显式 opt-in，现有默认保持 `CurrentStateLast` / `ProviderDefault`。有界真实对照中，默认臂通过；新模式首请求返回上游 HTTP 400，无 usage，中转账本保留 unknown 后终止窗口。没有把失败后的少输入记成节省，也没有修改或重跑旧任务。

工作树为共享脏树 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。相对开工时 731 文件基线：19 个已有源码/测试文件修改、5 个新增、712 个保持，总计 736。最终交付源清单 SHA-256：`1322ca562ecfeeeb148d860d3c02714da733593c79ebc0596efb4c0570e9a96e`。首阶段完整检查及付费窗口对应 `d27e1498203aad6df1964ec68ceb8b883fd9c4b8f11b8642e26750e2fffb52d9`；后续仅补两个 Provider 文件的来源隔离，原件和二进制均保留。这是本地未提交实现，未声称 main 远端已包含或远端 CI 已运行。

## 1. 实际接入的行为

| 环节 | 生产位置 | 行为 |
|---|---|---|
| 类型化布局与逻辑证明 | `agent-contracts/src/model.rs`、`model_cache.rs` | `ProtocolBeforeContext` 将真实保留协议放在动态 Context 前，checkpoint note 保持角色/文字并移至动态观察区；最终公共证明绑定角色、tools、完整工具组、call ID 与 opaque state |
| 有界规划和成本控制 | `agent-contracts/src/model_cache_session.rs` | 最多三断点：静态、最长匹配旧终点、新稳定终点；8 个锚点、每类 32 次结构观察、8 次成本窗口；两次有额度的自然请求 bootstrap，之后 Wilson 下界/收益门控制增长 |
| 最终渲染绑定 | `provider-openai/src/adaptive_cache.rs` | 在 codec、response-state 展开、tools、reasoning、tier 应用后计算前缀；统一受支持文本 block 的形状，映射真实 wire item 终点；新模式忽略裸旧断点，只接受有效类型化证明 |
| 重试与 direct 调用 | `ModelTransport::prepare_request`、`provider-openai/src/retry.rs`、`agent-compose/src/model_request_log.rs` | 默认 hook 无操作；真实 provider、日志包装与重试包装接通；在重试外准备不可变 payload，含格式恢复在内的最大尝试数先参与预留；每次实际尝试分别收集计量，逻辑终态只结算一次 |
| Task 与 checkpoint | `agent-runtime/src/task.rs`、`checkpoint.rs`、`actor/model.rs` | 缓存 session 属于现有 Task，无 provider 全局 Task map；持久化只保存有界成本账目，不保存 prompt/锚点/KV；冷恢复保留已用/未知预留，并暂停可选写入 |
| 计量 | `ModelUsage`、`provider-openai/src/responses.rs` / `diagnostics.rs` | 额外保留 per-TTL 写量、冲突标记；TTL 明细使用可选 Box，避免膨胀通用 usage/error envelope；缺失、冲突、超界不训练收益模型 |
| 生产配置 | `agent-compose/src/lib.rs`、[配置参考](../CONFIGURATION.md) | `AGENT_PROMPT_LAYOUT` 独立选择布局；`OPENAI_ADAPTIVE_CACHE_CONFIG` 严格解析并加入 serving digest；routing capability 独立配置，未知端点默认不发送新扩展 |

关键边界：

- 近期 live continuation 之前是新增长的保守稳定边界；它的原始有效状态仍照常发送。完整工具组和唯一 call ID 再验证，tail/GC/schema/profile 变化正常失效。
- 显式旧断点也可能在 miss 时收费。每请求按已配置 input ceiling 与全部允许尝试预留最坏额外写价；这是配置的服务上界，不是字节估算或本客户端施加的供应商硬限制。
- 三次已确认有写无读，或完整成本窗口超过无缓存等价输入的 102%，暂停后续可选写入；已带写入标记但计量不完整/冲突时同样暂停。正常任务输入仍发送，缺失计量不变成零费用。
- 实际 attempt 缺反馈、取消或 future 被丢弃时，未知预留保留。一次逻辑请求内部不移动断点；副作用、授权、任务完成与恢复仍由原 Runtime/Core 流程决定。
- 只在真实协议槽位移除重放内容携带的 cache control，再由本次规划器添加；用户文字、工具参数/schema 中同名数据不作字符串清理。
- 首版只发 30m；读取并保留 12h 计量用于检测不一致，不开启 12h / 混合 TTL。一次性维护调用和缺少 Task/session/有效协议证明的请求发送确认 profile 的零断点形状。

算法控制的是有用前缀的复用建议，不改变 Context 排名、必要证据、输入预算、工具可用性或 GC。没有加入答案缓存、历史工具执行结果的自动重放，或单独的任务调度权威。

## 2. 免费验证

两阶段分别绑定完整 736 文件源清单，记录每条真实命令、退出码与日志。Linux 使用既有固定 Docker 镜像、`--network none`、只读源码挂载；Windows 直接使用仓库 Rust 工具链。下表列出各模块最近一次结果，阶段覆盖在表后说明。

| 检查 | Windows | Linux |
|---|---:|---:|
| Contracts 库 | 249 passed | 249 passed |
| Provider 库 | 211 passed | 211 passed |
| Runtime 库 | 657 passed / 1 既有忽略 | 659 passed / 1 既有忽略 |
| Compose 库 | 57 passed | 57 passed |
| 相关 Compose 集成 | 17 passed / 5 付费 opt-in 忽略 | 17 passed / 5 付费 opt-in 忽略 |
| 相关 Runtime 集成 | 190 passed / 1 既有忽略 | 190 passed / 1 既有忽略 |
| Conformance（含其各测试目标） | 35 passed | 35 passed |

首阶段完整运行上表各项，Provider 当时为 210。最后两个 Provider 文件的隔离修复后，双平台重新运行 Provider 全库 211 和 Compose 集成 17；Windows 再通过全工作区 `cargo check --offline --locked --workspace --all-targets`、`cargo fmt --all -- --check`，以及 Contracts/Provider/Runtime/Compose 四包全目标 `cargo clippy ... -- -D warnings`。其余库、Runtime 集成和 Conformance 结果属于首阶段，未用最终源码标签覆盖旧记录，也未声称全工作区测试/远端 CI。源码未改 Context 引擎实现，本轮未重新运行 Context 全库测试。

行为覆盖包括：旧终点保留、动态后缀变化、角色/schema/reasoning/profile 隔离、非法/过期公共证明、完整组/opaque 边界、写入预算、未知/冲突 TTL、失效止损、冷恢复不补额度、重试同一 HTTP body、取消丢弃后的未知保留，以及 80 轮混合的窗口/profile/恢复序列。

新增 `agent-compose/tests/adaptive_cache_flow.rs` 经过真实 Compose → Runtime → 工具派发 → 重试包装 → Responses HTTP 路径，执行 9 个模型请求与 8 个真实文件读取。捕获完整正文与 continuation 淘汰，检查最末请求的稳定断点增长，并核对 Task checkpoint 成本账目。模型端是本地固定响应 fixture，计量为合成值；这不是实际模型质量或供应商命中率。

Linux 原日志有 stdout/stderr 文件写入交错，三个小测试目标的结果行被覆盖。保留原日志与退出码后，只重新采集缺失的 `cache_routing_wire_acceptance`、`cancel_late_result_usage`、`final_pack_body_coverage`，分别 3/2/3 通过；stdout/stderr 分开保存。重采不重复加到表中总数。

记录：[首阶段 Windows](../../experiment-evidence/tb153-cache-production-20261023/validation-windows.json)、[首阶段 Linux](../../experiment-evidence/tb153-cache-production-20261023/validation-linux.json)、[Linux 补充采集](../../experiment-evidence/tb153-cache-production-20261023/recaptured-linux-validation.json)、[交付阶段 Windows](../../experiment-evidence/tb153-cache-production-20261023/delivery-validation-windows.json)、[交付阶段 Linux](../../experiment-evidence/tb153-cache-production-20261023/delivery-recheck-validation-linux.json)。

最终 Linux Native 已重建并单独保存，二进制 SHA-256 `5f6339ce3d54dc403fd369cd1149b95871b5e0c8d521e790fa0de15866d9d1f6`；见 [交付构建记录](../../experiment-evidence/tb153-cache-production-20261023/linux-agent-delivery/build-receipt.json)。

## 3. 旧测试漂移与收口

既有 `kv_production_sequence` 在两端都因 `file updated: evidence.txt` 断言失败。用开工时精确 731 源码的只读覆盖挂载复现了相同失败，生产修复前本就存在；没有回滚共享工作树。

当前原生 fs.write 回执的路径按 JSON 字符串引用，旧断言检查的是未转义的全请求子串。本轮将两处断言改为：定位对应 `function_call_output` 和精确 call ID，检查 JSON 引用路径与 revision；已有磁盘字节检查完整保留。修后该组 6 项双平台通过。未改工具输出或冻结实验数据。

前期编译的显式 DTO 夹具补字段、Clippy 发现的 usage envelope 体积和借用/样式问题均已收口；阶段失败日志保留，最终结果以上节 frozen-source 验证为准。

最后审查另确认：调用方把已准备的请求交给未启用 adaptive 的另一个 Provider 时，旧准备体会被沿用。现已在该入口清除准备结果、结束旧建议的成本记录，并按当前 messages/model/settings 渲染。旧生产文件挂载加新回归得到 1 项预期失败，修后双平台 Provider 211 通过。该缺陷与本窗上游 400 没有已证实联系。

Linux 红基线与首次绿检共用 Cargo target，覆盖挂载后 Cargo 未重新编译 Provider，首次绿检仍执行旧产物并失败。保留该记录后，只刷新当前源文件 mtime（SHA 不变）触发实际重编译；重新采集 Provider 211、Compose 集成 17 并重建交付 Native。没有清理共享工作树或覆盖原付费二进制。

## 4. 有界真实窗口：默认通过，新模式尚未通过

identity：`tb153-cache-production-bounded-20261024`。两种模式使用同一份新二进制，SHA-256 `d59043446e7935681664901501fdcb97525707069f6f354472eee6c91c0f5cfc`，没有把旧源码差异混入缓存比较。

本节结果仅对应首阶段 `d27e...` 源码和上述二进制。最终交付的来源隔离修复只有免费验证，未追加付费；两个旧源文件的精确快照保存在 `before-profile-isolation`，可重建本窗源码身份。

沿用用户授权的本地中转站 `http://127.0.0.1:8317/v1`、`gpt-6.1-sol`、`high`、`priority`；预声明 ABBA 四个 fresh Task。每任务最多 12 决策，整窗最多 56 转发 / 1,000,000 输入 / 262,144 输出；中转单请求重试 10、全局 20，unknown 和原历史预留不释放。无预热调用、候选热修改、人工补产物或新付费后继。

任务是独立的清单审计与四份配置的逐字节更新，带 120 个区域收据和原生文件工具。相同 seed 的输入、提示、工具需求、权限与独立 oracle 一致。默认臂使用 `CurrentStateLast + ProviderDefault`；实验臂使用 `ProtocolBeforeContext + explicit/30m + adaptive`。因此本来也是布局与缓存策略的组合对照，不是纯 KV 因果实验。试验价目是官方倍率情景，未当成本地中转账单证明。

| 臂 | 实际启动/转发 | Native / 业务结果 | 计量 |
|---|---|---|---|
| baseline-a | 已启动，8 转发 | exit 0；全部业务/身份/字节检查通过；10 工具调用，无精确重复 | 输入 59,388，输出 873，reported cached 2,304 |
| fixed-a | 已启动，1 转发 | exit 1；首请求上游 HTTP 400，无模型完成/工具执行，业务未完成 | usage unknown；输入预留 16,032、输出预留 24,576 保留 |
| fixed-b | 未启动 | 原始 workspace 保持 | 无调用 |
| baseline-b | 未启动 | 原始 workspace 保持 | 无调用 |

实验臂真实日志含 `protocol_before_context`；最终转发有两个正式内容 block 断点及 `prompt_cache_options={mode:explicit,ttl:30m}`。捕获的 wire SHA 与 admitted ledger 一一一致。

失败界限为上游 HTTP 400，经冻结中转器变成不可重试的未知用量错误；Native 看到 HTTP 502。该中转器没有保存参数级 400 错误正文，诊断只足以确认这次完整请求未被成功处理，**不足以断言具体哪个缓存参数、文本形状或布局不受支持**。不能把调高重试次数用于重放这种未知、非重试授权失败。

新路径的机制证据：失败后 Task checkpoint 内 `bootstrap_requests=1`、`suspended=true`，额外写价预留 `540672000000` microunits 保留。它是按配置上界和整个重试额度计算的保守预留，不是已收费金额。checkpoint envelope 长度与 checksum 校验通过。旧默认臂没有新增缓存账目。

终态：9 总转发、0 重试、1 新增 unknown；已报告输入 59,388 / 输出 873 / cached 2,304。中转已关闭、活动调用 0，closed ledger 已记录；两 Native 进程已退出、事件 drain 完整、checkpoint 已保存。`runtime_actor_closed=false` 保留其原始值，不冒称收到 actor 自然关闭见证；普通 final 也未被改成持久 Task 完成。

默认臂未提供完整 per-TTL 写价明细。实验臂没有可比较的完成输出。实际缓存命中改善、重复下降、长程模型质量和账单降费均未证明。

记录：[冻结计划](../../experiment-evidence/tb153-cache-production-20261023/paid-live/plan.json)、[Native 窗口终态](../../experiment-evidence/tb153-cache-production-20261023/paid-live/run-result.json)、[供应商账本终态](../../experiment-evidence/tb153-cache-production-20261023/paid-live/provider-receipt.json)、[独立审计](../../experiment-evidence/tb153-cache-production-20261023/paid-audit.json)。

## 5. 使用与剩余验收

新布局可以独立配置，显式缓存需要另行确认端点能力与完整计量。具体字段和单位在 [配置参考](../CONFIGURATION.md)。默认配置保持原路径，真实默认任务已通过。当前中转链路尚不能视为这套显式配置的已验证 profile，也没有把新的布局或缓存策略设为产品默认。

下一验收重点是获取不泄露密钥的参数级错误事实，确认当前服务接受哪些形状及计量字段，再分别验证协议前置布局的实际任务质量与缓存策略的净成本。需要保留本窗失败、unknown 与未启动臂，不能改写冻结计划或据本轮失败自动追加付费窗口。

本轮新模块与修改逻辑已审查，大型 Runtime/Provider 文件按相关函数、直接调用方和测试局部读取；未声称全仓源码完整审查。RuntimeActor 的编排、Core 的权限/effect/恢复、ContextEngine 可替换性与已有未知副作用边界保持。源码、文档快照和旧 TB150/TB151/TB152 封存的最终核对见本轮 `FINAL_AUDIT.json`。
