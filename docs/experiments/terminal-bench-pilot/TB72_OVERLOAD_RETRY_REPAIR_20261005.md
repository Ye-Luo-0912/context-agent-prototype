# TB72 上游过载原因与有界重试修复

2026-10-05，用户明确要求“这种错误可以设置为重试，另外看一下错误原因”。本片查阅已结束窗口和本地网关日志，修复明确过载流错误的分类及重试，完成零供应商验证并更新日常Windows程序。没有恢复旧Task、清除未知预约或新开付费测评。

## 原因定位

本地端口8317的实际进程为EasyCLIProxyAPI的 `cli-proxy-api.exe`。只读其本地日志，发现2026-10-05 **10:40:44 Asia/Shanghai**、网关request id `db84fb66` 对 `codex / gpt-6-luna` 记录上游失败：type=`service_unavailable_error`、code=`server_is_overloaded`，消息表示服务器当前过载、稍后重试。网关内部记502，原下游连接已是HTTP200 SSE，因此relay看到created/in_progress/error后EOF。

原消息SHA256 **`b4ae2cef08093d6dfb2f2f27945cd86da0a9fee6b615a6cfbdd3ea6968560473`** 与TB72第238次receipt完全相同；时间、模型和消息hash吻合，定位为该过载故障。未导出网关原请求/响应正文、认证文件名或凭据。证据只有分类、时间、request id和hash，保存于 `target/tb72-overload-retry-repair-20261005/gateway-cause-evidence.json`。

原完整SSE error frame没有保存，因此不冒称逐字节重放原包。新回归使用已证实的上游code/message构造同类错误，并覆盖code缺失时的精确已知消息；不认识的非空code仍不因笼统“稍后重试”文字放行。

这补充了此前“码/message分类other_or_absent，无法确定”的限制。不是本地400决策/460转发/16M input/8h预算用尽；也不是本次已知认证或余额问题。更底层为何服务器过载，日志不能确定。

[OpenAI官方错误说明](https://developers.openai.com/api/docs/guides/error-codes)将 `service_unavailable_error / server_is_overloaded` 归为暂时过载并建议等待后重试；[Responses事件契约](https://developers.openai.com/api/reference/resources/responses/streaming-events)允许error事件code为null，并区分error、response.failed、response.incomplete和response.completed。官方契约辅助分类，具体本次原因仍以本地证据为准。

## 实际缺口与修改

旧Python relay没有把 `server_is_overloaded` 收入诊断码，消息分类只识别“stream disconnected/closed”固定片段；流错误获准重试也依赖该断流文字。旧Rust Responses解析器同样没有将过载码归为retryable。因此原过载消息被归为other_or_absent，未获得持久重试许可，Native按unknown围栏停止。

`scripts/terminal_bench_pilot/credential_relay.py` 现在把明确服务器过载/内部错误/传输超时/显式rate-limit错误码识别为瞬态流错误；仅对error或response.failed中的明确分类启用原重试路径。缺失code时，只允许精确已知过载消息或原断流分类，任意未知错误、带不认识code的泛化重试文字仍不放行。保留code presence、allowlisted type及message hash作为有界诊断，不记录原错误文字。

认证、权限、参数、上下文长度、模型不存在和quota/spend/usage limit码仍不重试；明确非可重试type不能被过载文字覆盖。response.incomplete输出上限不被变成传输重试。Rust `crates/provider-openai/src/responses.rs` 也补充 `server_is_overloaded / internal_server_error`，与既有可见输出交付后不重放、usage保留及relay授权要求共同生效。

没有新增任意unknown自动重试开关。未来完整测评的 `fixed_policy` 标记 `transient_stream_error_policy=typed_overload_and_transport_v2`；准备新窗口时与source/plan一起冻结。原预算与界限不变：全窗最多8次额外纯推理重试、同body链最多2次，完整缓冲/串行准入、function-only/storefalse/backgroundfalse/无previous_response_id、未交付结果。必须先写failed metadata/retry evidence并fsync、持久terminal ledger成功，才向Native发retry-authorized header。不同body、状态化/托管工具、在飞请求、日志写失败、预算不足或已交付结果均不获许可。

未知input/output预约始终保留，重试成功也不使费用完整；没有清旧账或重放工具效果。Core/RuntimeActor/TaskAnchor/Checkpoint权威未改。

## 验证与程序

先加入两个针对过载的回归，旧Python返回502而非获准503、旧Rustretryable=false，各1项按预期失败。修复后：

| 验证 | 结果 |
| --- | --- |
| Windows Python gate/inference/stream/ledger/HTTP/runner六组 | 64项执行，63通过、1按原配置skip，无失败 |
| Windows provider-openai --lib | 184通过 |
| Linux provider-openai --lib，offline/locked/-j2/debug0/incremental=false | 184通过 |
| Windows/Linux provider-openai all-target严格Clippy | exit0 |
| 实际Windows Native→严格relay→假上游 | 过载后同body重试1次、2次fake请求、exit0/checkpoint保存、供应商0 |
| 格式、git diff和文档检查 | 通过 |

新增门控行为覆盖code缺失的精确过载消息、任意unknown拒绝、认证/额度/参数码不被过载文字改类、chain2上限、完整缓冲中function proposal未交付、不安全请求在上游前400拒绝，以及真实重试前durable evidence/terminal ledger次序。原并发准入、交付后禁止重试、写失败围栏和未知预约预算回归保持通过。

中间验证记录如实保留：最初Python多模块调用因测试文件旧相对import导致1项loader error，改为既有scripts/tests导入入口；新增4个不安全请求子例原本误期待423，但生产实际在准入前400拒绝且upstream0，改为检查更严格的真实边界。没有修改生产以放行这些请求。

实际Native夹具TaskId=`529eb877-9835-4262-a9d4-01a683dfd5e5`，属于新隔离fake任务，绝非原TB72身份。2次请求完全同body，首失败持久记录早于第二次准入，已知用量5 input/2 output，仍保留假上游首条未知10532 input/128 output；ledger_error=null、usage_complete=false、may_resume=false，普通final task_completed=false。没有任何工具调用或原应用probe，隔离源文件hash保持。

日常 `target/debug/agent-tui.exe` 已offline/locked重建，SHA256 **`974c2417ba2400801227e3fbb2209693172bd1cce1c0b4883fc8637a9cbe0e70`**；实际Native夹具使用该程序并确认strict relay banner。默认system仍741bytes，也包含前片的恢复反馈与120秒等待。

原TB72结果/receipt/ledger/host-exit/plan/grants/source-lock hash再次核对无变化，原Linux ELF仍a8a3…；原末次non_retryable_unknown=true与142094/24576预约作为当时真实记录保持。修复是未来窗口/当前程序的能力，不反向重写旧许可或账本。原reward0/13通过5失败不变，tb72监督仍PAUSED。

完整命令、fake Native回执、受限网关证据及source/binary hash在[配套JSON](TB72_OVERLOAD_RETRY_REPAIR_20261005.json)与 `target/tb72-overload-retry-repair-20261005/`。没有新付费验证；重试修复不等于原应用质量问题已解决，未知费用仍不可补齐。
