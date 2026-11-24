# TB217：缓存隔离、Chat兼容解析与正式配置

本次用户要求“继续优化，把缓存问题解决掉”。已完成能在客户端确认的解析修复和配置接线；**没有证明长期稳定命中，也没有把缓存问题标成完全解决**。真实读取存在，但正文键和官方新路径均仍有未命中。默认模式保持，新增能力显式选择。

证据目录：[tb217-cache-isolation-20261108](../../experiment-evidence/tb217-cache-isolation-20261108/)。没有提交、暂存、合并或远端CI声明。基于共享脏工作树的逐文件before捕获交付增量，不把相对HEAD的全部差异算成本轮实现。

## 先核对真实故障

只读读取TB216两窗全部ModelRequest捕获及对应的本地Magpie用量，结果见 [请求比较](../../experiment-evidence/tb217-cache-isolation-20261108/frozen-request-comparison.json) 与 [网关对账](../../experiment-evidence/tb217-cache-isolation-20261108/gateway-accounting-comparison.json)。

- `native-routed` 192次、`native-delivery` 128次，都只有一个固定System集合、一个Task键；两窗用同一供应商账户指纹。后者共同消息前缀中位数51968字节，前者18136字节。该值是契约消息字节统计，**不是供应商实际token前缀**；工具schema分别有4/6个版本。
- 网关也记录前窗5712256缓存输入、后窗0；后窗零读取不是仅因仓库遗漏解析缓存字段。网关的 `in` 是未缓存输入，须与 `cache_read` 相加才与Core总输入比较。
- 这些事实排除“每回合System/Task键都变化”作为全部解释。实际供应商渲染、后台路由、驻留和清理不可见，不能据此指定某个服务端根因。

[OpenCode官方文档](https://dev.opencode.ai/docs/console/go)要求稳定会话ID，并列出当前Go Chat端点 `/inference/go/openai/v1/chat/completions`。本机Magpie v0.1.3266预设仍使用 `/zen/go/v1`。完整读取了 `gateway_session.rs` 和Chat请求构造函数；SSE解析、版本化 `openCodeSeed` 及巨大gateway文件的接线分支为局部读取，未作全量源码审查。其 `openCodeSeed` 能从X-Magpie-Session取会话，再向OpenCode发送会话头；这不是对上游缓存驻留的保证。

[DeepSeek官方缓存说明](https://api-docs.deepseek.com/guides/kv_cache/)描述完整前缀单元、重复前缀识别及尽力而为的缓存持久化。这是规则背景，不能直接当作OpenCode路由后端的实测实现。

## 本体改动及生产接线

1. `provider-openai/src/sse.rs`：兼容可选 `choices:null` 和 `delta.tool_calls:null`，按缺失集合处理。其他错误容器/元素类型仍失败，不产生半个工具调用，不杜撰用量。首组第9次真实响应含 `tool_calls:null`，旧解析器在读取后续已保存usage前失败；保留red日志、原SSE及原unknown预约。修复后的内容/缓存用量单测和真实调用均通过。
2. `provider-openai/src/prompt_cache.rs` 与Chat发送现场：显式 `OPENAI_PROMPT_CACHE_MODE=chat_keyed` 才把现有 `ModelRequest.prompt_cache_key` 放进正文；要求固定 `OPENAI_API_PROTOCOL=chat`。默认仍不发，空键不造键。不映射断点、TTL、写入策略，不增加请求，不自行声明缓存上报能力。Compose复用原配置解析、profile banner/digest和运行构造链。
3. `provider-openai/src/gateway_session.rs`：新增显式 `magpie_opencode`，同一既有键同时进入X-Magpie-Session与x-opencode-session。用于Magpie已文档化的原生OpenCode转发接口；沿用ASCII、无首尾空白/控制字符和128字节上限。没有随机重绑会话、创建新Task或自动重试来追命中。
4. 原生 `agent-session` HTTP回归扩展到两种会话模式，各有允许写入/拒绝写入两种情形。验证键等于真实 `PromptCacheRouting.key_for(task, main)`、四个Task隔离、Core可信完成及未授权写入拒绝。新路径默认不发正文键；普通路径测试显式正文键。

RuntimeActor、Core审批/effect/恢复/完成、真实Task预算和旧unknown没有改动。配置方式见 [CONFIGURATION](../CONFIGURATION.md)，没有让模型接管供应商设置或读凭据。

## 有界供应商校准

全部由Rust `cargo test --ignored` 直接调用：原始传输隔离与正式Provider入口分开。没有Python模型控制器、工具派发或Runtime Task；诊断不能算原APK完成。输入为独立随机标识的合成固定前缀，每请求不超过24576字节、最多64输出token、单请求120秒、间隔3秒；每次发送前持久记录预约，失败不自动重放。两个隔离cohort反转两臂顺序；新路径正式补验为单cohort四次，不能外推。

| 阶段 | 已结请求 | 内容正确 | 缓存输入占比（含冷请求） | 结论 |
| --- | ---: | ---: | --- | --- |
| 首组隔离，解析修复前 | 8，另第9次未结 | 8/8 | 头24.61%；头+正文49.13% | 第9次触发真实null解析失败，原预约保留 |
| 修复后隔离 | 16 | 16/16 | 头74.53%；头+正文49.26% | 正文键没有证明命中收益 |
| 正式Provider主入口，每决策新建Provider | 16 | 16/16 | 头74.14%；头+正文49.17% | 实际HTTP摘要16/16符合生产构造 |
| 经Magpie原生转发比较新旧Go端点 | 16 | 16/16 | 旧62.08%；新74.29% | 两个路径可用，样本不足以承诺稳定改善 |
| `magpie_opencode` 正式Provider新路径 | 4 | 4/4 | 24.44% | HTTP摘要4/4符合构造，新路径也会波动 |

正文键对照序列为冷请求、相同请求、修改末尾状态、再次查询；正式主入口最后两次均改变状态，确认模型读到当前状态。所有已结结果都没有工具调用。原始SSE/请求或正式Provider结果、逐次用量、期望与实际内容和wire摘要均留存。没有按“有过一次命中”判定缓存策略成功。

汇总：[live-analysis.json](../../experiment-evidence/tb217-cache-isolation-20261108/live-analysis.json)；可复算命令 `python -X utf8 -B experiment-evidence/tb217-cache-isolation-20261108/analyze_calibrations.py` 只离线读日志，不发送请求。

总计61次客户端推理HTTP请求：**60条已结记录，427016输入/559输出/246272缓存输入**；另1条首组第9次原始预约 **13649输入字节/64输出token** 保持，字节预约不冒称已知token。该次原SSE已保存，网关也有事后回执，但没有回写或释放原诊断账本的预约；没有将它作为额外可用预算。没有独立供应商逐转发账本，Magpie内部重试次数不在该61次计数中。当前无在跑的模型诊断或长Task。

[网关按本次会话精确筛选的回执](../../experiment-evidence/tb217-cache-isolation-20261108/gateway-probe-receipts.json)共61条；仅导出聚合计数和账户指纹，不导出凭据、其他会话正文或完整本机账本。上报缓存比例与真实费用节省不同，本轮不声明账单、延迟或长期质量的因果收益。

## 命令/UI配置的实际结果

使用computer-use查看Magpie本机OpenCode Go预设及未保存副本，端点均是只读文本。关闭草稿，未保存副本、未改全局提供商/账号/路由/隐私设置，也没有应用界面提示的版本更新。

为下一次正式命令准备了独立项目和 [native-go-session-settings.json](../../experiment-evidence/tb217-cache-isolation-20261108/native-go-session-settings.json)：

- 项目 `D:/agent-lab/tb217-cache-apk-20261108/workspace` 只有原APK、4937字节原任务及bootstrap，三份SHA与TB216原输入一致；没有旧分析或候选。
- API基址为Magpie的 `/v1/magpie/native/opencode-go/inference/go/openai/v1`，模型ID为 `deepseek-v4.1-flash`，会话模式 `magpie_opencode`，正文模式保持 `provider_default`。
- 仅本地网关调用者名放在工作区/状态区之外的显式env文件，真正OpenCode凭据仍由Magpie持有。原固定裁判和只读复现程序字节复制保留，默认3次传输恢复及128决策/3600秒设置明确。
- `agent-session --settings=<该文件> --check-settings` 返回解析/验证表有效、Runtime未启动、supplier_calls0。它只证明配置数据解析，正式供应商路径由上面4次Provider调用证明。**本轮没有启动这份128决策APK任务，也没有新增APK成功成绩。**

[prepared-project.json](../../experiment-evidence/tb217-cache-isolation-20261108/prepared-project.json)记录输入及配置摘要。新路径是可选能力；四次正式补验仅24.44%，不升为普遍性能推荐。先前所有Task、候选、已知费用及unknown保持。

## 免费验证与交付

Windows/Linux各294个不同定向检查通过：Provider lib232（3项显式付费探针默认忽略，未计通过）、Compose lib58、既有路由集成3、原生命令双模式/权限回归1。Provider/Compose lib与tests、agent-session及operator_session严格Clippy通过。原生命令回归使用本地脚本化HTTP响应，Core验证真实文件；它与实际供应商校准分别陈述。

主要命令：

```text
cargo test --offline --locked -p provider-openai -p agent-compose --lib
cargo test --offline --locked -p agent-compose --test cache_routing_wire_acceptance
cargo test --offline --locked -p agent-tui --test operator_session direct_chat_data_layout -- --nocapture
cargo clippy --offline --locked -p provider-openai -p agent-compose --lib --tests -- -D warnings
cargo clippy --offline --locked -p agent-tui --bin agent-session --test operator_session -- -D warnings
```

Linux使用既有WSL目标目录 `target/tb202-linux` 运行相同检查。真实校准使用同一Provider单元测试入口，设置明确许可、全新证据目录及每组16/4次上限后执行；默认测试不会联网。初次测试代码的类型错误、重复 `--lib` 参数、旧集成fixture枚举漏分支和配置里误放调用者名导致的解析拒绝均保留原失败日志，已修正并执行对应通过验证。

最终文档结构/链接、格式、定向diff与before增量补丁重放结果在 [source-validation.json](../../experiment-evidence/tb217-cache-isolation-20261108/source-validation.json)，总体封存在 [final-manifest.json](../../experiment-evidence/tb217-cache-isolation-20261108/final-manifest.json)。TB216原manifest SHA仍为 `87597dda9eaebbeae8aef17c428cae57c07ea562d1cd01b2c7808d4839bac261`；本轮不改旧封存。

下一步验收仍是同业务/固定裁判下完整任务质量与实际供应商缓存，不以接口可用、静态前缀或此小样本替代。供应商内部路由与缓存驻留目前不受仓库控制，不能通过本地修改保证100%命中。
