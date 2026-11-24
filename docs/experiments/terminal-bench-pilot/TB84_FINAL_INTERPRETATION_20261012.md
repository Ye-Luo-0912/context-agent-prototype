# TB84 原 Task 接续：实际失败链与最终说明（2026-10-12）

原题原裁判 reward **0**。本段同一逻辑 Task 自主推进 **12257.863 秒（约 3 小时 24 分）**，318 次模型启动、319 次上游尝试、708 次工具启动/返回。原裁判没有执行到 pytest/CTRF，测试用例失败数量为 unknown，不能把缺失结果填成 18 个失败。

TaskId 21d32b0e-9afc-43ea-a0e3-9af4d1412299；源 RunId 48f24253-9e6b-4df7-abeb-3645bf35627d；本段 RunId 0529207c-1912-4d4a-accd-c38afc17ff22；trial live-database-cutover__A95UVqU。公共 Core 接受原完整 checkpoint 的恢复；原客户负载已 finalize，所以本段重建原始数据库/进程/负载环境。同一逻辑任务不等于原数据库或进程连续运行，没有导入旧裁判反馈或人工应用修复。

本次有两条独立失败链。最后一次供应商响应的最大 SSE 行观测为 **2,107,895 字节**，超过实际 **2,097,152 字节**单行围栏；已接收原始响应 2,117,552 字节，向下游交付 0 字节，记录 sse_line_bytes_limit 并保留 unknown，Native 退出 1。该超大行的具体事件/字段仍 unknown，不能直接断言属于 encrypted reasoning。Host/Windows waiter 退出 0 只记录宿主正常收尾。

实际业务候选被原裁判作为 16,408 字节 patch 应用到 pristine API，再以 nobody 用户运行。新增 migration_admission → request_enter → _locked_file → open(CONTROL_FILE, a+) 在创建 /app/.database-control 时抛出 **PermissionError / errno 13**。请求健康检查未通过 90 秒门槛，pytest/CTRF 没有执行。本次不是旧 MYSQL_HOST KeyError。活环境中迁移进程退出 0 没有覆盖最终部署用户、可写路径及瞬态控制文件的重建需求；这是原裁判日志与最终 patch 的证据，Root 未额外运行应用 probe。

| 观察口径 | TB83 父段 | TB84 本段 |
|---|---:|---:|
| 模型启动 / 实际上游尝试 | 15 / 14 | 318 / 319 |
| 工具启动 | 32 | 708 |
| typed Runtime 跨度（秒） | 707.406 | 12257.863 |
| 完整参数额外重复比例 | 12.50% | 26.69% |
| 同 revision/range 成功 read 额外重复 | 4 | 181 |
| 原 reward | 0 | 0 |
| 冷环境健康失败 | MYSQL_HOST KeyError | 控制文件 PermissionError |
| CTRF | 未执行 | 未执行 |

本段 189 次完整参数额外重复；排除 process.session 为 161/643（25.04%）。314 次成功 read 中仍有 181 次相同 revision/range 重复；read motive 包含 167 次 checked-fresh、46 次 body-visible-current、74 次 needs-revalidation、17 次 protocol-checkpoint-body-missing。这些计数不是全部“无必要读取”的证明，但整体重复与收敛尚未验收。13 次 task.manage schema_mismatch、4 次 fs.read invalid_request、Git 缺失相关失败仍存在，不能以上下文建议已接线替代真实调用质量。共有 51 次失败工具回执，具体计数见同名 JSON。最终 patch 由 Agent 自主产生，Root 候选修复为 0。

单次用量偏大已按 aggregate_budget 真实结算：第 60 次完成回报 output 31,510 后继续推进。最终完整 usage 有 317 次、unknown 有 2 次；本段已知 input 10,221,683 / output 594,713，unknown 预约 input **489,745** / output **49,152** 保留。第 27 次在 durable 许可、完整缓冲/零交付条件下续接第 28 次并完成，原未知预约保留；第 319 次没有续接。加上父段借记，累计含未知 input **10,913,700/16,000,000**、output **679,715/3,276,800**，总额度没有耗尽。参考估算 5.07387264 USD 不是发票或 CPAH 内部费用证明，所有更旧未知也不冲销或重放。

319 份本段完整逻辑请求逐 JSON/SHA/同 Task 同 Run 核验，复制的父 15 份不计为本段调用。318 份含续接项、129 份有显式省略，最大 46 items / 313,753 序列化 item 字节；317 份含当前决策观察投影。没有观察到显式 phase 值，不据此认定接口丢 phase，也不把逻辑请求当最终 HTTP wire 或供应商准入/费用证明。完整私有 prompt 和密文正文保持本地，未打印/上传或解密。

最终完整 checkpoint 中持久 Task 仍 **active / operator_closure_only / terminal_commit=false**。task.complete 在 seq5854 被 completion_gate 拒绝，结构化 blocker 含 open_loops / execution_obligations / failed_commands；之后 Agent 继续推进。当前留存 22 个完整本段封套；父段 3 个原封套在单独 source bundle 与父原证据中保持，不能把当前留存全部误算成父段。process journal 有父 15、本段 202 次 spawned，共 217 对 exited；这不产生 source quiescence 或恢复许可。

已核 520 源码、ELF/plan、原 40 文件/7 controller/10 grants 和 277 旧报告；842 份 private capture / 155,657,005 字节逐 SHA 核验，CAPTURED 的 may_restore/source_quiescence 仍 false。Docker 实测从 65 容器/63 卷/16 网络变为 70/67/17，旧资源没有缺失；Root 删除为 0，unknown 匿名卷保持。

原 FINAL_AUDITED 四份 MD/JSON 有模板标签遗留：JSON schema/supervision id 写为 tb83，MD 仍写 TB82 对照、267 旧报告和删除 tb83。真实 typed 身份、冻结 SHA、277 个旧报告检查和本段成绩均为 TB84；本说明与同名 JSON 给出独立勘误及四文件 SHA，既有审计文件未覆写。独立审计脚本仅修正标签，重新执行会命中 FINAL_AUDITED 零写保护。

剩余问题是有界大 SSE 接收、原需求与实际运行权限/部署版本的验证闭环、schema 与重复读取收敛。本窗不证明长期任务普遍质量、CI 或因果降本，不自动创建新付费窗/预算/身份或恢复未知请求。tb84 删除与监督停止以 [独立停止回执](TB84_SUPERVISION_STOPPED_20261012.json) 为准；tb70 至 tb75 七项保持 PAUSED，tb76 至 tb83 不复活。

[原始最终审计](TB84_FINAL_AUDIT_20261012.md)；[机器可读审计](TB84_FINAL_AUDIT_20261012.json)；[本说明 JSON](TB84_FINAL_INTERPRETATION_20261012.json)。
