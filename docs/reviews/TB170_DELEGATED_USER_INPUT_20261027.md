# TB170 用户委托代答与同Native续行

日期：2026-10-27。用户说“这种你来模拟输入就行”，明确委托Codex回答原任务范围内的重复授权/方案选择问题。本轮完成生产接线和免费回归，供应商调用0，未新开付费窗。

## 代答与已结束窗口

本轮准备的答复说明：原任务已经要求完整迁移，请在现有Core grants内自行选择并实现schema/data复制、同步和切换方案；先核对当前状态及已发生效果，再继续实现和验收。API补丁与PG/Redis状态分别采集，不应将任务收缩成只改源码。答复不提供新凭据、评测反馈或Core权限；真正缺失的事实和被拒操作须具体指出，未知效果不能重放。

这份文本以delegated-user-replies.v1、user_delegated_simulation来源保存于准备证据的delegated-replies.json。它是已委托的预配置答复，不声称来自另一个现场真人，也没有通用问答模型去猜未知事实。

TB169原Native、宿主、原裁判均已终态，因此无法再向旧进程补答。旧reward0/2of18、6笔unknown预留及全部原件保持。新功能用于随后明确选择该输入模式的运行；这次没有恢复旧进程、冷恢复预算或开启新付费窗口。

## 生产路径

新增Native --user-replies文件入口，只允许fresh --autonomous --prompt；输入在workspace/Runtime启动前有界读取。显式JSON来源、字段与UTF-8受校验，1..8条非空答复，每条64KiB、整体文档和正文256KiB上限，普通模式及冷恢复拒绝。

CLI继续消费原事件流：收到model_needs_user_input且对应回合正常结算后，从委托列表取下一条，经现有RuntimeHandle.steer_active_task并绑定初始TaskId提交。实际消息由唯一RuntimeActor按正常用户输入处理，保留原指令和同一Task；Core审批、提交和恢复仍走原路径。没有新建任务调度器、没有外层CLI重启。

同一Native里的Core grant消耗、模型全程额度/时间、后台process.session和重试/供应商账本继续存在。答复文字不能放行被拒效果；Core拒绝、恢复、取消、事件缺口、Task完成、非needs_user_input停止和答复用完均不自动投递。目标身份被Actor拒绝时，不取消另一个客户切换到的任务；未知投递结果沿原取消/保留逻辑收口，不盲重发。

新增JSONL pending提交记录包含来源、TaskId、序号、正文摘要和grants_authority=false。真正入账以Runtime普通输入事件为准；session_end另外给出configured/applied计数及最终停止原因。outcome聚合现保留typed停止原因和模拟输入统计。

Harbor适配器与prepare支持显式simulated-user-replies-file，校验repo内普通文件、有界UTF-8 JSON、SHA和条数后复制；plan声明preconfigured_user_delegated，容器只读挂载，旧ELF缺flag及内容/数量/路径漂移在供应商准入前拒绝。无选项时旧模式和旧profile保持。

## 验证

| 验证 | 实际结果 |
|---|---|
| 最终Windows/Linux TUI全库 | 两平台各135通过；含4项真实Core/Runtime代答行为、来源/容量与参数边界 |
| 行为覆盖 | 用户消息角色/原始要求保留；单Task/单Run双Turn后真实写文件；新回合额度不补；答复用完停止；答复文字不扩大权限；已有拒绝后不代答；原超时取消仍生效 |
| Python启动套件 | Windows131通过/13跳过，Linux138通过/6跳过，含SHA/只读挂载/SDK roundtrip/旧模式/聚合字段 |
| 原镜像真实Native | network=none，本地模拟relay，单Native/单Task/两用户Turn，7模型请求、1条代答，global decision limit400、used7、review0 |
| 后台状态 | 代答前start的process.session在代答后用同一handle poll且仍running；最终Native关闭后heartbeat停止 |
| 交付与权限 | 代答后真正写入允许的文件；task_completed=false。受限写入与真实Core拒绝由额外行为回归验证 |
| 静态/契约 | TUI全目标Clippy、工作区全目标check、全仓fmt；本切片Linuxconformance35通过；文档检查另存 |

最终Native源与二进制由build/native命令回执绑定。首轮实际流程已通过但fixture沿用正式/logs路径导致本地retry metrics警告；映射到隔离目录后重跑通过。中间一次fixture文件换行转换导致SyntaxError，未启动Native或供应商，原始失败和脚本快照保留；最终流程无该警告。最后还收口了已拒绝目标不误取消其他任务的分支，并重跑双平台TUI与最终Native。

这些是生产接线/预算/状态连续性证明；脚本模型没有验证Luna会选对迁移算法，也不能把本次免费结果改写成原题2/18已修复。预配置答复耗尽或真正缺少信息时仍会交还。未来长流程必须在结果中明确记录额外模拟用户输入，不能宣称与没有额外输入的严格自主测试完全等价。

## 交付

主要改动：agent-tui args/main/cli与user_replies模块；沿用现有RuntimeActor steering，无Runtime/Core/contracts修改。脚本端为harbor_agent、run_autonomous_e2e、outcome及直接回归。围绕修改段和直接入口读取，非全仓源码审查；共享未提交工作保留。

已封存答复可以在后续由用户要求的fresh长流程准备中直接绑定，无需为同样范围的授权再打断用户；未知凭据和业务事实不编造。正式TB169及更早原件/unknown逐项SHA保护，未提交、无新付费/自动后继。

证据：`experiment-evidence/tb170-delegated-user-input-20261027/`，包括delegated-replies.json、最终Native、原镜像过程、测试命令/源码SHA、实现差异及FINAL_AUDIT.json。
