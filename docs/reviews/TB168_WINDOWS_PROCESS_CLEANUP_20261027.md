# TB168 Windows进程树清理helper环境修复

日期：2026-10-27。范围：TB167留下的两个Windows监督清理超时；供应商调用0，未提交/合并。

## 故障与定位

TB167的Windows工具库全测中，两项reconcile测试返回tree helper timed out，其中一项后续观察根进程已Exited，但账本仍记unconfirmed。后者是正确围栏：旧windows_signal_tree会在taskkill失败后通过已持有句柄终止根进程，却继续返回helper失败；根进程死亡无法证明后代树已经处理完毕。

本轮完整读取该lifecycle实现、supervision直接调用段与相关测试。helper使用系统目录中的绝对taskkill.exe，env_clear后仅设置SystemRoot；固定2秒等待后失败。先对完全自有、持有句柄的子进程做环境对照，再添加真实父/后代回归，未把超时增大或改写为成功。

## 环境隔离证据

总计36次受控helper启动，包含串行/4路并发、正序/逆序、逐项增加环境字段、从完整字段集合删除SystemDrive，以及与原监督测试相同的ping目标。其余字段包括PATH、WINDIR、TEMP、TMP；未传递真实凭据，所有目标/辅助进程均在finally中回收。

| helper环境 | 次数 | 超过原2秒期限 | 成功 |
|---|---:|---:|---:|
| 没有SystemDrive | 20 | 20 | 0 |
| 带SystemDrive | 16 | 0 | 16 |

只在原SystemRoot环境增加SystemDrive即可成功；从其他字段齐全的环境删除SystemDrive又复现超时。成功样例约1.2..1.53秒。此结论定位到本仓清空启动环境后的必要字段缺口；没有获取taskkill内部Windows调用栈，不外推为所有机器上的唯一超时原因。

原件：helper-timing-baseline.json、helper-environment-isolation.json、system-drive-ping-isolation.json；汇总environment-comparison-summary.json。没有搜索或终止不属于本次fixture的进程。

## 最小生产修复

仅修改agent-process/src/lifecycle.rs：由现有GetSystemDirectoryW结果解析绝对盘符，支持普通与verbatim drive路径，向已清空的helper环境补入SystemDrive。不存在合法绝对盘符时明确拒绝，不继承调用方值或猜C盘。

taskkill的绝对路径、系统工作目录、CREATE_NO_WINDOW、stdin/stdout/stderr隔离、原2秒helper期限、250ms helper回收、创建时间身份校验、root OwnedHandle与后续退出观察均保持。错误身份不能发信号；helper失败仍是Unconfirmed。Core权限、任务编排、effect/恢复、TB166预算和TB167输出捕获没有修改。

## 回归与实际Windows验证

新增windows_tree_cleanup真实集成：通过既有sandbox_probe建立自有父/后代树，先验证错误token不杀进程，再要求正当清理确认父与后代退出；另用4树并发清理验证既有期限。原实现两项均失败，记录helper超时且后代仍存活；修复后两项通过。fixture拥有根进程句柄，失败清理也按后代创建身份确认，避免按复用PID误杀。

新增盘符边界回归覆盖非C盘、Unicode目录、verbatim路径，并拒绝相对/无盘符/UNC根。既有卡住helper、未知退出、外来身份、259退出码和账本保留测试继续通过。

另外冻结Windows测试二进制和sandbox_probe，使用一个只有受控字段的父环境运行：SystemDrive故意设Z:，PATH指向不存在目录，凭据仅为合成哨兵；两项实际进程树测试仍通过。生产helper从OS目录得到本机盘符，不受这些调用方值影响。证据poisoned-environment-command.json及windows-final/；没有记录或传递真实供应商凭据。

| 验证 | 结果 |
|---|---|
| cleanup-tree-red | 两项真实树清理回归均失败，原始证据保留 |
| cleanup-tree-green | Windows库45、树清理2通过 |
| process-package-final | Windows agent-process全包92通过 |
| process-linux-final | Linux agent-process全包105通过，Windows专属测试0项符合cfg |
| tool-library-final | Windows工具库385通过、0失败、1既有忽略；与TB167同样test-threads=2，原两项监督失败通过 |
| conformance-final | Linux35通过 |
| affected-clippy / workspace-final / format-final | Windows受影响三包全目标Clippy、工作区全目标check、全仓fmt通过；文档检查另存 |

完整Windows工具库通过证明当前源码/本机该次全测结果，不是所有环境永不超时、全仓CI或跨供应商业务质量证明。真实helper失败与未知清理继续保留围栏，不因本次通过而放松。

## 交付与范围

生产变化集中在一个文件，新增Windows集成文件；共享工作树其余实现保持。审查完整覆盖lifecycle与新增测试，supervision/containment为直接相关调用段读取，未进行全仓源码审查。没有调用模型、重启旧评测、重放未知效果或新建付费后继；TB164成绩/unknown以及TB165..TB167冻结原件保持。

证据目录：`experiment-evidence/tb168-windows-process-cleanup-20261027/`。最终命令、源码SHA、实现差异及旧原件校验见FINAL_AUDIT.json / terminal-evidence-manifest.json。主要代码为`crates/agent-process/src/lifecycle.rs`和`crates/agent-process/tests/windows_tree_cleanup.rs`。
