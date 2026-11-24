# TB97 修后全量本地验证与执行路径修复

状态：本地全量验证通过；本记录不构成原题原裁判的业务通过结论。

本轮在已有执行观察/检索算法与会话清理修复基础上补齐执行路径：长任务验证器复用 CommandChild 的受控执行、真实回收和有界管道排空；Windows ProcessHost 无论是否配置资源配额都先建立生命周期 Job。配额能力仍须实际配置并成功施加，默认 Job 不声明进程数配额。原 600 秒验证上限、取消/回收阈值、系统/业务指令和付费预算保持。

全套还定位到输入重打包遗漏：三次协议尾重预览后，可选外置目录仍不能裁剪，原 5000-token 窗口实际 4153>3976 而拒绝。现保留原预览规则，在无法继续重预览时按预算保留引擎排序引用的前缀，显示 shown/budget_omitted，消费 ACK 只登记实际发送引用；不删除 Context 存储、不变更生命周期、不删除必需正文或增加模型/工具重试。8项重打包和可信槽位/伪造标题测试通过。

确定性修前回归确认默认 Host 忽略 Job 分配拒绝；修后在目标执行前拒绝。原全套两次暴露验证器遗留 PowerShell 后代，修后 Windows/Linux 各 3 项实际命令回归通过，并验证父进程退出后的后代/管道清理及多字节尾部捕获。旧 Compose 文案断言改为真实请求中的会话身份、观察时间和未完成事实。

| 检查 | 实际结果 |
|---|---|
| c-fixtures-final6 | exit 0（详见原日志） |
| c-default-job-after | 1 passed / 0 failed / 0 ignored |
| c-process-final5 | 89 passed / 0 failed / 0 ignored |
| c-packing-after2 | 8 passed / 0 failed / 0 ignored |
| c-navigation-slot | 1 passed / 0 failed / 0 ignored |
| c-rust-final6 | 3483 passed / 0 failed / 11 ignored |
| c-clippy-final6 | exit 0（详见原日志） |
| c-build-final6 | exit 0（详见原日志） |
| linux-fixtures-final6 | exit 0（详见原日志） |
| linux-rust-final6 | 3506 passed / 0 failed / 11 ignored |
| linux-clippy-final6 | exit 0（详见原日志） |
| linux-host-check-final6 | exit 0（详见原日志） |
| linux-build-final6 | exit 0（详见原日志） |
| linux-fmt-final6 | exit 0（详见原日志） |
| python | exit 0（详见原日志） |
| python-v3 | exit 0（详见原日志） |
| python-v4 | exit 0（详见原日志） |
| linux-native-python | exit 0（详见原日志） |
| linux-native-python-v3 | exit 0（详见原日志） |
| linux-native-python-v4 | exit 0（详见原日志） |
| desktop | exit 0（详见原日志） |
| c-dotnet-final6 | exit 0（详见原日志） |
| c-fmt-final6 | exit 0（详见原日志） |
| shards | exit 0（详见原日志） |

首次构建耗尽 D 盘，Windows 报 no space，Linux 报输出 I/O 错误；均保留为失败记录，不算测试失败或通过。25,414,861,841 字节增量缓存完整转存到 C 盘保留，核对 43,872 文件及总字节数，未删除源码或旧实验。Windows 最终使用独立精简构建目录；Linux 使用 8,358 文件逐 SHA 一致的只读源码副本，补齐 Node 并显式指定已构建的审计宿主。Python 最终使用 CI 同主版本 3.12 的原生环境，旧容器 3.11、Git/systemd 环境失败保留但不用于最终通过。

恢复与取消的重叠全套失败均保留。取消用例串行全套仍失败后定位到默认 Host 缺少 Job 的真实路径，并完成上述修复；不以三轮孤立通过代替根因处理。旧 PID-only 恢复仍按原策略保持 unknown/unconfirmed 围栏。

**费用事件：** 第一轮 .NET 全套中的 live 用例直接读取 eval.env，绕过了环境隔离并调用真实模型。现已在读取凭据前加默认关闭的 PaidProviderFact，显式 AGENT_RUN_PAID_TESTS=1 才启用；最终 .NET 138 passed、1 skipped，实际脚本宿主链执行。该首次调用的次数、用量、发票 unknown 单独保留，不计为零，不重放，也不充当新基准成绩。

源改动 9 文件，详见 JSON 与 target/tb97-full-validation-20261017/source-delta.patch；旧付费捕获逐文件复核 2008 份，旧 receipt/ELF SHA 保持。没有暂存、提交、release、远端 CI 或追加旧付费窗。

限制：Windows 本地 GNU 工具链而非 MSVC；未跑全 feature 组合或显式 ignored 付费实验。本地通过不证明模型业务完成、重复率改善、持久 Task 关闭或供应商降本。后续仅使用用户授权的一次新 identity 原题原裁判复测，保持原配置预算。
