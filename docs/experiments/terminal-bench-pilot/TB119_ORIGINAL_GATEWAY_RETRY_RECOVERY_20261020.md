# TB119 原中转恢复选择、断流原因边界与重试恢复修复

2026-10-20，用户要求回到仍在运行的原CLIProxyAPI，并查断流原因，必要时增加重试。后续复测选用原`http://127.0.0.1:8317/v1`、native/upstream模型`gpt-6-luna`、Responses/max；仓库默认本来就是该入口，TB118的Magpie是单窗显式选择。本次未改写旧plan/receipt/候选，未重新启动已结束窗口，未启动新的付费实验。源码修复为复测宿主重试策略v6，新增供应商调用0。

## 已查实的原因与仍缺的证据

Windows/WSL直连8317的TCP和GET /v1/models均通过，HTTP200、21模型并包含gpt-6-luna；没有通过10808。两个系统也都能连接Magpie3425。最初Windows端口枚举只显示7890，后用实际socket/HTTP双侧核实8317可用，没有把枚举缺失当端口关闭。

当前原软件为EasyCLIProxyAPI的CLIProxyAPI **8.0.34**（旧TB114调查为8.0.32）；版本变化由现有安装观察得到，本轮未升级/重启。实际管理API GET配置确认global proxy-url仍7890，单个Codex认证active、未观察到独立覆盖；配置文件为新版嵌套schema，初次旧schema字段读取为null，随后按新结构和运行API交叉核对，未以null推断直连。配置/GUI/binary始末SHA一致，管理凭据、OAuth和其他用户正文未输出/复制。模型入口和7890出站是两层，换回原中转没有改变共有的7890路径。

TB118已关联7条Magpie记录进一步只读检查：3个失败回复对应try均完成TLS、已收到HTTP200，随后报`Codex: connection lost mid-reply (unexpected EOF)`；另外2个内部try在获得可用回复前502/EOF。成功try也曾复用连接，失败try并非都发生于旧连接复用，不能认定为单纯的过期连接池问题。失败try的网络metadata主要为connect/tls/send/wait/head计时，没有底层关闭原因。gateway实际失败约87.010/8.663/20.603秒，远小于固定1500秒idle、1800秒total、1860秒Native超时，且relay记录terminal_event而非本地超时，故不是这些本地长超时先到。

能确认的错误链：**中转的上游回复中途结束 → 中转向本地relay给出失败终态 → 本地有限重试失败 → 终止本轮任务**。两种中转都经过7890，使代理/网络成为应进一步隔离的共同层，但尚缺故障时TCPreset/TLSalert/HTTP2关闭及远端诊断，不能定性为代理节点或远端服务的唯一根因。没有新的付费单变量试验。

原CLI配置request-retry=3，但streaming bootstrap-retries=0、Codex stream-bootstrap-buffering=false，普通/请求日志关闭。这个3不保证在SSE已经开始之后能重试：固定8.0.34实现将后续scanner结束发布成流中错误；已有headers/输出不能单靠改该数字回滚。这里是版本源码静态推导，不是声称捕获了旧请求的内部原始调用账本。[原版本流实现](https://raw.githubusercontent.com/router-for-me/CLIProxyAPI/v8.0.34/internal/runtime/executor/codex_executor_stream.go)，[原版本传输](https://raw.githubusercontent.com/router-for-me/CLIProxyAPI/v8.0.34/internal/runtime/executor/helps/utls_client.go)。

## 修复内容

v5每请求重试2（含首次共3次）、连续unknown3，两项会在同一短故障中同时结束任务。单独提高每请求次数仍被unknown3拦住；将总额度放大又会重现TB108的失败放大。本次按用户授权调整为有界v6：

| 策略 | v5 | v6 |
| --- | ---: | ---: |
| 每请求额外重试 / 含首次最大尝试 | 2 / 3 | 5 / 6 |
| 连续unknown上限 | 3 | 6 |
| 断流后宿主指定的等待下限 | 无统一下限，主要依赖Native短退避 | 2、4、8、16、32秒 |
| 等待通用上限 | Native60秒 | 仍60秒 |
| 整窗重试额度 / 转发上限 / 决策 | 60 / 460 / 400 | 60 / 460 / 400 |
| 输入 / 输出 / wall预算 | 16M / 3276800 / 8小时 | 保持 |
| 未知预留 / 下一同规模请求headroom | 保留 / 1 | 保持 |

新参数stream_retry_base_delay_seconds只允许0..60整数、正值要求可信retry gate。允许重试时在原journal/fsync前写retry_after_seconds，再通过Retry-After交给既有Native可取消的等待；不在relay处理线程里长sleep。对已有较长服务器/overload等待取较大值，保持现有60秒接收边界。永久认证/权限/配额错误、未获授权的重放、输出已交付及无预算headroom仍不因此获得许可。默认通用CredentialRelay的v5参数2/3及base0保留，付费复测宿主显式注入v6的5/6/base2。

生产接线集中为runner.run→relay_options→CredentialRelay。原8317入口、不加model前缀和v6限制在同一个生产选项构造器核对，真实Native fixture也直接使用该构造器，仅把上游替换为随机端口的本地模拟服务。旧Magpie可选功能没有被删除；没有修改其他软件的路由、代理或账户。暂时性服务器错误采取有限等待和重试，永久配置错误不靠重复请求解决，这与[OpenAI官方错误处理建议](https://developers.openai.com/api/docs/guides/error-codes)一致；本地具体次数由本仓库预算决定，官方建议不能证明远端错误来源。

只改4Python文件：credential_relay.py、run_autonomous_e2e.py及两份测试；700源中696保持、Rust0。未增加生产提示词、扩大工具/权限或改变Core/Runtime完成权威。旧身份受原hash与policy锁保护，v6只用于之后新准备的窗口。

## 实际验证

先红记录retry-red.log：原实现不支持cooldown参数且仍为2次重试，2个选择测试1failure/1error。新回归覆盖三次失败后第四次恢复、持续六次失败止损、额外重试前保留预算headroom、较长overload等待、60秒上界、永久错误拒绝及原入口/参数的生产接线。既有ledger/retry授权/大SSE/continuation等10模块一起执行：Windows168运行，167通过1跳过；Linux168/168通过。实际命令为本目录validate_python.py，逐项命令、日志SHA及结果单独保存；没有把定向验证当全仓CI。

复用原精确ELF SHA `dddfdce553dcc399745c6b2760f17209848de142afe1e3d472221ed10746302e`，当前Rust/Cargo输入未变。真实Agent二进制接当前relay和本地synthetic provider，未连8317/3425推理、未执行工具：

| 场景 | 真实观察 | 持久状态 |
| --- | --- | --- |
| 前三次失败、第四次成功 | 1模型轮、4模拟转发，间隔约2.035/4.035/8.034秒，Native exit0 | 3笔模拟unknown保留；最终checkpoint校验有效，Task仍active，普通final不当完成 |
| 持续失败 | 1模型轮、6模拟转发，间隔约2.031/4.032/8.028/16.031/32.035秒，最终423/retry_request_limit、Native exit1 | 6笔模拟unknown保留；最终checkpoint有效，Task未完成；没有再开模型轮或执行工具 |
| 等待期间1秒硬超时 | 约1.45秒退出，cancelled ACK，只有首次模拟转发，没有第二次 | 按既有CLI契约无最终checkpoint；回合前checkpoint校验有效，Task未完成 |

最初取消探针错误地要求硬超时也保存最终checkpoint，验证脚本AssertionError退出1，原件完整保留。核对cli.rs的settled_failed_turn条件明确排除timed_out、既有对应测试也要求checkpoint_saved=false；修正的是探针预期，未改生产取消逻辑。随后新目录验证既有取消/回合前快照契约通过。不能把cancelled ACK、回合前快照冒充回合末持久完成。初始探针及修正依据见initial-cancellation-probe-assessment.json。本轮三类Native场景通过，不宣称硬超时最终保存能力已修复。

上述ledger中的unknown全部属于synthetic fixture，不是新供应商费用；真实新增付费调用0。没有新原题reward/18项或重复率成绩，不能从模拟恢复成功推断真实业务完成、网络已根治或供应商降本。原TB118仍reward0、业务及持久Task未完成。

## 保存与范围

所有新证据在experiment-evidence/tb119-original-route-retry-diagnosis-20261020，包括双侧route检查、运行API脱敏metadata、TB118关联network metadata、策略差异、源前后manifest/ZIP/patch、先红与双平台测试日志、Native案例完整ledger/events/checkpoint、取消探针初次失败和最终验收。TB118运行/Windows172份+准备48份、TB11733份冻结证据复核保持。旧TB95/TB97/TB100、TB108/TB111/TB113/TB116/TB118unknown以及.NET意外live真实用量/发票unknown全部保留，未冲销或重放，旧target清理缺口未被冒充恢复。

代码阅读范围为当前宿主policy/构造/调用点、relay准入/失败/账本/receipt、Native重试调度及headless持久化条件的定向读取，另查上游固定版本相关实现；不是完整仓库审查。Python定向回归与本地Native验证供应商0，没有新Rust/.NET全套或全仓CI。最终另运行文档一致性与git diff --check，结果见delivery-checks.json。没有新监督、后继或付费窗口，未重启任何用户软件。
