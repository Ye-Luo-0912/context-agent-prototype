# 会话执行身份与失败闭环根因修复（2026-10-18）

状态：`LOCAL_EXECUTION_LINEAGE_ROOT_REPAIR_VALIDATED`。已修复并验证当前Runtime的执行身份断裂、终态观察重复生效及失败条件不能正确解除的问题。本轮供应商0，未启动原题复测。该结论针对已证实的执行闭环，不能扩展成所有模型重复或原题业务质量已根治。

## 根因和可复现故障链

原生session已经保留原始launch operation、真实program/cwd、session handle及私有有效启动身份，但这些信息没有贯穿到Runtime一般失败账本：Runtime收到poll后用本次RPC参数摘要作执行身份；process.session也没有process.run已有的semantic outcome key。因此同一失败会话换wait参数会被记成不同未解决条件，新会话重试即使完成同一命令也不能可靠对上旧失败；旧终态再次被查询还会重新应用失败。

TB97原事件6078与6383对应同一session f9308c7c-862a-4dd8-9a4e-26543ffe1a22、同一start operation c145816d-7340-4091-94f3-c783f5e8dc05，只有poll wait_ms从20000改为0。基于当前TB98修后版本的红灯回归实测为2条失败条件，期望1；不是缓存或提示词推测。

需区分历史口径：TB97运行时还有前一轮API/子进程结果混用，部分失败poll当时并未进入一般失败账本。本次没有声称旧窗口实际记了7条session失败，也没有重写旧成绩。原轨迹用于确认“同一次执行、不同观察RPC”的真实输入形态；当前修前/修后行为由本地回归和原样离线观察计算验证。

## 算法与生产接线

1. Native host在start/poll/stop中携带process_launch_key：使用既有有效启动身份（真实program/cwd/argv、显式与继承环境、inherit/remove策略、check id），加入原始validation scope，输出摘要。label、poll wait、session UUID不定义命令结果等价性。环境/scope变化不合并，Task在Runtime再次隔离。原始Core ArgumentDigest仍保留，审批和effect身份没有改用这个key。
2. Runtime区分执行实例身份和命令等价身份。完整native invocation+handle确定实例；原生launch key+Task确定命令等价。旧记录缺少launch环境身份时只按原实例比较，不能猜测另一次启动等价。
3. 同一实例重复观察只更新观察信息，不增加执行尝试；真正等价且已确认结束的成功执行可以解除旧命令失败。部分输出/后代状态仍不明的失败不能被其他执行成功冲销；同一实例随后完成排空可更新其settlement。
4. 既有ExecutionState保留最多16个终态实例回执，随checkpoint持久化。旧失败的重读、成功后的stop清理不会复活已解除条件；不恢复任何live handle，不产生新任务真相、调度器或执行权限。

接线：ProcessSessionTool.start/poll/stop→ToolExecutionFacts→Core正常授权/结果提交→Actor.observe_persistable_tool→ExecutionState.operation_identity/observe_session_terminal_once/push_failure/same_operation→既有resume/checkpoint。实际Core/Actor集成测试覆盖整条链。Context私有存储未读取，prompt.rs逐SHA保持，未新增提示段落。

## 正反验证

| 场景 | 验证结果 |
| --- | --- |
| 同一失败进程，wait20000再wait0 | 修前2条条件（红灯），修后1条；重复观察不增加launch attempts |
| 新session、相同有效命令、修复后自然成功且排空 | 旧失败1→0；新session ID与不同label不阻断匹配 |
| 运行中、成功输出未排空 | 旧失败保留 |
| 旧失败输出未排空，另一个执行成功 | 本次中间版本红灯0/期望1；最终instance+settlement护栏保留1 |
| 旧失败后来排空，再读此前的并发成功 | 不倒推为新的修复；独立新执行成功后才解除 |
| 环境/Task/scope不同或legacy缺乏launch身份 | 不清除旧失败；普通metadata不能伪造native key |
| 已修复后重读旧失败、stop清理、checkpoint roundtrip | 不重新开债；没有验证PASS或持久Task完成记录 |

原样离线输入计算：七份TB97失败poll、七个RPC签名实际对应六次执行，最终六条真实失败；序列化/恢复后再读仍为六条。仅调用公开ExecutionState观察入口，未调用Core工具、应用或模型，未重放供应商请求。完整环境身份缺失的旧事实没有被补造key。

真实OS进程测试通过Compose/Core审批、Native sessions和Actor跨回合处理：脚本第一次exit1，重复poll；在临时任务工作区写入repair marker后新启动相同命令exit0；再读旧会话并清理两条会话，最终失败条件0。Task completed记录仍为空，verification记录仍为空，明确不以exit0代替验收。

另一假设已排除：原轨迹324次同版本/range重复读的后续frontier分别为287 reconfirmed、36 redundant、1 obligation_resolved，没有evidence_advanced。没有据此修改读进度算法。消息级response_state检查也未显示普遍丢失：401份请求中400份含message response state，首份没有历史state；该检查不等价于供应商逐项消费证明。

## 最终验证范围

- 四个受影响包完整测试：agent-contracts、agent-core、tool-runtime、agent-runtime。Windows GNU 1735 passed/0 failed/3既有ignored；Linux 1737 passed/0 failed/3既有ignored，各33组。
- 两端Compose task_process_isolation整组4 passed；agent-conformance整包35 passed。合计Windows1774、Linux1776 passed，均0 failed，各3 ignored。统计取每个Cargo测试section最后的父harness汇总，排除子进程重跑输出的重复计数。
- 受影响五包全目标Clippy -D warnings、workspace全目标cargo check、全仓cargo fmt检查通过；文档检查单独执行。
- Linux固定builder、network=none、源码只读；命令、exit、elapsed、log SHA在九份verified JSON receipt中。Windows最初rustdoc缺少rlib和Clippy测试clone-on-Copy错误均保留，串行最终执行全部通过，未跳过doc-tests。
- 未重跑全workspace tests、Windows MSVC、所有features或远端CI，也未重跑桌面/.NET和付费实验。

六文件变化：contracts/execution_facts、tool-runtime/session、runtime/execution/state和freshness，加runtime回归与Compose集成测试；其余516份Rust/Cargo源文件保持。before快照、source-manifest-final与source-delta保存精确范围。旧三窗3008份捕获、manifest/receipt/付费ELF逐SHA保持，旧TB95四笔unknown、TB97第190笔unknown与.NET意外live费用缺口均保留，没有冲销/重放或后继窗口。

## 结论边界

已完成的是执行实例/观察RPC/结果等价性的生产算法修复，能够阻止重复失败条件和历史终态复活，并让真实重试成功正确解除已知执行失败。世界状态未知仍按既有规则失效，Core恢复fence保留；不会把Opaque命令成功升级为业务验证PASS，OperatorClosureOnly不变。

本轮没有新的真实模型重复率或原题成绩。历史原题仍是TB97 16/18、reward0，迁移期hard failures和collation未被本地脚本回归替代为通过。其余模型重复选择的全部因果没有因此得到证明。

证据：target/tb99-execution-lineage-repair-20261018，含两个红灯日志、最终验证receipt/log、Native Core/Actor测试、原观察离线程序与输出、读frontier反证、源差异与冻结完整性。审查完整覆盖所改判断和直接接线；其余代码仅必要检索，没有宣称全仓人工审查。未暂存、提交、打tag或修改远端。
