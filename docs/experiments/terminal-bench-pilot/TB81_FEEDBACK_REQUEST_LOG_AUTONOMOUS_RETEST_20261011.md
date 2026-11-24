# TB81 优化后完整自主复测：最终结果

**FINAL_AUDITED_GRADED_FAILED。原题/原裁判18项17通过、1失败，reward 0。** 用户授权的唯一新窗已执行，未人工修候选、应用probe、重启或恢复；没有自动后继。

原typed首次focus seq3/time1791654757951，上海2026-10-11 01:52:37.951。TaskId `ef60dda1-d69c-48cd-ace3-ae3f316fc7c6`，RunId `62ac1ed5-0118-4e19-ad14-df38c3024495`，trial `live-database-cutover__gj5aDCq`。同Task实际typed跨度 **5h21m39.060s**，400模型决策、402供应商转发；1159工具started、1160 finished，额外1条是未dispatch的duplicate_no_progress编辑拒绝，全部started已配对。

## 原裁判与完成边界

唯一失败 `test_stage_a_no_failed_requests`：迁移期6,524,165次请求中 **490,112次transport失败**，超过99.99%可用性允许的652次。`fail_hard=0`，write/read/readback失败分别78,487/397,777/13,848；原记录出现服务器未返回响应即断开。其余17项通过，不能用成绩改善替代零停机要求。失败原因应沿原执行日志进一步定位，此处不从错误文本猜进程或数据库根因。

原run-result状态finished、Harbor/Host/Windows退出0，Native状态completed/exit0；原runtime finalization_reason=decision_budget_finalization。普通final未持久关闭Task：最终snapshot状态 `active`，policy `operator_closure_only`，terminal_commit=false、completed空，Native awaiting_operator_review。原schema字段round_budget=false不掩盖400决策后的最终化。

## 重复、反馈与自主修复比较

| 实际观察 | TB80 | TB81 |
|---|---:|---:|
| 模型决策/转发 | 393/397 | 400/402 |
| 工具started/失败结果 | 1474/124 | 1159/89 |
| 完整参数额外重复 | 514（34.87%） | 331（28.56%） |
| 排除process.session重复率 | 27.29% | 23.90% |
| 成功读取/同revision范围额外读取 | 521/293 | 445/233 |
| 原裁判 | 15/18，reward0 | 17/18，reward0 |

本窗仍有fs.read175次额外参数重复、fs.list47次、process.session75次等。反馈统计是400轮事件字段的累加观察，非唯一读取数：候选1172、rendered rows103/rendered reads126、Unknown后同版本复核118、未复核withheld36、变更withheld425、packing omitted271轮。已证明新反馈路径实际执行，整体重复仍未解决，预算打包持续省略提示是后续值得分析的证据；不同自主轨迹的单次比较不证明优化因果、供应商降本或长期稳定性。

真实session共2个：首online-migration exit1，后mysql-postgres-cutover exit0；各原始身份、参数digest与process journal匹配。Git缺失条件复用18次，duplicate-start guard本窗0次，不能据未触发宣称该guard有效。Context search5/fetch31/admit0；fetch为历史信息、不能当当前重验证。

## 供应商、日志与最终证据

402尝试均账本闭合，400completed、2usage_unknown。第17→18、第81→82同body推理重试均完整缓冲零交付，durable retry evidence在failed terminal ledger前，后继准入在该terminal之后；预约全部保留。input committed 14,782,286+unknown 254,551 = 15,036,837/16M；output committed 923,056+unknown 49,152/3,276,800。没有准入拒绝或超预算。参考USD 7.51130032；不是Plus invoice，CPAH内部retry费用不完整。全部旧未知费用不冲销不重放。

**402份完整逻辑ModelRequest日志、53,811,214字节均JSON/请求SHA验证，同Task/Run/Turn/Op metadata关联，覆盖400轮及2次重试。** 不打印或上传正文，不是HTTP wire/费用/准入证明；默认关闭，本窗opt-in已随着Native结束停止记录，旧日志保留。

32保留checkpoint全封套同Task/Run有效，最终snapshot35/cover9244；authority journals checksum/序列与最终authority.last_seq3539一致。私有capture1385文件147,115,466字节，源与拷贝SHA逐项一致，Native child exit/drain/fsync marker完整，prefix+tail围栏核对；CAPTURED仍may_restore=false/source_quiescence=false。这不是恢复授权或恢复试验。

518冻结源码、原40题/7controller/10grants、ELF/plan SHA均保持；188旧报告证据SHA保持。Docker实际50→55容器、51→55卷、13→14网络，旧资源无缺失，Root删除0，不清理unknown匿名卷。独立审计见[TB81_FINAL_AUDIT_20261011.json](TB81_FINAL_AUDIT_20261011.json)。

监督：最终报告/审计保存后，app已确认删除tb81触发，监督停止。tb70至tb75七项继续PAUSED，tb76至tb80不复活；仅本窗，无新预算/身份/恢复/成功循环。
