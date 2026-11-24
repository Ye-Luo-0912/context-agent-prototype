# TB91 报告格式说明真实投影缺口（2026-10-14）

状态：ACTUAL_LOGICAL_PROJECTION_GAP_CONFIRMED_FROZEN_WINDOW_UNCHANGED。

首次真实Runtime TaskId 0d885f19-e51c-47d7-8093-6ca349aeb831、RunId 902ebf30-f676-4767-b3c6-b30992a8fd36、trial live-database-cutover__nhNkGqs。已查实际逻辑请求逐JSON/SHA/Task/Run核验，只输出计数/字节/安全metadata，不打印正文或opaque，不当最终wire/账单证明。

process.run/session当前可见ToolSpec.description均只有96字符，新增agent.validation.v1格式放在完整用途说明尾部，当前所查spec中没有格式token。ToolSpec.compact_for_model_surface有明确既有契约：用途说明摘要，调用语义放在保留的input_schema根description。本次生产接线没有把新报告格式放到该通道；本地Native脚本化夹具已经知道协议，因而能证明报告采集与原始证据生命周期，却没有证明自主模型实际看到了格式说明。

该缺口不代表原生采集代码未接通，也不代表当前业务已失败或已通过。默认策略等其余投影以实际请求记录为准；报表计数未出现仍unknown。本轮冻结源码/ELF/controller/候选保持，不向在飞运行注入解释、probe或反馈，也未停止/重启。

必要补修已定位：将格式说明接到process.run/session的根schema.description，维持96字符用途摘要；补真实Native HTTP请求parameters中格式/字段完整性的断言，覆盖已有长上下文与恢复。报告计数仍是子进程断言，不成为Core PASS、权限或持久任务完成。

用户当前被询问保留本窗到原裁判或提前安全收尾；未收到停止选择前继续现有已授权运行，不自行追加付费窗。若本窗继续，先按原协议完成审计和监督停止，再补代码与supplier0回归。不得修改旧FINAL或用本地fixture通过替代本次投影与原业务成绩。
