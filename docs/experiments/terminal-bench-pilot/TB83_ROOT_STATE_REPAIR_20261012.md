# TB83 根因修复与本地生产链路验收（2026-10-12）

已修复 TB82 根因复核确认的执行真值、请求续接和决策状态通路，并对最终 ELF 做了独立本地 HTTP 验收。完整付费质量测试仍待原题原裁判结果；本记录不宣称业务通过、CI 通过或因果降本。

实际故障：已启动并改写文件的失败子进程，因为输出含 HTTP 404 Not Found 被误标为 CommandUnavailable，旧 SHA 仍 Fresh；stateless Responses 下一请求丢失 reasoning 续接项、公开 commentary 和 phase；旧计划与未落实编辑在后续重复读取中没有持续的当前行动反馈。

修复后的同措辞本地对照：最终 ELF 的 process.run exit1 保持 ProcessExit，world 从0到1，旧事实失效并经真实 oracle 更新为实际新 SHA，false_fresh=false。Core/broker/Actor 的真实接线测试同时核计划报告轮次与 world。未把 exit0、摘要、计划或标签升级为验证 PASS。

Responses 返回的 reasoning/message/function_call 与 phase 经过 provider、Actor、TurnFrame 后进入下一实际请求；工具调用时的公开说明保留，commentary-only 与 reasoning-only 仍消耗原决策额度继续。私有 carrier 以 endpoint/model/account 摘要绑定，单组64KiB、最多六个活跃组；超限整项省略并明确标记，不截断密文；最终预算实际计入。Debug 不打印正文，普通 operation/checkpoint 不冷恢复密文。显式请求 reasoning.encrypted_content，避免既有 relay 把未请求的密文丢弃。依据 [官方 Responses reasoning 指南](https://developers.openai.com/api/docs/guides/reasoning)。

计划标为 proposal 并记录报告轮次/world。最新执行与至多四项未落实编辑形成低权威 user 数据投影，拒绝后同版本读取不清除未落实状态，真实成功变更才退场；这不是新增工具限制、自动完成债务或人工候选修复。普通读取没有计划/拒绝/失败时沿原事实表呈现，避免额外摘要挤占小窗口。EOF 诊断说明多余 terminal LF，精确拒绝与原文件字节保持。

| 已执行检查 | 结果 |
|---|---|
| Windows contracts/provider/Core/Runtime/compose 库 | 204/191/163/501/55通过；Runtime 1忽略 |
| Windows tool-runtime 完整库（两线程） | 344通过，1忽略；先前并发停止时限失败日志保留，独立复核通过 |
| Windows turn / conformance | 176通过1忽略 / 35通过 |
| Windows、Linux 各真实 compose/Native | 各4+2通过 |
| Windows、Linux 各实际输入预算/取消/repack | 各8通过，工具回执不重放 |
| Linux contracts/provider/tool-runtime 库 | 204/191/346通过；tool-runtime 1忽略 |
| 付费控制器/账本/重试/stream/window Python 本地回归 | 49运行，47通过，2既有 opt-in 忽略 |
| workspace all-targets Clippy、fmt、差异检查 | 通过；未提交或远端CI运行 |

具体命令、初始失败、日志 SHA 和最终本地 ELF 对照见同名 JSON；全部日志在 `target/tb83-repair-20261012`。本次相对开工源码快照86文件变化，多数为新增模型契约可选字段的构造兼容迁移；独立差异为 `repair-only.diff`，既有共享未提交改动保留。

最终 ELF：74949296字节，SHA256 `82ec790ef262075c629528c477ed059d0bc67968d2b36e385ebc2f49255b9819`；520源码/锁文件 manifest SHA256 `9548eb5b8a4802565b84d9737b38df69341cb3eb21d4bf0a0a2633c60146e29e`。最终 ELF 五次本地 loopback 请求、零供应商请求，原题应用未执行。265份旧报告逐 SHA 核验保持；所有旧未知费用与资源不冲销、不重放。

本次后继仅为用户明确授权的一个新鲜完整付费窗：原 live-database-cutover 包、40原始文件、7控制器、10 grants、原裁判，原始环境无旧候选/Runtime/checkpoint/数据库/裁判反馈导入。固定 gpt-6-luna Responses max、maintenance0、400决策/460转发/16M input/3276800 output含未知预约/8小时。运行后 Root 冻结只读，原裁判收尾、完整审计与报告保存后停止本窗监督，不自动开下一窗。
