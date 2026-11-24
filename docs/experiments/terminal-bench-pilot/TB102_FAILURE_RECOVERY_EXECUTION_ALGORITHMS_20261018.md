# TB102 失败恢复闭环与执行算法修复

本次约定的四项实现和本地验收已完成。工作基于共享main工作树（HEAD 50bccd2086bb7a6cce6adb7638635bb74440f027），保留原有未提交改动。供应商调用0、原题执行0、新付费窗0；没有新增生产提示语，没有扩大原进度或证据预算。原TB100业务未完成/原裁判无grade的结论保持。

## 发现与实现

普通native失败的原始观察原先只在最近4行观察中保存，后续诊断会把它挤出；验证源码选择只接受恰好两个来源且按轮切换，使同一个未修失败的材料焦点漂移。现在在既有ExecutionState内增加一份有界RepairFocus，索引现有失败行并以完整native观察digest绑定原件。相同语义操作重复失败保留原witness，失败解除/热表退出则清理引用，溢出债务不被冲销。新用户指令只重置注意力。

Actor须先确认当前TaskAnchor活跃检查并完成原生观察关联，才允许显式切换修复焦点；自造label、无关诊断不会单独切换。一个或两个源码均可进入既有related_sources、ContextHints.foreground_resources和hash复核优先级；没有活跃修复时保留轮转。终审另外确认投影第0行可能是detached历史分支，不能拿其状态判断当前节点；现在一次投影后按活跃节点ID联结，两个新增反例验证已完成节点不会借历史失败抢占pending来源、当前consumer都完整时恢复轮转。移除/重定义检查保留负面历史，但释放该材料优先级。Renderer在原ORIGINAL VALIDATION OUTPUT预算中选择保留见证，按call_id去重；不改最近4行的顺序或latest含义。

失败后的状态路径为：原失败保留→修改使旧验证依据待复核→激活/准备调用仅记实际操作结果→同范围完整复验才按既有规则解除。修改源码、启动成功和无关exit0不能当业务完成。操作事故匹配补上native validation phase/target；相同argv/host语义key但不同对象或阶段的成功不能误解除。另确认process.session曾把recheck_of前驱引用放入有效操作key，导致仅添加复验关联也无法匹配原失败；现在仅在hash副本中排除该字段，完整原生scope和Core参数不变，phase/target/有效环境仍参与身份，旧无recheck的v1材料兼容。业务交付继续要求既有独立、排空、同对象与覆盖/顺序证据；不从工作区hash推断服务已加载版本。

fs.read在当前Core工具面/审批、confined open、完整读取、UTF8和SHA校验后复用精确页渲染。仅缓存当前Run/原生工具实例/工作区内的path+live SHA+有效请求范围，8项/128KiB总量/32KiB单项；不缓存授权、artifact或旧call身份，每次重新盖当前facts。部分页、缺失路径、失效UTF8不复用。metadata明确content_read_performed=true，不能把渲染命中算成减少模型调用或免I/O。

付费runner在CredentialRelay构造前为agent和独立verifier实际预留两个默认bridge子网，通过Harbor公共extra Compose消费external网络。持久create intent、独占claim、ID/ownership/plan/subnet/endpoint核验防竞争和错用；未知create/remove不重放。地址池拒绝则在供应商准入前失败；仅回收本窗确认拥有且完整枚举为空的verifier网络，保留agent环境和旧资源。

核心实现：[repair.rs](../../../crates/agent-runtime/src/execution/repair.rs)、[validation.rs](../../../crates/agent-runtime/src/execution/validation.rs)、[session.rs](../../../crates/tool-runtime/src/tools/session.rs)、[fs.rs](../../../crates/tool-runtime/src/tools/fs.rs)、[network_reservation.py](../../../scripts/terminal_bench_pilot/network_reservation.py)。

## 实际验证

| 平台 | 检查 | passed | failed | ignored |
|---|---|---:|---:|---:|
| Windows | native-libraries | 764 | 0 | 1 |
| Windows | runtime-libraries | 589 | 0 | 1 |
| Windows | runtime-integrations | 990 | 0 | 2 |
| Windows | core-native-cache | 1 | 0 | 0 |
| Windows | conformance | 35 | 0 | 0 |
| Windows | repair-integrations | 4 | 0 | 0 |
| Windows | session-recheck-identity | 1 | 0 | 0 |
| Linux offline | affected-libraries | 1354 | 0 | 2 |
| Linux offline | repair-integrations | 4 | 0 | 0 |
| Linux offline | core-native-cache | 1 | 0 | 0 |
| Linux offline | conformance | 35 | 0 | 0 |
| Linux offline | runtime-libraries-final | 591 | 0 | 1 |
| Linux offline | session-recheck-identity | 1 | 0 | 0 |

表中命令有重复覆盖，不累加为独立测试总数。Runtime --tests包含库与既有集成；另单独执行两个新闭环集成。Windows五包all-targets Clippy -D warnings、workspace all-targets check和fmt通过；Linux五包Clippy通过。Python网络/runner/adapter/host四套，Windows44 passed/9适用性skip，Linux53 passed/0 skip；新网络边界13项两端全过。

新增真实Actor/Core夹具在13次显式工具调用、14次离线决策中验证：A失败后八次诊断仍在实际ModelRequest第一份原始证据和ContextQuery首个foreground保留A；显式执行活跃B后两者切换到B，最终两债保留、Task未完成。Core/native缓存集成验证命中后仍受当前审批拒绝与surface移除约束；同size/mtime但字节变化、range/UTF8/EOF/partial和容量均有反例。

初次编译发现类型/可见性与测试断言问题，已修正。新Actor夹具最初漏转发ToolDispatcher.execution_facts，Core正确拒绝其native facts，导致严格原证据断言失败；补齐与生产Builtin一致的委托后原断言通过。Clippy初次指出nested if，已改为等价的early return。Linux固定镜像缺Clippy组件，随后以只读挂载本机已有同版本Rust 1.97.1工具链、直接调用cargo-clippy，仍保持固定镜像/离线/源码只读，无下载或镜像修改。旧失败日志和最终成功日志全部保留，没有弱化断言或把失败覆盖为成功。

精确命令、日志SHA和全部尝试见[Windows回执](../../../target/tb102-execution-closure-repair-20261018/windows-validation/result.json)、[Linux回执](../../../target/tb102-execution-closure-repair-20261018/linux-validation/result.json)、[网络接线回执](../../../target/tb102-execution-closure-repair-20261018/network-resource-validation/result.json)。Linux使用固定builder镜像、read-only源码挂载、--network none/--pull=never，未执行原题服务或供应商。

## 范围、证据和限制

相对开工686份Rust/Cargo/脚本快照，本次修改14份既有源码/测试并新增7份；其余672份逐SHA保持。4275份TB95/TB96/TB97/TB100冻结捕获、TB100的522源码副本、四窗receipt/ledger、旧22个关键锁、TB100 plan/manifest/ELF和最终报告逐SHA保持。旧unknown预留与.NET意外live实际用量未知缺口保留，不冲销/重放。没有暂存、提交、重启旧窗或创建监督/付费后继。[完整范围与哈希](../../../target/tb102-execution-closure-repair-20261018/integrity.json)。

本轮没有新的原题原裁判成绩、真实模型重复率或供应商费用实验。原TB100仍未完成业务交付，原裁判网络失败导致无grade；本地通过不替代该事实。

保留/选择一份原始失败是有界的注意力索引；不自动执行重试、reload或业务探针。模型继续决定修复动作。

未标注命令的source_versions是命令前最多两份Fresh工作区采样，不是因果依赖证明、服务加载版本或远端对象身份。

Actor回归使用生产task.manage/fs.read和真实Core operation identity；进程receipt与模型离线模拟，RecordingContext返回空正文，因此只证明请求/foreground接线，不证明完整正文驻留或实际迁移。

读取缓存仍执行Core当前授权、路径约束、完整读取和hash；只减少同页扫描/渲染，不减少模型决策计数、供应商转发计数或文件I/O，不宣称真实重复率和账单已下降。

旧checkpoint缺失validation_scope的失败与新的已知scope不会互相解除，包括raw参数相同的情况；这是保守兼容限制，不能猜测历史范围或重放旧窗口。

无recheck的旧session-outcome/v1材料字节兼容；旧版本已持久化的含recheck key不迁移或重写。新的完整同范围复验链采用规范化key，仍要求原生进程自然结束且输出排空。

网络准入测试mock Docker变更/Harbor容器start，Linux运行真实Harbor 0.23.0构造与接线；没有实际创建验证网络，也不保证未来8小时daemon/磁盘健康。

仅执行表内本地检查；不是全工作区测试、远端CI或.NET全量测试。Linux Rust只跑受影响库、新闭环集成、Core读取集成与conformance。
