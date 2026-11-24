# TB167 进程超时尾部输出与完整性回执

日期：2026-10-27。范围：从TB166后续队列选定超时后证据可用性这一切片；供应商调用0，未提交/合并。

## 已复现的问题

实际子进程向stdout写入没有换行的诊断，写出started.txt后持续运行。2秒后工具终止进程：旧process.run返回“process produced no stdout/stderr”，旧shell.exec返回指向空文件的“Full output”，两者均报artifact_bytes=0、pipes_drained=true。Windows两项回归先失败，原始输出保存在timeout-output-red；这不是脚本未运行，started.txt实际存在。

原因是固定大小pipe reader会把短的无换行尾部留到EOF才发送。timeout/cancel分支立即跳出接收循环；随后虽然等待了子进程退出，却没有接收reader在EOF释放的尾部。原pipes_drained默认true只在普通退出的grace超时分支清为false，因此该丢失被错误标成“没有输出”或“完整输出”。

另有两处同链路不一致：普通进程退出但后代仍持有输出管道时，pipes_drained=false仍配上Full output；Runtime的验证观测只考虑字符裁剪和artifact容量裁剪，忽略管道未读完/原生output_pending，导致检查点output_tail_partial=false。后者已由partial-observation-red先失败复现。

## 实现和边界

共享stream helper在确认直接子进程退出后读取剩余channel，仅有一个绝对500ms截止，不随每个chunk重置；显式时钟检查也约束连续ready输入。timeout/cancel两条工具路径均接入，原Core调用身份、权限、120秒process.run上限及进程回收路径保持。

到期尚未观察完channel则返回捕获不完整；artifact写入本身无法在该截止内结算则返回RecoveryRequired，不生成宣称已结算的捕获回执。新增测试验证持续输入与阻塞writer的边界。退出/捕获完整/进程成功分别判定；timeout仍为失败，保存诊断不产生重试授权或副作用回滚。

process.run与shell.exec共用artifact说明：8MiB容量截断和管道未收完分别描述，只有管道已收完且未触发容量截断才可说Full output。无字节且未收完时只说没有保留到字节，不再断言子进程没有输出。Runtime把原生output_pending及pipes_drained=false保守投影到output_tail_partial，并保持到检查点；不增添PASS、权限或任务完成。

## 实际Native前后对照

同一脚本、提示、process.run/process.session工具要求和仅一次启动的Core grant；Docker network=none，本地HTTP/SSE替代供应商。每组调用process.run一次，随后读取实际落盘文件再普通final；管道未读完场景另有受控的短寿命后代持有pipe。

| 场景 | TB166旧ELF | TB167新ELF |
|---|---|---|
| timeout前stdout/stderr各写无换行诊断 | 0字节，诊断丢失 | 48字节，两段诊断进入回执与下一HTTP请求 |
| 直接子进程退出、后代仍持pipe | 已捕获13字节却称Full output；partial=false | 已捕获13字节明确incomplete；partial=true |
| 已发生的文件写入 | 保留，随后fs.read核对 | 保留，随后fs.read核对 |
| 重启/重放、Task完成 | worker只启动一次，Task未完成 | worker只启动一次，Task未完成 |

4组共12个模拟模型请求，全部通过；检查点校验和、原生process事实、partial及下一请求内容均核对。新ELF SHA256：`ad48b55666d859d1a6873bdfc85859301e03d2a8978b893bfba36a8801e516a1`。旧ELF及TB166证据不改写。具体为native-output-pair.json / native-run-v1-command.json；合成usage不是供应商用量或质量证明。

## 验证结果与限制

| 命令记录 | 实际结果 |
|---|---|
| timeout-output-red / partial-observation-red | 旧实现分别2失败、1失败；保留红证据 |
| timeout-output-green | Windows两项超时输出回归通过 |
| process-output-full | Linux工具库385通过/1忽略；此后只加入连续ready流的显式截止检查 |
| stream-final | 最终Linux stream 10通过，含字节、Unicode、容量、持续输出和writer阻塞边界 |
| process-output-full-windows | 最终Windows工具库383通过、2失败、1忽略；新输出/取消回归通过，两失败为未修改监督测试 |
| supervision-recheck | 同一源码串行单独复跑上述两项，2/2通过 |
| output-runtime-green / output-runtime-final | 最终Windows Runtime库677通过/1忽略，Linux679通过/1忽略；两平台自治12均通过 |
| conformance-final | Linux 35项通过，doc-test 0项 |
| affected-clippy / workspace-final / format-final | Windows三包全目标Clippy、工作区全目标check、全仓fmt通过；文档检查另存 |

Windows全测两失败均为tree helper timed out：reconcile_kills_a_child_the_parent_abandoned、reconcile_kills_a_recorded_leftover_and_clears_the_ledger。第二项记录current=Exited，但树清理确认仍为unconfirmed，不能改报成功；该测试路径直接调用supervision/reconcile，不调用本轮新增输出收尾。两项串行复跑通过仅证明当次成功，未确定并发/环境超时根因。因此本轮不能宣称Windows全库全绿、全仓CI或监督问题已修。

完整核对新增输出helper、修改段和直接消费点；process/shell其余启动与回收逻辑、Runtime恢复/验证为局部读取。新增5项回归，另补强两项既有取消测试，验证无换行尾部保留、已发生写入仍存在及reconcile不谎称NotApplied。没有借此修改数据库策略、自动重放、Task/Core边界或TB166预算。

该修复提高实际失败证据的准确性，尚不能证明原百万行迁移的算法选择、完成率、真实模型行为或供应商成本改善。原TB164成绩、unknown预留与TB165/TB166封存保持；未创建付费窗或自动后继。

证据目录：`experiment-evidence/tb167-process-timeout-output-20261027/`。最终源码清单、实现差异、命令、旧原件校验由FINAL_AUDIT.json及terminal-evidence-manifest.json收口。

主要代码：`crates/tool-runtime/src/tools/stream.rs`、`process.rs`、`shell.rs`；观察投影：`crates/agent-runtime/src/execution/freshness.rs`；状态回归：`crates/agent-runtime/src/execution/tests.rs`。
