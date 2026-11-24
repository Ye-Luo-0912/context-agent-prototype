# TB123：控制文件暂态读取与 Native 实际停止闭环修复

2026-10-21。用户在TB122失败审计后要求“继续执行”。本轮选定修复该次两处具体边界并完成免费验证，不启动付费后继。交付5个生产文件及2个测试文件的修改，提示、模型、权限与供应商重试/预算不变，真实供应商调用0，原题应用/数据库探针0。

## 复现与根因边界

TB122原异常为quota宿主state.json的一次os.open ENOENT，经监控循环直接返回；取消Python exec等待后，真实Native继续写事件85.734秒，私有捕获失败。新隔离路径先做确定性注入：一次ENOENT使旧适配器退出，拥有的本地子进程仍运行，复现了错误传播和等待取消不等于进程退出的缺陷。复现子进程已由本脚本结束，未触碰原容器。

随后在同一WSL `/mnt/d` 的全新fixture路径，使用原atomic_json写法做500次更新；原reader观察到542次成功读取、64次ENOENT、其他错误0。该当前环境实测支持“原子替换期间路径暂态不可见”这一故障类别，但没有TB122当时的底层文件系统追踪，不能声称已唯一证明历史事件的全部原因。

## 最终算法与生产接线

1. 新read_control_json对ENOENT/EACCES/EBUSY/EAGAIN做最多5次真实读取，等待20/40/80/160ms，总等待300ms，异步等待可取消；宿主heartbeat使用相同上限。没有缓存旧状态、合成空状态或写回恢复。坏JSON、非普通文件、超长内容、链接/身份变化继续拒绝。持续缺失在上限后进入受控停止。
2. 控制状态只在语义transition变化时持久发布，不再在每个空闲tick为更新时间反复替换同一个文件；身份、attempt、预算和ready核验仍沿用原契约。
3. Native诊断supervisor创建独立的自有进程组，发布token绑定的启动记录。宿主取消/控制失败时写入stopping事实并请求该supervisor取消；它只向自己的进程组发SIGTERM，最长60秒后才强制终止。强制路径单独记录forced_stop，不能冒充Runtime取消确认、effect回滚或任务完成。
4. Headless收到SIGTERM/SIGINT后，通过现有RuntimeHandle.cancel_turn请求RuntimeActor/Core取消，分别记录interruption_requested、cancellation_requested和实际cancellation_ack。没有新任务调度器、恢复真相或CorePort外导。正常/强制进程退出与两路输出drain完成后才发布command-exit；适配器保持exec等待，取得实际退出记录后再捕获，不先取消SDK waiter来猜测Native退出。
5. 停止中native_alive为unknown而非伪造false；native_done/native_exit_observed只在验证退出记录后为true。QuotaController即使尚未进入额度等待，也会根据stop_requested阻止新的relay准入。原失败usage_unknown预留不冲销、不重放；远端仍可能处理已发出的请求，实际发票不因此变为已知。
6. 新ELF带headless-owned-stop-v1能力标记。quota启用时，runner准入和adapter install均核该标记及relay-quota-wait-v1，旧ELF不能通过该路径的模型准入。模型请求、原提示、grant和预算生成函数AST逐项相同，无提示词追加、模型切换或供应商重试加码。

修改范围：quota_suspension.py、harbor_agent.py、run_autonomous_e2e.py、agent-tui的cli.rs/args.rs，以及两份Python回归。聚焦本次warm quota执行路径、诊断supervisor和headless直接调用方；不是全库源码审查，也不声称已完成冷崩溃恢复。

## 已执行验证

| 验证 | 实际结果 | 范围 |
| --- | --- | --- |
| Windows Python | 220项，205通过、15平台跳过，0失败/错误 | 受影响12模块；POSIX/Harbor项由Linux补跑 |
| Linux Python | 220/220通过 | 含暂态/持续读取、取消、无缓存回退、idle不重写及停止时拒绝准入 |
| Linux/Windows Headless | 各34/34通过 | cli::tests定向；各90项其他TUI测试未执行 |
| Clippy | agent-tui --all-targets -D warnings通过 | Linux offline，非全仓CI |
| 格式 | cargo fmt --all -- --check通过 | 结构检查 |
| 本地进程监督 | 正常信号退出、忽略信号后的有界强制终止通过 | 在Linux Python套件内；保留真实输出尾部与forced事实 |
| 修复后WSL替换读取 | 500更新、796成功读取、未恢复错误0、最终generation500 | 隔离fixture，真实供应商0，不代表所有未来负载 |
| 真实Native | 下述7类network=none场景通过 | 新ELF、合成模型/额度、真实拥有的后台服务，无原题/原裁判 |

| 场景 | 结果 | 合成转发 | 模型轮 | checkpoint事实 |
| --- | --- | --- | --- | --- |
| normal | 通过 | 4 | 3 | final_retained |
| exhausted | 通过 | 4 | 3 | pre_turn_only_not_final_completion |
| cancel | 通过 | 2 | 2 | pre_turn_only_not_final_completion |
| deadline | 通过 | 2 | 2 | final_retained |
| transient | 通过 | 4 | 3 | final_retained |
| missing | 通过 | 2 | 2 | pre_turn_only_not_final_completion |
| host_cancel | 通过 | 2 | 2 | pre_turn_only_not_final_completion |

normal/exhausted/cancel/deadline保留原同实例quota等待、预算及授权耗尽语义。transient只注入一次读取缺失，仍使用单一Native并完成原body重试。missing在普通推理尚在途、没有额度等待时持续注入控制文件缺失；host_cancel直接取消宿主等待，两个场景均得到真实session_end、stop=host_signal、Runtime取消ack=cancelled、自有后台服务退出、supervisor双路drain完成、private capture=CAPTURED且exit_observed=true。取消场景仅核已存在的回合前checkpoint，没有伪造最终checkpoint或持久Task完成；may_restore/source_quiescence_proven仍不冒充Core恢复授权。

所有proof均单次Native执行，无Runtime重建，原模型/转发上限与未知用量预留继续存在；新纯文件访问重读不计成模型调用。真实Native信号与进程退出验证针对Linux，未将Windows库/单元检查当作Windows端同等进程信号验证。

首个host_cancel fixture因identity含下划线，被ledger在Native和模型调用前拒绝；已修正fixture并在新目录通过，原件保留。一个误用默认debug配置的免费编译被中断后按原compact配置重做，不是候选失败。审计报告选择器初版tui-*也匹配了tui-windows，原审计保留，最终矩阵按精确mode关联两平台日志。上述均未开真实付费请求。

## 源码、二进制与旧证据

当前703份源文件及frozen-source.zip已冻结。最终ELF SHA256`13d115f72bd4439eda865f59662efcbda1711b627d010f872f8d258e747508c9`、78837472字节。源锁后按offline/locked只读构建再次生成final-native-bin，和用于7个真实Native场景的provisional ELF逐字节相同；proof所用4份Python副本均与交付源SHA相同。相对开工快照的精确修改见repair-scope.diff，未覆盖共享工作树的其他未提交工作。

TB122的277份运行/Windows、54份静态准备以及5条监督收口清单逐项核SHA不变（336条记录）；旧Task未完成、无reward/18项、3笔unknown输入605275/输出73728及42号缺少finished的事实保持。未重放旧身份、启动原容器、修候选、冲销费用或把新free proof当恢复旧业务。更早冻结/unknown和旧target清理缺口也未改写。旧tb122监督保持删除，没有创建后继监督或付费窗口。

所有本次源ZIP、ELF、复现、日志、proof及清单在experiment-evidence，target只作可变编译cache。没有运行.NET、全仓CI、原题负载或官方裁判。当前结论是选定的控制读取/执行收尾缺陷已修复并通过上述免费验证；业务质量、真实重复率、远端EOF根因和真实付费表现均未由本轮证明。

[最终交付审计](../../../experiment-evidence/tb123-control-io-execution-closure-repair-20261021/delivery-audit-final.json)、[开工缺陷复现](../../../experiment-evidence/tb123-control-io-execution-closure-repair-20261021/baseline-boundary-reproduction.json)、[原WSL读取观察](../../../experiment-evidence/tb123-control-io-execution-closure-repair-20261021/baseline-wsl-replace-observation.json)、[修复后读取观察](../../../experiment-evidence/tb123-control-io-execution-closure-repair-20261021/fixed-wsl-lookup-observation.json)。
