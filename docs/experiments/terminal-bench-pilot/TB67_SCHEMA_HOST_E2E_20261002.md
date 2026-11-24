# TB67 新版 schema 反馈与独立宿主原完整自主测评

2026-10-03收尾，**FAILED_UNKNOWN_NATIVE_RETRY_RACE_REWARD_ZERO，未通过验收**。r2实际自主执行43分00.475秒后，Native因未知用量围栏HTTP423失败并保存checkpoint；原分离裁判运行后记录reward0，fresh MySQL-less启动因MYSQL_HOST缺失失败，详细断言未执行。18次转发17已结算，第17次BrokenPipe/无usage预约保持；首次把同body重发早于持久失败记录的竞态直接留存在账本。用户在上一轮明确说明新ELF/新入口运行原完整题后回复“继续”，本次执行了同原边界的新窗口，不恢复旧TaskId、清账或重放旧unknown。首窗环境失败/0生成的原始记录保持。机器记录见 [TB67_SCHEMA_HOST_E2E_20261002.json](TB67_SCHEMA_HOST_E2E_20261002.json)。

身份为 `tb67-autonomous-e2e-dynamic-400-20261002`，plan SHA-256 `647411d6cf0284124cc2da4ffeb1fd176fcbc6299fb3becfff4b945de258e3e3`。目标仍是原完整 `live-database-cutover`：commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、原40文件和原分离裁判，没有应用probe/人工候选/外部失败回送/最低时长成功循环。TaskId以首个Runtime typed Context/focus/session_end为准，不用Harbor UUID替代。

## 变化及实际接线

新版 ELF 为 `target-debian12-agent-schema-host/x86_64-unknown-linux-gnu/debug/agent-tui`，280,460,432 bytes，SHA-256 `70fc66d93ade7197e6a64fdca7c4d0df7f40878a4fab5797bbadf1e81ed16f12`。在缓存 Rust1.97 Debian12镜像内无网络、Cargo `--locked --offline`独立构建；包含此前完成的编译schema修复结构反馈及原异常checkpoint/可取消等待/有界重试接线。485份Cargo/Rust构建前后摘要一致；没有覆盖冻结的旧retry ELF，旧摘要仍为 `adc4370e419b7afbe4f709acab7a41d824a99b518b4b83dffefa223df461957a`。

`run_autonomous_e2e.py`新增只在fresh prepare选择的 `--binary-relative`，plan锁定路径及摘要，执行拒绝换二进制。启动前审查暴露plan额度标签与硬编码执行额度可不一致，已补 `fixed_policy()`逐项类型/值拒绝，包含protocol、模型、Responses/max及全部执行边界；修改max_attempts/类型/协议或启用旧恢复的反例均在relay创建前拒绝。两层独立宿主及逐请求持久账本沿上一切片接线，不新增Runtime/Core任务权威。

## 冻结边界

| 项目 | 单次上限/规则 |
| --- | --- |
| Native决策 | 400 |
| 本地proxy HTTP转发尝试 | 460，包含合格额外重试；不证明供应商内部总尝试数 |
| input / output | 16,000,000 / 3,276,800，累计已报告用量加未结算预约 |
| 请求output参数 | 16,384；不是供应商绝对生成硬限 |
| 本地单请求已报告output / total | 24,576 / 65,536；越限拒绝后续受理，不能追溯阻止已发生生成 |
| 原Agent时限 | 28,800秒，无最低时长 |
| 宿主外壳 | systemd9小时、Windows33300秒，均无自动重启 |
| 合格纯推理额外重试 | 全窗最多8、同请求最多2；相同body、受信任整流缓冲、store=false/background=false、仅function工具、先fsync失败记录；旧未知预算预约保持 |
| Core授权 | 10条同权限规则，仅新窗9小时到期；工具/恢复记录不授权副作用重放 |
| 费用口径 | 用户给定参考输入$0.40/M、缓存$0.04/M、输出$2.00/M，仅本地参考估计，不是Plus账单/扣额证明 |

真实未知/non_retryable_unknown、记录失败、Core拒绝、恢复围栏、身份漂移或预算停止保持安全围栏；不会清账、重启或自动另开后继窗口。已获准的合格未知纯推理重试仍须留存预约，不能宣称费用完整结算。普通final、宿主exit0与持久任务完成/正式评分分开核对。

## 开窗前验证

- Rust Schema22、Core审批前拒绝1、嵌套/输出边界2、真实Runtime同task修复反馈与GC保留1，共26通过。锁定原task镜像内无网络 `--help` exit0和ELF信息检查通过。[构建回执](../../../target/tb67-build-20261002/build-receipt.json)仅是本地证据，不替代CI/实际模型质量。
- Python autonomous14通过；independent host Windows3通过/2平台跳过、Linux5通过；ledger Windows7通过。Linux autonomous14通过。Host/账本真实强制退出测试沿已保存的前片证据，无原题付费重跑。
- 真实 Harbor0.23.0 JobConfig模式验证通过；新binary/plan/grant/controller/host摘要匹配，原40输入匹配；Docker两个锁定镜像及gateway核对通过。证据位于 `target/tb67-env-20261002/prepared-preflight.json` 与同目录环境报告。
- Windows普通账户/Scheduler可读，本地CLIProxyAPI PID70208可访问；Windows/WSL本地GET模型metadata 200并列出gpt-6-luna，安全读取request-retry数字3。metadata不证明实际生成授权、Plus剩余额度或上游账单，未发额外诊断生成。

读取覆盖：构建所涉Rust schema/Core/Runtime反馈差异与直接回归核对；runner及两个宿主入口完整读取，独立只读审查完整读取四个宿主/relay脚本，adapter直接调用及autonomous测试为局部读取。不宣称全仓源码审查或全workspace CI。当前准备与预检生成调用0；实际启动后由仅只读监督收取原裁判、用量/未知预约、Context与重复执行轨迹、checkpoint及本窗清理。

## 运行与最终证据

首窗于上海22:57:46通过两层宿主启动，Linux host743/runner745。Harbor trial `live-database-cutover__Xk4zE8H`环境setup在22:58:38失败，agent_execution/verifier为空，没有Runtime TaskId或生成请求。Harbor和宿主exit0只表示程序收尾，原reward为None；provider最终receipt干净关闭、账本2条opened/closed、用量/预约0。本窗project容器/网络检查为空；原始plan/receipt/trial结果保持，不重试同一受理身份。

具体链路为原task.toml未声明docker_image，SDK的force_build=false不等于禁止构建；原helper Dockerfile需未缓存的mysql:8.0/postgres:16基础标签，BuildKit向auth.docker.io/token获取元数据时TCP超时。此前主/裁判镜像摘要预检和ELF ABI验证没有驱动正式环境选图，不能把它们说成正式使用了预构建镜像。DNS/代理/TCP具体责任仍未证实。

首窗结束后才修复生产接线，原题/SDK/裁判内容不变：经公开environment.import_path使用薄适配，强校验原agent/tests目录、完整源摘要/typed原环境配置/本地锁定imageID，deep-copy只补docker_image；agent经public extra_docker_compose覆盖image/build/pull_policy，分离裁判保留import_path而不继承agent overlay。缺镜像/错误角色/资源或源漂移拒绝，不修数据、不装候选、不扩大授权。

6个完整RepoDigest均实测本地解析，ConfigID另列；原API/entrypoint/init/customer及seed archive摘要核对，未把压缩archive哈希称作展开seed全字节或签名attestation。overlay差异仅image/build/pull_policy，原命令/env/health/depend/resource/network/volume逐值保持。实际SDK创建5+1服务全部停在created，未运行负载/模型，镜像匹配；精准清理4个新匿名卷/本项目资源，旧卷缺失0。真实SDK selector/构造/预构建生命周期9/9通过（Windows6通过/3跳过），autonomous15通过，证据在target/tb67-env-build-20261002。

随后用新 `tb67-autonomous-e2e-dynamic-400-20261002-r2`准备并受理；仍为同一次质量意图、同原额度，无旧未知/工具副作用重放。r2运行期间不修改源码/计划/grants/预算/原题/裁判/候选，不向agent提供提示或失败反馈。结束后核验真实原reward/断言、全部转发预约、同TaskId/checkpoint及容器网络清理；无grade、环境失败或预算停止不能称正式通过。旧TB64/65/66状态与取证数据保持。

r2于上海23:39:37启动两层宿主、23:39:52正式受理；plan SHA `16be321f009e215f74a916d16113b333a9998bbf61f97c41f40896bb75e66d98`，新grant SHA `71552379399e70e9d74a11e35c2547d8798dcd3523a8991aa4b2404c7e5ab05e`，新ELF摘要保持。Host749/runner751由systemd管理，UID1000/PPID1；Windows计划任务 `ContextAgent-E2E-b8ad08a4b9c07f033ca305bf`独立持有WSL。首次typed Runtime TaskId为 `cb8d97b5-3f5a-418b-abd3-f81a49dcd033`，Harbor trial `live-database-cutover__qYG38vz`仅为外层试验名。首个模型23:40:22启动。

23:42附近只读快照8次转发/7结算/1在飞，已知input65,997/output2,771、预约63,543/24,576，budget_unknown=false/ledger失败false。19工具尝试、一次process_exit、一次同参读取重复，无写尝试、无Core拒绝；Context resident34,767bytes、必需身份未漂移。不是失败归因或质量结论，in-flight预约不被当作真实unknown。agent自行继续处理观察，旁观没有注入指导/应用probe。后续数字以机器记录及正式终态为准。

原10分钟监督已更新为本r2并验证ACTIVE，仅有意义变化通知；r1及所有旧窗不重放，运行源码/预算/输入冻结。所有正式结果、原断言/score、最终结算/未知预约、同TaskId/checkpoint与本窗清理尚待收取。

## R2最终收尾与真实问题

下方替代上述运行中状态。上海10月3日00:23:23 Native自然结束，同TaskId `cb8d97b5-3f5a-418b-abd3-f81a49dcd033`，exit1/provider_transport/非retryable HTTP423，task仍active、awaiting_operator_review、task_completed=false、checkpoint_saved=true。Harbor agent execution43分00.991秒、typed Native跨度43分00.475秒；Harbor/宿主exit0是正常收尾，不代表agent成功。00:26:01宿主结束，所有在飞请求已自然返回，没有由监督中断请求。

最终18次本地HTTP转发、17条有usage结算：input281,262（cached26,112）、output41,825。第17条未知用量仍预约input94,353/output24,576；active_calls0、relay_closed=true、budget_unknown/non_retryable_unknown=true，budget_exceeded=false，账本写入失败false。38条账本摘要链合法，opened/closed及每次admission/finished都留存；恢复只读导出usage_complete=false/may_resume=false，不授权恢复或供应商账单结算。合格重试journal为空、relay额外合格重试计数0，Native却有一次Transport重试/Recovered。

竞态直接证据：同request_sha256 `d108c9af4495a329f5fccb924b5c82451e699de876a05d5cee63a25490139481`，ledger序34记录第17条受理1790957092369，序35记录第18条受理1790957752706，序36才记录第17条finished/usage_unknown1790957763099。第二次受理早于首次持久失败记录10.393秒；两次受理相隔660.337秒。两条retry_of_unknown_stream/408均false，第二条被当普通新请求，绕过合格重试资格、先记录规则与8次计数。第17条最后为HTTP200/BrokenPipeError，缺completed/usage；第18条自然成功结算input26,275/output7,547，之后下一次模型请求被relay以423拒绝。没有Supervisor重发请求或已观察到的工具效果重放。

源码支持的链路：Native配置reqwest总deadline660秒，同时有stream idle timer；relay `urllib.open(timeout=600)`是socket空闲等待而非全请求时限，持续字节会令其超过600秒。Native buffer/RETRY_REQUIRE_USAGE=0的transport retry不等待relay资格记录；relay准入没有检查已有同body在飞，因此先接收第18条，之后对第17条写入断开客户端才遇到BrokenPipe并冻结。Native660超时触发断开的归因有时序/源码强支持，但原incident没有保存原超时原因文本，不能唯一确定total/idle/其他断开分支；账本竞态本身已直接证明。根因不是本窗Context压缩或宿主丢失，不能用增加重试次数解决。

原collect实际执行，agent.patch为0 bytes；pg.dump1275 bytes、redis.rdb172 bytes、results.json325 bytes留存。本地原分离裁判00:23:56–00:25:48运行，stdout明确empty agent patch、原api/config.py读取MYSQL_HOST发生KeyError、90秒fresh启动health超时，reward.txt为0。CTRF不存在，不能伪造0/18或把上一窗17/18拿来使用；NonZeroAgentExitCodeError和实际fresh启动失败分别记录。没有人工改题或给agent回送裁判结果。

18个model_started/model_used事件包括失败调用，不等于18个有完整供应商用量的决策。38工具尝试为fs.list4/fs.read9/capability.manage1/process.run24，3次process_exit的summary摘要均不同；仅1次同参重复，不能据此推断明显无效循环。explicit fs.write/edit.patch尝试0不证明process.run未写其他文件，但原API patch确实为空。Context peak resident54,461bytes/peak reported model input26,275，GC/外置/模型压缩0、无身份漂移或recovery事件，不能因GC0调算法或把停点归因遗忘。新schema反馈没有在这次轨迹中得到真实格式错误修复收益证明；此前26项为离线回归。

三份checkpoint封套/version4/长度/payload摘要及TaskId全部核验；最后 `checkpoint-1790958203190-5ad3b24d-ae18-44fd-94bf-16739252711f.json` payload122,479bytes，SHA `78a598d5f93618c818ec8e02be55e8f2ceecc2ecaa7e3cf6ea29e648e0f2ea58`。unresolved ack debts0、terminal_commit=false；Core WAL118帧与prefix state digest匹配，38最新operation全部terminal/completed_value；process WAL48帧、24spawned/24exited无缺exit记录。这只证明保存的结构/记录终态，不证明具体子进程修改内容或费用完整，不是恢复授权。

plan/ELF/7controller/原40文件/grant/overlay摘要全部匹配，运行中未改代码/预算/原题/候选。精确agent项目容器/网络已由Harbor清理，实际project标签未见该trial残余；SDK日志不提供完整verifier项目身份，不能从UUID猜测。现11个卷均早于r2创建，但时间不是归属证明；旧TB66三取证卷及旧brhdwre五个容器/网络保持，无人工删除卷。本次Windows任务在Ready/exit0后删除定义，systemd瞬态unit已退出且无重启。

最终报告后停止本次定时监督，不自动新付费窗口或重放未知。下一实施优先级为零供应商门控回归：持续SSE超过Native截止、同body在飞时第二受理、取消/失败落盘后再资格许可、只计一次副作用和保留未知预约；再校准total/idle deadline及可观测错误。此处只是明确后续方向，没有在本心跳修改生产程序，也没有把本地回归/缓存接线当长期自主质量验收。
