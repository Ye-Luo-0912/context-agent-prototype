# TB226：Windows 并发树清理时限修复（2026-11-09）

用户明确要求修复 TB225 剩余的 Windows 并发树清理助手超时，保持时限，验证通过后继续审查。**原四并发用例及完整 Windows agent-process 测试已通过；清理预算仍为 2 秒。** 随后的审查另记为 [TB227](TB227_WINDOWS_CLEANUP_FOLLOWUP_AUDIT_20261109.md)，不以本片通过覆盖新发现。

分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。开工保留共享未提交改动、AGENTS 及当前入口。未暂存、提交、合并、发布或调用真实供应商。

## 故障依据与实现

TB225 的原实现两次约 2.05 秒返回 `tree helper timed out`；本片入口的 lifecycle 源码 SHA 与该失败版本相同。本片空闲首跑通过，表明不能只靠一次复验宣布修好。对自有进程树的诊断测得 `taskkill /T /F` 单次约 1.56–1.80 秒，四并发也约 1.80 秒，距离 2 秒门限很近；补齐常用非凭据环境字段没有建立稳定改善。原始 stdout/stderr、环境实验臂名称、退出码及句柄退出观察均保留，没有打印凭据值，也没有据此断言具体 WMI/系统组件就是唯一根因。

生产路径改用 `crates/agent-process/src/windows_tree.rs` 的原生清理：

1. 继续先验证根创建身份并持有内核句柄；另核对句柄的 PID 与请求相等。查询/信号错误不会变为退出确认。
2. 创建只用于清理的 Job，设置 KILL_ON_JOB_CLOSE，不引入优先级或资源额度策略；先接管已验证根。
3. 有界进程快照生成候选；打开候选句柄后，再查询实际父身份和创建时间。比根更旧的对象不属于这次根生命周期；中间父 PID 复用导致的歧义返回错误。
4. 已打开对象保持句柄，进入临时 Job；新句柄出现后再扫描，防止中间父进程替换或入 Job 前派生的后代被跳过。快照上限 65,536、树句柄上限 4,096，未知枚举、访问拒绝、Job 拒绝和预算耗尽均保持未确认。
5. 终止 Job 后同时检查 ActiveProcesses 为零和全部持有句柄已退出，最后再检查 deadline。只有这些条件全部满足才返回成功。

**2 秒计时覆盖原生枚举、接管和退出观察，外层既有约 0.5 秒根退出观察不扩大。** 没有把超时改成功，没有删除后代断言、串行化原四并发测试或增加重试窗口。生产路径不再启动 taskkill。旧系统目录配置/外部助手等待的专用实现不再用于生产；对应测试换成原生零预算、错误根句柄/PID以及复用父身份的负向检查。

临时 Job 的后代关联与终止语义依据 [微软 Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) 和 [AssignProcessToJobObject](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-assignprocesstojobobject)。父身份通过运行时解析的 NtQueryInformationProcess 获取，检查返回长度、状态和 PID；该接口或布局不可用时返回未知，依据 [微软接口文档](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntqueryinformationprocess)。这不恢复已经失去可观察父链的任意历史树，也不替代启动时的 Job/watchdog 归属。

## 验证

| 实际验证 | 结果 |
| --- | --- |
| `cargo test --offline -p agent-process --tests -j 2 -- --test-threads=2`，最终源码 | 退出 0；Windows 各目标合计 95 通过，包含原并发时限用例 |
| 原树清理目标及新增边界 | 4 通过；外来 token 拒绝、根与后代确认、多级孙进程、无关兄弟树保持存活、已有 Job 的嵌套清理 |
| 最终压力复验 | 4 个自有 CPU 负载进程下运行 10 轮；每轮均含原四并发用例，40 个并发清理耗时样本为 176–198ms，全部通过；同轮其他边界也通过 |
| Workspace 进程恢复 | 10 通过，仍保留未知效果和创建身份约束 |
| tool-runtime 前台 / 后台 | process 23、session 38 通过；shell 13 通过 |
| Conformance | 各目标 16/11/5/3 通过 |
| Linux agent-process | 全 tests 目标退出 0，107 通过，Windows 改动未进入 Unix 路径 |
| 严格检查 | workspace/all-targets Clippy 退出 0，`-D warnings`；格式、文档及 diff 检查分别留证 |

命令、耗时、退出码、测试摘要和日志位于 `target/tb226-windows-tree-repair/`，汇总为 `final-validation.json`。两轮源码和压力版本分别记录；最终压力结果带测试二进制及 windows_tree 源码 SHA，不把中间版本样本冒称最终样本。最终源码核对见 `final-source-integrity.json`。

初次全目标编译因旧测试 sleeper 仍引用已移除的系统目录助手失败，已在测试模块保留系统目录解析后完整复验；该失败日志保留。TB225 旧失败也保留，未改写为成功。没有重新运行整个 workspace 测试矩阵或远端 CI，不声明真实模型任务质量及供应商缓存收益。

## 后续审查

原时限问题达到本片验收后，继续核对新模块与调用方。复查补强了根句柄/PID关联和中间父身份歧义处理；随后发现两个独立待修项：Windows session 启动的 Job 归属窗口（静态），以及无 Job 监督器的错误退出确认（实际资源 API 复现）。具体证据、优先级及未验证部分见 TB227。
