# TB97 原题原裁判执行算法修复版完整复测

## 托管启动里程碑

当前状态 RUNTIME_STARTED_UNGRADED：Task Scheduler/systemd已接管，真实TaskId `dc24b960-5c1d-4822-a00a-0712dad8a4d3`、RunId `935ef503-1b01-41be-b341-e1b67aa5ee49`、trial `live-database-cutover__7zTagR6`。本次观察已完成9次供应商转发；这是早期进度，不是总次数、原题成绩或重复改善结论。额外控制消息0、应用探针0。522源码/冻结副本与ELF再次核对保持。监督 `tb97` 每15分钟只读跟进，保持无可操作变化时安静；终态审计后删除，不创建后继。

状态：PREPARED_PENDING_MANAGED_HOST_LAUNCH。此准备记录不等于已启动或已有新成绩。

- identity：`tb97-autonomous-e2e-algorithm-closure-20261017`。
- 当前修复版 ELF：`target/tb97-algorithm-closure-retest-20261017/linux-agent-build/agent-tui`，SHA256 `267c0aa854bc525a79028d6432319990556da05590aa2b95169cd68e39da32ff`。
- 冻结522份Rust/Cargo源码，原题40文件、controller7文件、原镜像和裁判保持。
- 相比TB96仅identity、binary_relative、binary_sha256、grant_sha256、grant_expiration_ms五字段变化；其余plan字段及去除有效期后的grants逐项相同。
- 原预算400模型决策、460转发、16,000,000输入、3,276,800输出、8小时agent；独立host原9小时上限保持。
- 原任务镜像ABI检查exit0；镜像锁全部匹配；preflight无blocker；既有CPAH loopback路由TCP可达，准备阶段供应商调用0。

[本地全量测试与修复证据](TB97_FULL_VALIDATION_AND_EXECUTION_REPAIR_20261017.md)：Windows/Linux Rust workspace 3483/3506 passed，各11既有ignored；全workspace Clippy、build、格式和Linux host检查通过。Python两平台三个原套件通过，.NET 138 passed/1付费项skipped。首轮.NET意外live用量/费用unknown单独留证，不重放，不计为零。

本轮仅允许一次托管宿主launch。运行期间只读监督：不导入旧候选/状态/数据库/反馈，不向模型注入反馈，不探测应用，不修改候选、源码、配置、预算或重试策略；不重启、重放或自动追加付费窗口。旧TB95四笔unknown与保留预算及旧冻结证据保持。

终态必须分别审计原裁判、供应商完整账本与unknown、source/hash锁、模型轮次与转发重试、精确参数/排除poll/同版本读取重复，以及OperatorClosureOnly下Runtime持久完成。原题成绩、循环改善与普通final均不能互相替代。最终审计后删除监督，不创建后继。
