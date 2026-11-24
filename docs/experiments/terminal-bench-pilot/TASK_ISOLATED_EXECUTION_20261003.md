# 运行任务隔离与执行优化回执

用户明确选择“全部优化”，并确认工作区隔离指每个运行 Task 的文件、状态和受管进程资源隔离。本片基于[读取/Context/执行审查](READ_CONTEXT_EXECUTION_AUDIT_20261003.md)实施生产接线和零供应商回归；不是重跑原 benchmark、人工修题、恢复旧未知效果或调整原冻结预算。分支 main，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，之前共享工作树改动保留，无暂存/提交。

## 400次是否完成与停滞原因

TB68 原 reward0，受损CTRF能辨认17/18与Stage A失败，详细断言值不能完整验证。400次决策中最后一轮为 `decision_budget_finalization` 的预留报告轮；不是成功后循环，也不是自然收敛完成。普通final/task待operator与正式验收分开，原最终checkpoint/WAL的SDK scrub损坏保持。

受限数值派生重新对原events SHA `a75dbf25d6b3ce402a4a3d661b254bc757018ab9332427d2826e42eb6287d70a`核验：400决策、1164实际工具启动，fs.read459、process.run507；fs.read416成功/43失败/138参数复发，Git status18/diff8均失败，成功产物写入21。真实运行期已证api/db.py1..155、api/main.py1..75等同参数/版本/正文复发。最多212动作没有可证明交付推进，但不能把所有只读动作都称无价值。

更具体的机制是：连续重复签名会被实际新知识重置，穿插读取使同一失败检查的反复尝试不再显眼；交付债本身仍正确存在，但泛化提示只给“改变策略”，没有突出尚未解除的同一检查与前置条件。非仓库错误被归成普通InvalidRequest，参数变化无法修复仓库条件。Context旧路径级重读标签又混入同版本新范围探索，不能用于把重复统一归因GC。原长单turn末模型前resident约2.86MB，主要是选择预算压力，未有GC删正文的实证。

`target/task-optimization-20261003/trajectory-causes.json`进一步保留旧motive标签：body-visible-current142、checked-fresh115、protocol-checkpoint-body-missing77、needs-revalidation72、descriptor-only3、first21。这些旧标签来自原有路径级算法，包含可能不完整的来源；77不能当作77份正文确实遗失，也不能用142当作142次同范围浪费。

本片对上述可证明的机制进行修复；没有依据把原Stage A业务失败都归结为同一个框架缺陷，也不由离线脚本回归宣称新的真实模型已完成任务。

## 已实现的生产切片

### 读取分页

[fs.read](../../../crates/tool-runtime/src/tools/fs.rs)默认200行、允许请求跨度800行、实际单页最多400行，最终16,000字符上限保持。近预算单行把行号前缀纳入可交付性判定；能装入最终EOF envelope的15,800字符行不会被保守预约误跳；无法交付的内容与可继续读取的页分开表达。续读从最终保留行计算，返回有界JSON `next_arguments`，特殊路径不会变成参数分隔或指令。长路径建议不截成另一个目标，明确复用原path与前进后的next_range。错误修复仍是建议而非自动执行。

既有KV production sequence测试消费端原先只认识裸文本续读，实际导致非EOF页被误判结束、脚本未到终态并耗尽90秒。已经实际RED→GREEN改为完整透传工具JSON参数，原deadline、合成usage及固定脚本不动；25个本地capture请求、9页准确交付1..600及原terminal failure结算已验证。

### Git条件与停滞反馈

[Git](../../../crates/tool-runtime/src/tools/git.rs)只在固定host rev-parse命令/C locale/exit128/空stdout/完整精确诊断同时成立时报告可信缺仓库条件；权限、超时、ownership和损坏布局保持不同。每次显式请求重新发现，不自动git init或缓存永久不存在。父仓库私有view改用实际worktree根，避免相对index错位与外部sibling泄露。

[ExecutionState](../../../crates/agent-runtime/src/execution/state.rs)对同类、同前置条件的未解失败跨新读取保留阶段次数；改变条件重置阶段次数，但累计义务保持。最多两条JSON建议优先突出反复未解检查，携带工具、类别、身份哈希、次数和条件恢复/同检查复验路线，不带命令正文。实际Runtime下一请求已证明穿插三次新读取仍收到三次未解Git尝试；只有匹配成功或既有资源域证明按原权威解除。

进一步真实复核撤回“缺仓库必然阻止operator关闭”的过强推断：默认OperatorClosureOnly允许commit-safe的显式operator override，记录为OperatorOverride/Unverified并保留FailedCommands未满足原因；普通final仍不关闭、文件读取替代也不会自动取得Verified readiness。没有producer元数据豁免或放宽RecoveryRequired/身份/活动操作围栏。

### Context准确暴露与长回合资源边界

[共享ACK](../../../crates/agent-contracts/src/context.rs)新增最终请求真实版本化 `file_body_windows`，范围/完整性/数量有界。Runtime从最终packing的实际protocol pass取窗口，Simple按同路径、版本和已交付区间判断，而非只看路径；preview不算消费。身份卡去重只在真实完整正文已在请求中时成立。Task切换清最终曝光记录，不删除历史正文。

Broker和Engine裁剪标记在Context保留，不把部分正文升级成完整区间。有损legacy路径身份（256字符截断、组件首尾空格等）保守不证明精确覆盖；原正文保留并标记身份未证明，不错误supersede另一来源。Runtime不将这种来源缓存为可验证protocol正文，也不打body-visible标签；Core授权和实际文件操作未因该测量改变。

[压力策略](../../../crates/agent-runtime/src/services.rs)在product compose默认启用：resident超过512项或2MiB、或存在pending外置债务，至少间隔32个model round，每user turn最多8次可逆GC。数值是有界配置选择，未宣称最优；不伪造user-turn年龄/TTL、不调用Storage GC。工作在既有Actor Maintenance future中，checkpoint basis覆盖工具ingest、minor维护、GC整个事务；取消先abort/join后restore，失败则RecoveryRequired。600条已消费历史可回收resident而保留Pin、未解Error与近期文件；warm/pending仍占内存，不能把resident下降冒充总内存全部释放。

Sidecar只读 `context-read-window.v1` 协商与接口已接；旧sidecar返回未测量，不开放Store私读、工具执行或RuntimeCommand。

### 运行Task工作区隔离

[isolation.rs](../../../crates/agent-workspace/src/isolation.rs)提供物理输入快照、可变工作副本、独立state和独占运行租约。每个隔离实例只承载一个持久Task，host先分配目录身份，只有RuntimeActor准入后它才成为任务真相。多个Task由独立实例拥有文件、Context/store/journals及受管session资源，没有新任务调度权威。

```text
<pool>/<TaskId>/
  snapshot/              私有输入快照，重新打开时核验
  workspace/             模型文件工具的工作根
  state/                 独立artifact、Context、Core/process日志与checkpoint
  task-isolation.json    有界准备与身份清单，工作根外
```

准备不写source，排除各层`.git/.focus-agent/target/node_modules`并保留排除事实。默认最多20,000文件、16MiB单文件、256MiB单份输入、32层，两个副本数据最多512MiB；后续生成的运行状态不计入输入复制预算。included链接/reparse/特殊节点拒绝，实际复制使用pinned handles，二次源inventory/fileID/hash和初始副本对照。变化或预算错误保留partial、拒ready/复用，不自动删除。它不是不遵循锁的任意writer的原子多文件快照。

指纹覆盖内容、排除范围、四个物理目录与固定owner文件对象。静态owner身份不是运行历史，不能清空后“修复”；OS锁先于child reconciliation取得并按值消费到non-Clone Services，防第二Actor复用/杀掉原live children。checkpoint保存绑定，恢复在Core/Context安装前核验；旧历史无显式restore不得假装fresh启动。目录/lock换对象、manifest或快照篡改拒绝，不授予旧效果重放。

工具dispatcher、artifact store、显式输出broker与host proof route必须与该Task物理指纹相同；错接、漏claim和后置builder降级在启动marker之前拒绝。host verifier还核请求TaskId，不能靠相同代码内容的recipe hash把B的执行当A的证明。热边界与mutating admission检查映射，漂移进入RecoveryRequired；只读查询与显式清理仍保留。

真实双Task进程回归另发现原shutdown仅通过Drop结束子进程，OS虽确认退出却没有durable Exited；既有`shutdown_sessions`此前没有模块调用链。现在`ToolDispatcher::shutdown`由Builtin有界drain实现、CapabilityAware委托，ToolModule有序await并上报错误。A/B session不能互相poll/stop，重复宿主拒绝后原child仍活；关闭A不影响B，关闭B后正向退出及各自Core TaskId的spawn/exit WAL完整。未确认清理的hook会使Instance.shutdown返回聚合error，不能伪报成功。

生产CLI明确选择隔离模式，旧共享入口保持兼容，不冒称所有旧调用默认隔离：

```text
agent-tui <source> --isolate-task=<pool> --prompt=<text>
agent-tui --task-workspace=<pool/TaskId> --restore=latest --continue
```

原有Core grants仍需正常提供。隔离新建不能混用restore、外部state或共享reservation覆盖；已有Task仅经匹配绑定的显式restore继续。latest只读发现有4096项上界，枚举错误/链接/非普通候选明确失败，不把未知当空集。本片没有自动把任务修改合并回source。隔离保证配置下的文件/state/受管资源归属，**不是任意native程序的OS权限沙箱**；宿主仍需按原权限和需要配置OS隔离。Windows沿用目录entry power-loss限制。

## 验证状态与证据

定向真实检查包括文件34、Git13、执行状态114、Context窗口/required/supersession/entity、真实sidecar20与新版路径、压力Actor3、物理隔离12、CLI binary8，以及真实Core双Task写入/跨绑定恢复/错接/热漂移拒绝。完整Context库首470通过，后续新增范围安全测试已定向通过；最终全workspace结果以机器回执为准。

第一次workspace测试实际失败在旧KV续读消费端，原日志 `target/task-optimization-20261003/tests-workspace.log` 保留；精确失败项及受影响6项serial已修复通过。曾经错误把composition测试放在runtime crate，编译发现依赖方向不合；已移动到compose测试，没有新增runtime→compose依赖。Clippy/格式所发现的新增问题已逐项修复，没有放宽warnings或隐瞒首次失败。

第二次完整检查在agent-eval hygiene发现旧engine-only harness缺读取范围且不ACK预览，依赖旧路径级“已选即消费”统计；已实际RED→GREEN为脚本1..1完整读取及最终materialization显式ACK，并新增preview未ACK仍不算消费的回归，227通过/1忽略。该脚本消融口径变化已在render中明确，不能和旧preview-only计数直接混比。

受管进程测试的原生产RED（Drop退出但缺WAL Exited）也保留；修复有序shutdown后同一行为与失败传播两项均通过。曾有fixture误读live Windows锁定WAL/清空静态owner等预期错误，已修调用时机/保持准备身份，没有放宽OS锁或修改实际账本。若广泛测试使用了修复前已编译版本，机器回执会同时保留原失败和最新exact/affected通过，不能直接标原run全绿。

全部检查为本地脚本transport、loopback capture或真实本地工具/进程；live provider测试保持ignored，新供应商调用0。原TB64–68成绩、unknown、取证卷、冻结日志/controller/ELF未改写。本片没有全任务质量、供应商费用节省或新原benchmark通过证明。

最终检查、source摘要、首次失败与修复回执：[TASK_ISOLATED_EXECUTION_20261003.json](TASK_ISOLATED_EXECUTION_20261003.json)。

最终一致性检查：`cargo test --workspace -j 2 --offline --no-fail-fast -- --test-threads 2` exit0，含所有workspace单元/集成/doc目标；105个harness结果段汇总3195通过、0失败、10忽略（含子harness，不宣称unique计数）。`cargo clippy --workspace --all-targets --offline -- -D warnings`、`cargo fmt --all -- --check`、文档结构检查与diff check均exit0。原混合构建与两次真实调用方失败保留，最后源码冻结后整轮通过；未执行远端CI/新付费benchmark。
