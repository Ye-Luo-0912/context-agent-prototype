# TB129：流错误出处、版本与诊断缺口

结论状态：**已确认直接错误产生链条，底层断流触发原因未被历史日志保留**。本轮只读调查，真实模型调用0、未重放旧请求、未修改Agent生产源码/中转配置/账号/代理，未重启应用或新建监督/付费窗。TB127原reward0、Task未完成及28笔unknown保持，不把新元数据当作用量结算或干净因果对照。

## 已确认的失败链条

TB127最后六次网关转发117–122属于同一逻辑请求95、同一请求SHA。仓库relay已收到HTTP200及response.created/in_progress/部分输出事件，最后收到来自8317的合法SSE error，而不是本地先断开。其错误消息SHA `97a222816560ad9ae8ec865fc44320cda0dc3299a28baea08a12dac259fd4198` 精确对应CLIProxyAPI的统一incomplete-stream消息。

只读usage.db的usage_events及原usage_inbox，按原绑定账号指纹（不导出账号值）、gpt-6-luna、窗口起止时间及相同错误SHA关联；这六条均唯一匹配，开始/结束偏差均小于250ms，失败标记true、canceled=false、executor_type=CodexExecutor、endpoint=POST /v1/responses。

| 网关转发号 | 请求开始（北京） | 中转耗时 | 中转内部分类 | caller取消 |
|---:|---|---:|---|---|
| 117 | 15:05:34 | 29.272s | 408 / incomplete stream | false |
| 118 | 15:06:05 | 11.006s | 408 / incomplete stream | false |
| 119 | 15:06:21 | 17.416s | 408 / incomplete stream | false |
| 120 | 15:06:46 | 10.265s | 408 / incomplete stream | false |
| 121 | 15:07:13 | 16.548s | 408 / incomplete stream | false |
| 122 | 15:08:01 | 17.031s | 408 / incomplete stream | false |

408是中转内部归类；对仓库客户端的HTTP响应已开始为200，因此后续错误经SSE发送。它不是“OpenAI真的返回了HTTP408”或“仓库25分钟计时已到”的证明。最后六次中转耗时约10–29秒，远小于本窗1500秒idle与1800秒total，也早于已在后续版本接入的180秒idle。Native没有收到宿主信号/强制停止，失败响应的部分工具调用没有被模型/工具执行。

流程为：仓库Agent → 仓库relay → 8317 CodexExecutor → 代理/上游HTTP流；上游读取未达已识别终态 → 中转生成统一408 → SSE error → 仓库持久化unknown后同body有界重试 → 第六次失败按原上限停止。物理断点究竟在代理、网络、上游或解析层，当前资料不能唯一确定。

## 为什么现有错误无法直接告诉我们代理还是上游

实际EXE内嵌基线提交为 `20c9095cac089c6a8e40554debe4dd8a19d4c14f`。定位到的公开基线源码：

- [codex_executor_stream.go](https://github.com/router-for-me/CLIProxyAPI/blob/20c9095cac089c6a8e40554debe4dd8a19d4c14f/internal/runtime/executor/codex_executor_stream.go)：非bootstrap缓冲分支读取结束后，scanner.Err非空时只交给日志函数；随后与无终态的EOF一起生成统一incomplete错误。下游故而失去原始read error类别。该基线已识别completed/incomplete/done三种终态，不能简单归因于“不支持response.done”。
- [codex_executor_terminal.go](https://github.com/router-for-me/CLIProxyAPI/blob/20c9095cac089c6a8e40554debe4dd8a19d4c14f/internal/runtime/executor/codex_executor_terminal.go)：统一incomplete错误固定赋予StatusRequestTimeout(408)，不是一个计时器的到期记录。
- [logging_helpers.go](https://github.com/router-for-me/CLIProxyAPI/blob/20c9095cac089c6a8e40554debe4dd8a19d4c14f/internal/runtime/executor/helps/logging_helpers.go)：RecordAPIResponseError受requestLogCaptureEnabled约束，request-log关闭就不保留原read error；同时不记录原始上游SSE正文。

本窗request-log=false、logging-to-file=false、bootstrap buffering=false。实际查询的最后六条usage_events/fail及usage_inbox仅保留相同归一化错误，未找到scanner/transport原始cause。没有可匹配时段的持久FlClash流错误日志；没有抓包。因此clean EOF、unexpected EOF/reset/TLS/HTTP2异常、未识别/丢失的终态仍不能被这条统一消息区分。**确认的是诊断信息缺失，不能把它冒充为已证明“中转代码造成断流”或“某个代理节点导致断流”。**

上游也有同类未完成流诊断问题及[仅元数据诊断PR6497](https://github.com/router-for-me/CLIProxyAPI/pull/6497)。本轮查询时PR仍开放；它是诊断方案，不能宣称已发布或已修复本次物理断流。未应用/构建/部署该PR。

## 已排除或不支持的简单解释

- **额度耗尽不受现存响应头支持**：六次失败的上游header显示5小时窗口used=12/12/12/12/13/13%，周窗口均5%，并非100%；没有明确usage_limit_reached/429。额度百分比不是实际发票或失败用量结算。
- **仓库idle/total超时不是这六次的触发点**：均为10–29秒内收到上游error；relay local_error_code为responses_terminal_failed，并非自身deadline。
- **不是仓库响应大小上限触发**：最后一笔仅收到47,889字节，最大单行17,984字节，远低于本窗界限。失败请求body158,795字节；此前304,754字节的请求成功过，所以单纯固定请求字节大小上限不能解释（不据此排除token/历史内容依赖）。
- **不是本机主动取消**：中转canceled=false，原Native退出前无宿主signal/forced_stop；仓库正确把失败部分响应拦在工具执行之前。
- 增加重试次数可以偶尔恢复，但没有改变上游失败条件；本次同body六次尝试（首发加5次重试）都失败，不证明多加几次就能解决。3分钟idle修复缩短长时间无数据等待，不能消除10秒就主动返回的上游error。

## 运行中升级与旧版本文件的纠正

原8.0.34包仍在安装目录，读取其中EXE得到SHA32f0b9c9a4372e63853063b08b4f25a4f41134f514382a44dab15ae1445610ef，与TB127启动锁精确一致。其内嵌Version8.0.34/Commite7d4c731。

现在EXE SHA86dbf8656bf8532dc4bfc33b4475d5a4bbaa78f148d0b66a7a039d65075784ec，内嵌Version8.0.36/Commit20c9095c；管理响应头X-Cpa-Version=8.0.36也一致，安装元数据指向CLIProxyAPI_8.0.36_windows_amd64.zip。旧core-version.txt仍写8.0.34，不能当作实际运行版本。**这是对TB127冻结报告中“版本字符串仍8.0.34”含义的补充纠正，不改写原冻结记录。** 两个二进制的Go均1.26.4且vcs.modified=true；公开提交是构建基线，不能据此证明编译时全部改动都与公开源码相同。两版EXE仅作只读保存，未执行。

升级文件时间北京时间13:40:12.518。早期第7笔在13:40:12.625发生ConnectionResetError，时间非常接近；第10笔13:42:13.432同样ConnectionResetError，随后当前gateway进程13:42:19创建。这支持“更新/重启窗口影响了前两次本机到8317连接”的解释，但缺原进程退出/包级跟踪，不能声称唯一因果。最后六次发生在15:05–15:08，不能全部用13:40–13:42的重启瞬间解释。

## 下一步如何精确定位，不增加付费试验

必要改动位于8317中转的流结束分支：保留受控枚举read_error_class、最后原始上游事件类型/JSON有效性、事件与字节计数、terminal seen/recognized/forwarded标记、idle/total时长、caller取消状态、请求关联hash以及实际EXE/版本/PID。默认不记录prompt、响应正文、peer地址、cookie、Authorization或token。

这样下一次原有自然流量失败即可区分“代理/TLS/HTTP2读取异常”“正常EOF但缺终态”“解析/转发丢失终态”，不需要再启动完整付费基准。当前尚未给正在使用的中转加补丁、改配置或重启；不把全量request-log打开当作安全默认方案。

## 实际调查与验证范围

只读关联最后6条元数据、核账号指纹/模型/起止时间/错误SHA、原台账及响应头，核新旧EXE/buildinfo与安装记录；从公开基线670个Go文件中检索签名并局部读取相关stream/error/logging分支，未全量阅读670文件，未执行Go测试或复现真实断流。全窗宽松时间匹配并非完整内部账本：严格250ms窗口仍有5笔未匹配，不能据此重算供应商实际调用/发票。所有新输出位于experiment-evidence/tb129-stream-error-root-cause-20261021，未导出其他client正文/token/账号凭据。真实模型调用0，旧unknown不冲销/重放。
