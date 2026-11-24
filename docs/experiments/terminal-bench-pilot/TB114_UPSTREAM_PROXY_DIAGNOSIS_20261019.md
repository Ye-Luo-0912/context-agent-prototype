# TB114 上游断流与本机代理链定向诊断

2026-10-19，用户要求继续查“是否代理导致”。本次结论：**10808旧代理配置故障已确认；模型转发器的实际运行配置使用7890。7890路径观察到过TLS提前结束，但没有足够证据把TB111/TB113的模型断流定性为代理节点故障。** 更深外部原因仍未隔离。只读检查与11次不带凭据的公开非推理HTTPS尝试，新增付费推理0、候选/裁判探针0；没有修改源码、共享代理、环境变量、节点或服务。

## 实际配置和历史范围

通过正在运行的CLIProxyAPI管理接口GET读取有效配置，确认global proxy-url=http://127.0.0.1:7890，request-log/debug/logging-to-file均false；单个Codex认证元数据没有独立代理/baseURL覆盖。管理凭据与OAuth内容不输出、不保存，仅保留所需非秘密路由字段与哈希。当前进程环境HTTP_PROXY/HTTPS_PROXY/ALL_PROXY仍指向127.0.0.1:10808；直接检查该端口返回10061 ConnectionRefused，用户也确认它此前影响不少软件。

[固定版本代理优先级源码](https://raw.githubusercontent.com/router-for-me/CLIProxyAPI/v8.0.32/internal/runtime/executor/helps/proxy_helpers.go)选择request override、auth proxy、global proxy；[Codex使用的uTLS客户端](https://raw.githubusercontent.com/router-for-me/CLIProxyAPI/v8.0.32/internal/runtime/executor/helps/utls_client.go)按该结果建dialer。结合有效global7890和无auth覆盖，不能把本次模型问题直接归因于旧10808；但没有故障时packet/实际socket关联，不能从当前配置完全重建历史请求链。读取时cli-proxy-api无活跃7890socket，PID到Clash连接的关联结果为空，未冒充抓到了模型的实际出口。

FlClash/Mihomo管理接口只读确认：当前core v1.19.32，mixed7890、rule模式、TUN关闭、日志error；OpenAI规则走OpenAI selector→主代理selector→Hysteria2叶子节点（UDP/QUIC隧道）。节点标签含住宅/动态，不代表实际链路不稳定，也不证明故障时节点曾变化。用户报告两次测试期间没有主动切换/重启。core/GUI/FlClash配置mtime均早于测试，但mtime同样不等于历史packet证据。节点服务器、账号、订阅和secret均未导出。

## 连接检查与能排除的解释

| 只读/非推理检查 | 结果 | 边界 |
|---|---|---|
| 10808显式代理 | ConnectionRefused10061 | 确实会使依赖此环境变量的程序失败；不证明模型经过它 |
| 7890TCP、8317、9090 | 可连接 | 端口通不代表TLS或SSE完整 |
| Python/httpx/OpenSSL经7890访问ChatGPT robots | 初次SSLEOFError | 普通TLS路径也能提前结束，但不是模型SSE |
| Windows native curl经7890访问同URL | HTTP200/HTTP1.1、4390字节完整 | 不是模型/uTLSChrome同栈证明 |
| native curl经7890访问Cloudflare robots | SSL handshake失败 | 不同host/规则，不能当同节点因果对照 |
| 同一httpx经7890交替HTTP1.1/H2各两次 | 四次均HTTP200/4390字节 | 不支持“HTTP2确定性损坏”；也不能排除间歇问题 |
| 无代理直连公开ChatGPT URL | 6秒ConnectTimeout | 当前直连不构成可用模型对照 |

公开请求没有发送API/OAuth凭据、没有调用模型生成接口，总计11次尝试（部分在连接阶段已失败），原件只保存状态/协议/耗时/错误类，不保存响应正文。HTTP/TLS检查不是模型SSE完整性验证；成功不能反证所有代理问题，失败也不能替代模型requestID对应的底层错误。

Mihomo12秒有界error订阅没有新错误；此时模型请求已结束，无法回看历史，不据此排除代理。实际转发器普通日志接口HTTP400“logging to file disabled”；request-error-log清单10项中，没有落在TB111/TB113故障窗口的文件，未读取无关用户请求正文。选定System TCPIP/Schannel/adapter事件查询未见匹配项，不覆盖所有网络错误。不存在可从这些检查恢复的历史TLS/HTTP2/QUIC关闭原因。

## 新窗提供的补充证据

TB11311条proxy usage与本窗账本按时间/usage匹配，7成功4失败，同auth_index哈希。第7逻辑请求第7笔usage_unknown后，同body第8笔重试成功；第8请求的9/10/11三笔失败。这表明故障至少并非“该body每次都会失败”的简单确定性现象，也没有账号切换证据；仍可来自远端服务、途中代理/网络或协议实现。

[转发器流读取源码](https://raw.githubusercontent.com/router-for-me/CLIProxyAPI/v8.0.32/internal/runtime/executor/codex_executor_stream.go)在scanner结束没有成功终态后用通用incomplete-stream错误发布失败。该request_timeout不代表已经识别到本仓库超时，更不携带TCPreset/TLSalert/H2RST_STREAM/GOAWAY的原始原因。当前无历史上游原流/底层read错误，因此**不能诚实地再缩小到“某个代理节点就是根因”**。

TB113现已终态并完成[独立审计](TB113_TERMINAL_STREAM_RETEST_FINAL_20261019.md)：reward0、18项未进入、空API patch，Task未完成。8轮15工具精确重复0但短窗不能证明改善；11转发含3重试，unknown7/9/10/11保留输入585649/输出98304。本地失败终态立即结束与Runtime保留retry_request_limit已观察到；180运行/宿主+34准备原件冻结，监督和已完成计划任务定义已删除，无付费后继。没有在运行中向候选反馈本次代理发现。

## 尚缺的证据与后续边界

定性需要下一次实际失败时把gateway request关联到有效proxy路由、底层read/cancel原因及节点QUIC/TCP关闭事件，区分cleanEOF、TCPreset、TLSalert、H2RST_STREAM/GOAWAY和scanner bound。应优先采集受限元数据，避免把请求体、OAuth、工具正文写成全局日志。若做节点/协议单变量模型对照，需要新的明确付费授权，保留旧unknown，不能重放TB111/TB113；本轮没有另开或准备自动付费窗。

源码改动0，未运行无关全仓测试。已读数据源为运行管理API、脱敏账号路由元数据、冻结paid账本/轨迹、代理配置、使用库与定向公开版本源码；未获得历史底层流，未做全代理源码审查或供应商内部诊断。证据在experiment-evidence/tb114-upstream-proxy-diagnosis-20261019，配置只存SHA/mtime/必要字段，原配置和凭据没有复制。

## 用户澄清后的API入口分层补充

用户指出10808已不主动使用，仓库Agent使用中转API，本身可能不需要代理。这个判断成立：直达中转API不要求客户端再套代理。检查发现必须区分两套入口：

- eval.env保存的是远端HTTPS baseURL；未导出URL或凭据，也不假设该文件会被所有启动器自动加载。
- TB111/TB113付费harness在run_autonomous_e2e.py:616固定upstream为http://127.0.0.1:8317/v1；Harbor适配器在harbor_agent.py:907把Agent OPENAI_BASE_URL换成本次专用host relay。于是这些付费窗并未按eval.env远端入口发起模型请求。
- 专用relay到8317使用credential_relay.py的_ManagedUpstreamResponse / http.client.HTTPConnection直连本地socket，不读取HTTP_PROXY/HTTPS_PROXY；不能把宿主10808残留当作这一跳的断流原因。
- 本机8317服务的上游出站是另一层。其管理接口显示7890，故本报告的FlClash/Hysteria2调查只适用于该层；不外推为“仓库Agent必须用代理”或“远端中转必然受此节点影响”。

另一个独立事实：OpenAiProvider::new保持reqwest默认自动代理，agent-compose生产构造使用new，所以普通Agent若继承了失效的HTTP_PROXY/HTTPS_PROXY，即使API中转本可直达，也仍可能使用该代理。这里只确认实现的继承行为，未对日常远端中转发送推理，也没有证明它导致了本次已收到HTTP200错误帧的上游故障。若后续明确要求远端中转直连，应在模型传输配置中显式选择直连/继承策略，不靠提示词，也不全局改变工具和其他软件的网络；切换本次付费harness入口属于独立配置变更，不能悄悄替换后冒充与旧窗同配置。

补充证据独立保存在agent-api-proxy-boundary.json，原17项诊断冻结清单和所有付费原件不改写。没有变更模型入口、全局代理或新增付费调用。
