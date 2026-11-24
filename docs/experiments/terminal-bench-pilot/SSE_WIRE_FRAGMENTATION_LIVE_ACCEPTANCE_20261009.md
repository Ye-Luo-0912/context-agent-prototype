# SSE 碎片接收修复：真实供应商验收与 v2 补齐

用户在初版本地修复后要求“继续”，并明确选择随后跑原题、原裁判的完整自主复测。本段完成真实供应商链路验收，发现并补齐随机 `obfuscation` 填充会阻止初版合并的问题。最新生产 relay SHA 为 `771f0491f100b2e2f9bdf6ae589dca73147102117c32997274f29241cac252ec`，模式为 `bounded_coalesced_responses_v2`。

## 真实请求结果与修正依据

当前 Windows/WSL 对既有 8317 gateway 的 TCP 和 `/v1/models` 只读检查均通过，HTTP 200，`gpt-6-luna` 已列出。先前本地验收时未进行真实推理；本段没有重启 gateway、创建/更换凭据或改模型。

| 独立诊断 | 结果 | 处理 |
| --- | --- | --- |
| 初次纯函数诊断 | 上游 HTTP 400；缺用量 | 上游不支持显式 `background=false`。保留 4,847 input / 4,096 output 预约，零重试、无工具执行 |
| 修正后的新诊断 | HTTP 200 / 完整终态 / marker 一致 / 用量结算 | 省略不支持的参数，默认 false 的纯推理边界仍由 relay 校验。原错误请求未重放或冲销 |
| metadata 观察 | HTTP 200，10 条参数 delta | item/type/output index 相同，`obfuscation` 有 10 个不同值；初版合并数 0 |
| v2 真验收 | HTTP 200，10 条原始 delta 合并成 1 条 | 合并数 9；marker、调用名、终态、用量一致，预约释放，账本有效 |

四条诊断全部为有上限的新纯推理观察，没有执行模型返回的函数，也未使用 benchmark 源码、候选、checkpoint 或裁判反馈。前三次成功诊断各为 388 input / 40 output，累计已知 1,164 input / 120 output / cache 0；用户参考费用 USD 0.0007056，非 Plus invoice。第一次 400 的预约仍为未知，CPAH 内部重试费用统计也不完整。诊断预算与后续完整窗口分开记账，不扩大完整窗的 400/460/16M/3,276,800/8小时限制。

只读解析本地错误记录后确认拒绝字段为 `background`，并保存消息 SHA 和字段/错误类别，未保存或打印凭据、原始请求/响应正文。详见[机器证据](SSE_WIRE_FRAGMENTATION_LIVE_ACCEPTANCE_20261009.json)。

官方 [Responses create 契约](https://developers.openai.com/api/reference/resources/responses/methods/create)说明 `obfuscation` 是添加到 delta 的随机传输填充，默认用于载荷尺寸混淆。本次没有修改上游 `stream_options` 或关闭其默认填充。完整缓冲之后，只在已知字符串 delta 上将该填充从“必须一致”的合并键中排除，并保留最后一个上游原值；其他 metadata、身份、顺序、终态和正文仍按原规则保留。非字符串同名字段与未知 metadata 不获得例外。

## v2 行为验证

初版面对每条不同字符串填充的同类 8 MiB fixture 再现 502，保留[失败日志](../../../target/tb78-sse-wire-repair-20261009/obfuscation-regression-before.log)。v2 的 Windows/Linux 专项回归各 13 / 13，既有 relay 各 34 / 34。新增回归覆盖随机字符串填充、非字符串同名字段和未知 metadata 的区别；单行/事件、有效响应 8 MiB、未完成行硬界、未知预约/终态/账本与时间/token 围栏保持。

实际双平台 HTTP → relay → Native → Core fixture 各收到 10,624,296 字节 wire，交付 99,870 字节，合并减少 32,719 个事件。两平台各执行一次窄路径 WorkspaceWrite，32,672 字节文件逐字节一致，SHA `007f7259aea79aefa4068917b801e8b9cb63b35f06aa8c2a1bfe49d2426a0823`，Native exit0/checkpoint saved，Task 仍为 awaiting_operator_review。详见 [Windows](../../../target/tb78-sse-wire-repair-20261009/native-windows-v2/result.json) / [Linux](../../../target/tb78-sse-wire-repair-20261009/native-linux-v2/result.json)。

真实诊断验证了上游随机填充与 v2 实际合并，并未自然出现 8 MiB 响应；大 wire 行为由双平台 HTTP/Native fixture 证明，不冒充原第160次正文复原、全 CI 或 benchmark 业务通过。

## 新完整窗口

最新冻结身份为 `tb78-autonomous-e2e-sse-buffer-r2-20261009`，详情见 [TB78 完整复测报告](TB78_SSE_BUFFER_AUTONOMOUS_RETEST_20261009.md)。早期 `tb78-autonomous-e2e-sse-buffer-20261009` 只有准备目录，没有 admission、Runtime Task、jobs 或供应商调用；发现填充兼容点后保留原准备记录并重新冻结，未改写或恢复任何已运行身份。

与 TB77 比较，七个冻结 controller 中只有 `credential_relay.py` 改变。514 Cargo/Rust 源内容无漂移，Native 无需重建，沿用同 SHA 的 ELF；原题40文件、裁判、镜像、Core/grants能力范围、OperatorClosureOnly及资源保留规则沿用。原 TB77 及更早最终审计/未知预约不变，初次 400 的新未知也单独保持。
