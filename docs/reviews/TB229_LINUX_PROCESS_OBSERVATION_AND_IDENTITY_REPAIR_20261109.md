# TB229：Linux 进程观察、清理身份与期限修复（2026-11-09）

承接用户“继续 完成修复优化和审查”，本片从 TB228 保留的 Linux 能力停止未确认回执开始，复现当前观察接口的同类故障，再完成直接调用链的身份、编码、参数及期限修复。**本片实现与定向验收已完成；不代表全仓审查或真实模型任务质量已完成。** 真实供应商模型调用 0。

## 实际故障与修复

### 1. 进程抖动使正常空组查询返回错误

旧 `process_group_is_empty` 遍历 `/proc`，只跳过 `NotFound`，并把整份 stat 按 UTF-8 解码。进程在目录枚举后消失时，真实读取还可能返回 `ESRCH`；字段不完整路径返回 `EINVAL`。这些错误被 Supervisor 压成通用未确认说明。

旧生产接口的真实进程抖动探针使用 8 个线程创建并回收自有 `/bin/true` 子进程，20 秒的两种场景分别得到：

| 场景 | 查询次数 | 读取/解析错误 | 已回收抖动子进程 |
|---|---:|---|---:|
| 组根已回收 | 19,390 | 182 次 ESRCH、39 次 EINVAL | 23,294 |
| 根以 WNOWAIT 保留为僵尸，内核组仍存在 | 25,673 | 263 次 ESRCH、56 次 EINVAL | 38,815 |

探针使用真实公开资源 API，没有修改生产实现来制造旧错误。原始 stat 内容未逐次保存，不能把每个 EINVAL 事后具体归因到同一种文件状态。TB228 原单次停止也未记录具体底层原因，**不补造其原 errno，也不把旧 Unconfirmed 改成 ACK**。

新增 `agent-process/src/linux_group/observation.rs`：确定不存在的组以只读 signal-0 内核观察直接返回，省去全进程扫描；仍存在的组才扫描。消失/不完整行须经内核确认不存在才跳过，否则有界刷新一次，仍失败便返回未知。EACCES、目录不完整、持续坏行、超时或超限均不当成空组。Supervisor 保留具体观察错误及阶段。

扫描使用调用方绝对期限；公开默认观察预算 2 秒，最多 65,536 个目录项、每份 stat 16 KiB、mountinfo 1 MiB。核对 procfs 根、隐藏选项及 observer PID namespace；受限视图不能产生“空组”回执。限制配置的判断有受控解析回归，正常 WSL 路径实际执行；未进行特权重新挂载实验。

封存源码的同类 20 秒保根探针完成 **12,729 次查询，错误 0**，并回收 35,857 个抖动子进程。查询量不同，不能据此声称吞吐提高；严格完整性检查会增加非空组观察工作。优化成立于“内核已证明不存在时不扫描”的实现路径，不是完整任务提速或供应商降本结论。

### 2. 在整组确认前回收根，丢失 PID/组身份锚点

旧 `ProcessSupervisor::try_exited/reap` 和原生命令收尾可先调用真实 wait，再检查整组。若随后观察失败，仍保留的数字 PID 已不再受未回收根保护，后续清理存在复用风险。

真实红测 `linux_exit_probe_keeps_the_root_reserved_until_tree_settlement` 在旧实现观察到退出后，确认 `/proc/<root>/stat` 已消失，测试失败。没有强迫 PID 复用，也没有故意信号无关进程。

修后共用 `waitid(WNOWAIT)` 观察：

- Supervisor 保留根到整组终态，信号与最终 reap 用同一身份锁串行化；未确认时保留 owner 和原因，成功后先禁止继续按数字信号，再回收并清除 PID。无受管组或无效元数据不能凭直接子进程退出生成整树回执。
- `CommandChild` 的观察、终止及重试保持同样顺序；成功后的缓存退出状态仍可读取。
- session 自然退出和重复启动观察保留根；stop 先确认整组，再由现有 Workspace 日志权威按原 operation/effect 写入已观察事实，最后才回收根并禁止后续数字信号。失败状态继续保留注册项。

Linux 已退出会话可能在 stop/模块关闭前保留僵尸根以预留身份，受原有 16 槽限制；这不表示该根仍执行用户代码。生产入口的 pre_exec 组隔离仍是必要前提；仅观察到组号不是权限或逃逸封禁证明。

### 3. 合法 Unicode 程序名导致创建身份读取失败

用临时目录中名为四个 crab emoji 的真实 sleep 程序复现：内核 comm 被截断为非 UTF-8，原创建身份读取返回 `stream did not contain valid UTF-8`。夹具在断言前独立确认清理，旧红记录保留。

`lifecycle.rs` 与组观察共用有界字节读取及最后一个右括号后的字段解析，只把数值字段转为文本。创建身份仍使用原来的 `boot_id:starttime` 格式；正常 ASCII 身份未迁移。读取/诊断分组也不再因无关 comm 编码失败而漏掉该行。诊断成员列表仍不是完整性证明。

### 4. 系统 PID 和期限边界

静态信号入口审查发现，旧 Unix `kill_process_tree(1)` 会把参数变为 `kill(-1, SIGKILL)`。现于通用信号入口、Supervisor 及类型化清理入口拒绝系统 PID 0/1；回归验证拒绝发生在观察/信号前。**未执行旧版危险广播系统调用，也未证明模型或远端接口可直接到达该裸资源入口。**

期限校对同时消除阶段间重新计时：失败启动的树观察共用原 1 秒截止时间；正常 session stop 使用原有根观察最多 1 秒、组观察最多 5 秒的边界，写回已确认事实时不重开一个组等待。`failed_start_tree_wait_does_not_rearm_the_root_deadline` 在约 **1.03 秒**返回未知，随后按仍保留的根身份清理夹具。Windows 树助手原 2 秒预算保持。

内核语义对照：[kill(2)](https://man7.org/linux/man-pages/man2/kill.2.html)、[wait/WNOWAIT](https://man7.org/linux/man-pages/man2/waitpid.2.html)、[proc stat 字段](https://man7.org/linux/man-pages/man5/proc_pid_stat.5.html)、[procfs 可见性](https://man7.org/linux/man-pages/man5/proc.5.html)。实际进程红/绿、静态推导、受控枚举故障和官方语义分别记账。

## 最终验证

最终四包完整命令：

```text
cargo test --offline -p agent-process -p tool-runtime -p agent-capability-process -p agent-conformance -j 2 -- --test-threads=2
```

Linux 经 WSL Ubuntu，设置 `AGENT_PYTHON=/usr/bin/python3`，增加 `--target-dir target/tb202-linux`。按 stderr 的 29 个顶层目标逐一配对 stdout；每平台 9 条子进程 fixture 摘要另记，不重复累加。

| 最终目标 | Windows 通过 | Linux 通过 |
|---|---:|---:|
| agent-process | 101 | 120 |
| tool-runtime | 405 | 407 |
| agent-capability-process | 60 | 60 |
| agent-conformance | 35 | 35 |
| 总计 | **601** | **622** |

双端各 1 个内部 fixture 按设计忽略，未算通过。完整命令 `windows-full-sealed.json`、`linux-full-sealed.json` 均 exit 0。

- `cargo test --offline -p agent-tui --test operator_session -j 2 -- --test-threads=2`，Linux 使用同一 target-dir：双端各 **13 通过**，包括同 Task 取消/检查点恢复、预算保持、132 决策中途故障继续、写入拒绝及可信完成。
- 原失败所在的 Linux `capability_process` 完整目标额外 **5 轮，每轮 26/26**；它们是重复执行，未加到 622 顶层通过数中。
- `cargo test --offline -p agent-process --test windows_tree_cleanup -j 2 -- --test-threads=2 --nocapture`：4 通过，最终四并发样本 **207/207/208/208 ms**，原 2 秒助手预算不变。
- Windows `cargo clippy --offline --workspace --all-targets -j 2 -- -D warnings` 通过；Linux 对 agent-process/tool-runtime/agent-capability-process/agent-conformance/agent-tui 的相同严格全目标检查通过。
- `cargo fmt --all -- --check` 通过；文档和 selected diff 检查见本片收尾日志。

本片新增真实根身份保留、未确认后继续结算、Unicode 身份、session 自然退出保根、共享期限等回归；受控测试覆盖消失行、仍活坏行、权限、目录不完整、隐藏/部分 proc 视图、行数/期限上限、无效元数据及系统 PID。一次 Linux 严格检查拒绝冗余绑定，修正后最终通过，原记录保留。

## 版本、覆盖与限制

9 个源码文件的前后字节、SHA、增量 patch 与隔离目录的逐字节回放校验存于 `target/tb229-linux-group-observation/`。完整读取新增 observation 模块；对 Supervisor、原生命令、lifecycle、session、退出日志以及 Host/MCP/能力生命周期的直接调用方作局部审查，范围在 `review-coverage.json`。源副本只证明版本，不证明全仓逐行覆盖。

RuntimeActor/Core 的任务、审批、effect、提交和恢复权威保持；只读观察、组号、退出码和缓存记录不提供新执行权限。旧 PID/operation/effect 绑定、unknown、冻结付费证据及 TB228 原单条记录均保留，未重放、退款或启动付费后继。

未做强迫 PID 复用、特权 hidepid/PID namespace 切换、任意内核阻塞或其它 OS 的完整语义实验。扫描期限是用户态检查边界，不宣称能抢占任意内核调用；严格受限视图会保守返回未知。没有真实供应商质量/费用结论，也没有全仓测试或远端 CI 结论。

共享分支和 HEAD 保持 `codex/tb194-bounded-continuation` / `50bccd2086bb7a6cce6adb7638635bb74440f027`。本片未暂存、提交、合并、创建 release/tag；CURRENT/NEXT 只前置本片事实，既有文档正文保留。
