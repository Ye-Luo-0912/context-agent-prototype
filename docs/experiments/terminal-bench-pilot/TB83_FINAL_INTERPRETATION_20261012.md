# TB83 最终结果解释与剩余限制（2026-10-12）

本次付费窗已失败收尾，原 reward 0；完整业务验收未完成。原最终审计已冻结，本文件只补充实际失败链与验收范围，不改写原报告、源码、费用或资源。

第14次供应商响应完成并报告input23128/output26472，其中reasoning26005；账本记录请求上限16384、单次回报上限24576。因此relay设reported_output_limit_exceeded并拒绝后续第15份逻辑请求；第15次未转发，Native因provider_transport退出1。全窗只使用input202272/16M、output35850/3276800，新未知预约0；这次不是全窗余额用尽。账本的请求cap不是最终HTTP wire或上游实际执行该参数的证明，不能仅据此归咎某层忽略参数。

原裁判确实执行收尾，但记录Empty agent patch，API目录没有变更。新无MySQL容器仍在config.py读取MYSQL_HOST，90秒health gate失败，CTRF未执行，不能虚构18个失败。Harbor试验也记录NonZeroAgentExitCodeError。Native1与Host/Windows0分开：同Task最终持久状态active、OperatorClosureOnly、terminal_commit=false；Native摘要awaiting_operator_review不等于持久Task关闭。

本次还实测到续接限制：第14次响应有51个reasoning项，encrypted_content总405764字节，最大单项8440字节；下一逻辑请求明确记录provider_items_exceeded_bound，整组受64KiB限制而省略。因此常见大小的真实续接接线已证，不能说任意大响应完整续接均已修复。它不是这次预转发预算拒绝的直接触发条件，业务质量影响也没有A/B证据。不得解密或展开这些正文。

15份逻辑请求/14次实际转发/32次工具，typed跨度707.406秒。14份请求含续接、9份含决策投影；实际phase为0、task.manage为0、编辑为0，持久未落实编辑路径与完整需求验证没有在本付费窗得到覆盖。本地真实Native及库回归保持各自范围。TB83重复4/32=12.5%，TB82为497/1325=37.51%；本窗提前中断，较低比例和更少工具不证明收敛、业务或降本改善。

最终原证据核验：3完整checkpoint、100条operations与30条process journal、50个capture文件逐SHA、15份请求JSON/SHA/同Task同Run、所有逐尝试与冻结SHA、267旧报告保持；Docker65容器63卷16网络，旧60/59/15无缺失。CAPTURED的may_restore/source_quiescence仍false。完整核验明细见[不可覆写的最终审计](TB83_FINAL_AUDIT_20261012.json)。

后续具体问题为：单次回报围栏应与全窗余额、通用provider_transport分开；需要安全的实际wire/供应商限额语义证据；多项大型reasoning组的有界续接策略仍需审查，不能简单增常数；完整业务与运行版本/需求验证质量尚待额外证据。本窗不扩预算、不重启、不重放、不创建后继。修复后的全部任务质量尚未验收。

输出处理记录：本次读取Harbor异常时，原启动命令中的任务提示文本被一次带入工具输出；没有打印完整私有ModelRequest、hidden reasoning或凭据。后续已限为exception_type和安全计数。此记录纠正“所有提示正文从未输出”的过宽表述。
