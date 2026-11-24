# TB189：重检尚未解决失败时保留修复依据

**本轮继续检查TB187相关验证路径，确认并修复一处原始失败提示提前丢失的问题。** 修改限定在Runtime的修复关注点选择，新增一项行为回归；按用户要求，只执行相关15项单元测试和1项既有Actor接线测试。未运行全部单元测试、跨平台重复套件或新付费任务。

分支`codex/tb189-pending-repair-evidence`，HEAD仍为`50bccd2086bb7a6cce6adb7638635bb74440f027`。开工932项共享工作树改动，保留TB188与其他已有修改，无暂存、提交、重置或清理。证据目录`experiment-evidence/tb189-pending-repair-evidence-20261102`。

## 已确认问题

`select_repair_check`原先只检查最新观察是否失败：只要最新观察不需要立即处理，就清空`repair_focus`。但新启动的异步重检仍在running，或者另一个候选命令exit0，都不代表原失败已经解决。此时check的`unresolved`和失败命令账本仍保留原失败，面向后续排查的原始失败关注点却已被清掉。

本轮在ExecutionState层用native会话开始收据复现：原检查失败→同check启动新的process.session重检→check仍pending且保留unresolved，`repair_observation()`却返回None。[旧实现失败日志](../../experiment-evidence/tb189-pending-repair-evidence-20261102/session-red.log)。这会削弱后续原始错误提示和修复材料的持续选择，不意味着失败账本被删除或持久Task被错误完成。

这个缺陷来自对TB187反复自验路径的进一步源码检查和本地复现；未将它认定为TB187十五次ready拒绝的全部原因，未量化它对原付费轨迹的影响。

## 修复与边界

[repair.rs](../../crates/agent-runtime/src/execution/repair.rs)现在检查三个条件：关注点属于同一check；check仍保留对应unresolved观察；原始观察仍与失败账本中的见证一致。满足时保留现有关注点；不会凭新的标签或候选成功创建、替换或复活旧失败。

重检的pending状态继续正常投影。匹配操作的真实成功解除原失败账本条目后，关注点也会释放；显式选择其他check仍可以切换关注重点。验证成功、Core PASS、任务完成和原裁判成绩的边界保持不变。

新增[repair_tests.rs回归](../../crates/agent-runtime/src/execution/repair_tests.rs)覆盖运行中的重检、尚未解决原问题的候选成功、checkpoint往返、显式切换检查、匹配成功解除以及不产生Core验证证明。修复后原始失败观察完整保持，不从字符串推断授权或成功。

## 必要验证

| 实际命令 | 结果 |
| --- | --- |
| `python -B scripts/compact_cargo.py test -p agent-runtime --lib execution::repair_tests` | 15通过，其余667项过滤 |
| `python -B scripts/compact_cargo.py test -p agent-runtime --test execution_repair_actor actor_keeps_a_failed_check_then_honors_explicit_active_check_switch` | 1通过，其余5项过滤 |
| `python -B scripts/compact_cargo.py clippy -p agent-runtime --lib -- -D warnings` | 通过 |
| 仅修改文件的rustfmt检查、文档检查和范围内diff检查 | 通过 |

[定向单元结果](../../experiment-evidence/tb189-pending-repair-evidence-20261102/repair-tests-final.log)与[Actor结果](../../experiment-evidence/tb189-pending-repair-evidence-20261102/actor-check.log)保留实际输出。新fixture曾因重复使用不满足先后关系的时间窗口被checkpoint校验拒绝，校正测试数据后通过；生产时序校验未放宽，旧日志保留。没有运行全仓CI或宣称全仓测试通过。

## 审查范围与后续限制

完整阅读修复关注点模块，局部检查Actor关联调用、validation的未解决观察/消费者顺序/会话续读、对应契约与测试。此次是定向检查，不是全仓逐文件审计。

仍需区别两个事实：修复关注点能持续保留原失败，不代表模型会正确解决它；局部正向检查和exit0，也不能覆盖迁移全程无失败。TB187原17/18、reward0、3次硬请求错误保持原结果。TB188的目标绑定和旧引用反馈修复继续保留，本轮没有更改冻结候选、旧证据或unknown账本，没有供应商调用或付费后继。
