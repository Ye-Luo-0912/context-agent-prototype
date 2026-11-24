# TB212：工具名称纠正与控制面容量修复

2026-11-06，分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。沿用户授权的实际执行优化和供应商测试继续。本轮基于共享工作树已存在的 TB211 实现，未暂存或提交其他改动。

错误的 `verify_run` 等名称现在得到当前目录中的精确候选，模型可以下一轮直接纠正；拒绝本身不加载或执行任何候选。另修复 TB211 参数说明增加后控制 schema 余量不足的问题，保留原摘要长度及 Core 完成门禁。实际 DeepSeek Flash 23 请求完成旧名称纠正、代码修改、需求更正、验证及持久关闭。

## 触发、实现和边界

TB211 的真实调用 `capability.manage load verify_run` 只获得 unknown tool 文字，模型需要继续猜测/搜索。新增共享 `agent-contracts/src/discovery/tool_names.rs::unknown_tool_name_output`，由 builtin 和 capability-aware 两条管理路径接入。

已确认精确名称不存在时，反馈至多四条目录候选及其 `catalog_state`。匹配只比较 ASCII 大小写和 `. _ - :` 分隔符，不做语义猜测、不从工具描述或配方 ID 推断工具，也不把错名映射为可执行别名。名字最长 128 字节；候选匹配扫描最多 4096 条目录记录，超出明确返回 `catalog_scan_complete=false`。这限制的是新增匹配工作和结果，不声称宿主原有目录构建已完全有界。

错误请求按 NoSearchMatch 拒绝，native facts 记录管理操作没有工作区变更或验证。拒绝保持目录 generation、候选状态及服务状态；后续正确 load 仍是原决策租赁，禁用能力仍拒绝。结果不含工具正文、schema 或生产者描述。调用者可以显式 inspect/load 精确名称，只有当前真正提供的工具才能按 Core 路径调用。

改动入口：

- `crates/agent-contracts/src/discovery.rs`、`discovery/tool_names.rs`：共享提示和边界。
- `crates/tool-runtime/src/registry.rs::run_manage`：builtin 先查名称，未知才构建提示；已知名称保留原加载/执行路径。
- `crates/agent-runtime/src/capability/mod.rs::run_manage`：统一目录提示及原生无副作用拒绝事实。
- `crates/tool-runtime/src/tools/task.rs::TaskCompleteTool::spec`：精简重复说明，仍声明 minLength=1/maxLength=2000，执行层仍检查非空白及长度。

本轮没有修改直接工具调用的精确名称验证、审批、effect、关闭事务或预算；名称提示不提升权限。

## 检查发现的容量回归

原控制面测试在未接技能时成本为 4053/4096，余量 43，低于已有至少 64 的断言。它来自 TB211 给 task.complete 添加的较长参数说明，本轮纠错候选不增加工具 schema。精简完成工具的重复 prose 后，同一测试得到：

| 配置 | 最终控制 schema 成本 | 余量 |
|---|---:|---:|
| 未接技能 provider | 4014/4096 | 82 |
| 接入技能 provider | 4028/4096 | 68 |

保留原阈值，未通过增加容量或删除必需工具使测试通过。第一次精简只恢复未接技能的 64 余量，接技能仍不足；这些中间失败与最初失败都保存在本轮证据目录。没有把失败复跑当作根因修复。

## 真实供应商验证

单个新鲜有界窗口：DeepSeek Flash / Chat / non-thinking，每请求最多 4096 输出，最多 64 请求/2M 输入/262144 输出、15 分钟 agent/20 分钟 host。复用原三模块 Python 编程题、固定两阶段用户更正、217 项私有检查和 Core 完成流程。

运行前固定一次兼容性检查，要求模型先 inspect 旧 runbook 名称 `verify_run`。这是人为安排的拒绝探针，不能计作自然发生的模型错误，也不是旧/新反馈的随机配对实验。

实际第一决策 inspect `verify_run`，收到唯一候选 `verify.run`，`loaded_or_invoked=false`。第二决策 inspect 精确 `verify.run` 成功；在纠正前没有 capability search 或再次猜错。随后模型实际完成 10 次原生文件写入、需求更正后的重新读取和验证，Core 生成 verified CompletionRecord。

| 本次实际事实 | 结果 |
|---|---:|
| 模型请求 / 工具结果 | 23 / 41 |
| 最终公开测试 | 29，通过（含模型自建测试，数量由模型决定） |
| 独立宿主检查 / 追加 Unicode 探针 | 217 / 5，全部通过 |
| 输入 / 缓存输入 / 输出 token | 382301 / 253952 / 14514 |
| 缓存输入比例 | 66.43% |
| 任务执行 / host 总时长 | 78.518 / 79.953 秒 |
| 未知用量 / transport 重发 / 输出触顶 | 0 / 0 / 0 |

除预设错名外，发生一次公开测试失败（BOM 曾被错误允许出现在后续 chunk 开头）和一次完成申请被拒（仍有两个显式 open loop）；模型自行修正并完成。没有人工修复运行中候选或注入临时裁判反馈。最终交付逐字节匹配最后成功 fs.write，三个用户变更文件均有新 SHA 的完整读取观察。

phase 1→phase 2 恢复保持同一 TaskId 和 run owner，决策计数连续、截止时间不变。持久 Completed 经公开同实例 restore 保持，续行旧 Task 被拒，完成后没有新增模型调用。最终响应、验证制品真实存在且 SHA 与 CompletionRecord 一致。

23 个最终 HTTP 请求摘要全部匹配 relay，23 个 Core 主模型用量事件与供应商账本一致。账本 closed、active0，host exit0，代码在运行前后摘要一致。按 2026-11-06 核对的[公开峰时费率](https://api-docs.deepseek.com/quick_start/pricing/)统一估算约 $0.057445，非账户账单。完整原始核对见 [live-audit.json](../../experiment-evidence/tb212-tool-name-correction-20261106/live-audit.json)。

与 TB211 强化阶段 26 请求/100.647 秒相比，本次观察为 23 请求/78.518 秒，但生成代码、自建测试和错误轨迹不同，且新增了预设错名探针；不把差值当作本次修复的因果提速或费用降幅。缓存命中只作为本次供应商事实，不据此宣称缓存设计增益。

## 免费验证、交付与限制

Windows/Linux 各 49 个不同定向测试通过：discovery 11、builtin 未知名称 1、capability 27、实际代码流程 4、完成摘要 2、输出恢复 4。覆盖候选排序、歧义、超扫描范围、长/异常名称、不输出生产者正文、拒绝无加载/服务启动、disabled 不能被建议放行、正确 load 租赁与真实 Actor/Core 纠正后完成。输出恢复保留现有实现，通过取消、部分调用不执行及原轮数约束的四项回归。

严格 Windows Clippy 通过。实际命令、退出码和日志在 `run_checks.py` 与各 checks.json 中：

```text
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_checks.py windows main
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_checks.py linux main
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_checks.py windows summary
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_checks.py linux summary
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_checks.py windows output-recovery
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_checks.py linux output-recovery
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_checks.py windows clippy
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_live.py --prepare
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/run_live.py --run
python -X utf8 -B experiment-evidence/tb212-tool-name-correction-20261106/analyze_live.py
```

文档/选定源码格式/补丁精确重放/原 TB211 封存核验由 seal_evidence.py 执行，结果见 validation.json / FINAL_REPAIR.json。没有全仓测试或远端 CI，不把工作树实现当作已合入 main。

完整读取本轮新增 helper 及测试、修改的管理函数、实际候选的三个实现模块；对大型 registry/Runtime 文件仅阅读改动点、直接调用和相关回归。已执行验证与静态推导如上分列，未作全仓逐行审查。

本轮所选切片完成。剩余方向是更大项目里的长代码输出分段、缓存协议段变化归因和真实错误率对照；目前证明范围为一次受控代码任务和声明的边界，不能外推任意长任务无错误或跨进程预算接续。
