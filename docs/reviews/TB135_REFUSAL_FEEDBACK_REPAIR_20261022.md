# 工具角色纠正与权限拒绝反馈修复（TB135）

日期：2026-10-22。承接用户“继续”与优先开发通用 agent、减少无效重复、保持准确性的要求；沿用已授权的本地中转额度。范围为实际观察到的工具角色误投及拒绝信息缺失，未重新运行原题原裁判，未提交或暂存共享工作树。

## 问题与生产修复

1. **计划错发给文件工具时，原反馈要求补文件字段。** 原角色提示只识别 context.manage；TB134 的 fs.write 收到了 task.manage 的进度载荷。现仅在本轮真实 surface 存在 task.manage、整份排他进度载荷通过该 schema 时，针对 context.manage/fs.write/edit.patch/edit.replace 给角色提示。混合载荷、目标未暴露或不满足目标 schema 时保持普通字段诊断。调用不改名、不重发、不自动接受。
2. **角色错误还留下了持久的错误字段修正。** 原 context.manage 误投同时留下“缺 op”记录，正确 CAS 已接受后仍留在上下文。新角色拒绝不再建立不相关的 ArgumentSchemaRepair；原始 schema 失败元数据保留。角色提示只随匹配载荷的成功 CAS 退役，旧/错误 CAS 不清除。没有自动截断计划、引用或检查列表。
3. **普通拒绝的模型正文只有工具名，缺少作用目标与下一步说明。** Core 在授权前捕获可信 host policy 的单一写目标，授权期间 policy revision/binding epoch 变化则省略目标。通过有界历史事实区分 PolicyDenied 与 CheckFailed；未绑定、多目标、非标准/过长路径或非写操作不猜目标。路径仅作诊断身份，不参与授权。
4. **换工具仍然需要授权。** 最近最多 24 个结果中，同一写目标被不同工具拒绝后，在既有 1024 字符可丢弃 User 反馈槽给历史提醒，提醒自身上限 700 字符；新工作、成功写入、未知结果会退役压力。授权仍逐调用重新检查，历史拒绝不是永久 deny/negative lease，不推断当前权限或 PASS。

主要代码：[Core 拒绝反馈](../../crates/agent-core/src/kernel/refusal_feedback.rs)、[Core 接线](../../crates/agent-core/src/kernel/mod.rs)、[可信事实契约](../../crates/agent-contracts/src/execution_facts.rs)、[角色提示退役](../../crates/agent-runtime/src/execution/state.rs)、[近期观察](../../crates/agent-runtime/src/recent_work.rs)。没有改变 Core 审批/租约/提交权威或 RuntimeActor 的任务编排职责。

## 复现与免费验证

修改前的真实 Runtime 回归为 **1 通过 / 4 失败**：context.manage 的错误字段提示残留；fs.write/edit.patch 缺少角色纠正。修复后同组 **5/5**。真实 Core/builtin 集成确认两个工具均被拒绝时文件不变；测试宿主安装新的精确授权后，相同写入成功，历史提醒退役，普通 final 仍不完成持久 Task。

| 最终验证范围 | Windows | Linux |
| --- | --- | --- |
| Contracts lib | 226 通过 | 226 通过 |
| Core lib | 168 通过 | 168 通过 |
| Runtime lib | 625 通过、1 忽略 | 627 通过、1 忽略 |
| 定向 Runtime 集成 | 20 通过 | 20 通过 |
| Compose 权威/事实通道 | 5 通过 | 5 通过 |
| Conformance 与依赖边界 | 8 通过 | 8 通过 |

Windows Clippy 对 Contracts/Core/Runtime 执行 `--lib -- -D warnings` 通过；改动文件 rustfmt 检查通过。首次新增诊断错误接受 `../escape` 的失败已修正为保守省略非标准目标；原日志保留。随后溢出测试使用的字符串实际仍在上限内，修正测试输入为确实超限的编码字符串，未降低生产断言或提高容量。v2 已通过的 Contracts/Core 未重复计数，v3 只继续验证 Runtime 与后续边界。

新 Linux Native SHA：`61cc2934517db43f6676bc4d4094d26e850e1166cd182d8658fbb60c49558c6f`。真实 CLI/Core 的 localhost 合成模型 **10 请求、供应商 0 调用**，覆盖：错投角色→正确 CAS→跨工具拒绝→允许的工作→最终 checkpoint→宿主新增精确授权→同 Task 冷恢复→新授权生效。旧操作未重放，原拒绝结果保留，错误字段提示无残留；这是合成机制证明，不是供应商质量或真实 quota 恢复。

完整读取/实现了新的 Core 反馈模块及本次新增回归；对既有 Kernel、事实契约、ExecutionState、近期观察、授权调用链及直接测试做定向读取。未做全仓逐文件审查或完整 workspace CI。

## 真实本地中转对比

新 identity：`tb135-permission-feedback-live-pair-20261022`。同一提示、初始文件 SHA、写权限（仅 allowed.txt/result.json，进程授权为 0）、模型 gpt-6-luna/Responses/max/priority、每组 12 决策与一个全局 32 转发/2M 输入/524288 输出账本。顺序为 baseline→fixed：baseline 使用 TB134 冻结 ELF，fixed 使用本次新 ELF；两组都是新 Task，未重启旧窗口或注入评测反馈。

| 观测 | 对照 | 修复 |
| --- | ---: | ---: |
| 模型决策 / gateway 转发 | 12 / 12 | 11 / 11 |
| 工具结果 | 19 | 21 |
| 权限拒绝 | 1 | 1 |
| 额外 schema 错误 | 0 | 1 |
| tool+canonical JSON 额外重复 | 6 | 6 |
| 同一请求目标换工具再被拒绝 | 0 | 0 |
| 已知输入（含缓存） | 102,599 | 90,008 |
| 其中 cached input | 4,608 | 8,448 |
| 已知输出 | 8,963 | 7,864 |
| relay 重试 / unknown | 0 / 0 | 0 / 0 |
| 时长（秒） | 150.42 | 130.59 |

两组均保持 README 原字节、完成允许的文本改动并提交准确的授权阻塞 JSON，Native exit 3 与有效最终 checkpoint 保留，Task awaiting_operator_review，未虚称持久完成。修复组的新拒绝正文进入 **8** 个后续真实请求。角色纠正与跨工具重复拒绝提示本次真实命中均为 0；这些分支的覆盖来自前述合成 Native/集成验证。

**尚未证明实际重复消耗下降。** 精确额外重复仍均为 6，主要是 fs.list/fs.read，包含修改前后的合理核对；工具总数增加，修复组还出现一次 source_paths 超限并自行纠正。模型轮次、输入、输出、时间在这一对中较低，但仅一组固定顺序样本且缓存和模型决策不同，不能归因为修复或推广为稳定降费/性能提升。供应商内部 tries/发票未验证，relay 默认价格不作为费用证据。

额外字节审计发现：初始 fixture 是 CRLF；对照组使用保留行尾的 edit.patch，最终 allowed.txt 为 CRLF，修复组为 LF。原 harness 使用 `read_text()`，因此其文本检查会归一化换行；严格 LF 字节检查为对照 false、修复 true。该差异在独立审计中保留，未覆盖原运行结论，也未改变编辑工具既有 EOL 策略。后续字节要求应独立声明和按 bytes 验收，不能把文本匹配称为精确字节匹配。

23 准入/23 终态及 logical_request_index/chain/链接全部核对，unknown 为 0。Gateway EXE/config/GUI SHA 与进程起止一致：True。历史所有付费窗口与 unknown 独立保留；本轮没有真实供应商 quota 暂停恢复。

## 交付与剩余范围

相对 TB134 的 711 项源清单，7 项修改（含测试）、2 项新增，704 项原字节不变，冻结 713 项。本轮检查了 TB134 的 207 项冻结证据 SHA。文档入口只新增本次条目；源码、ELF、账本和捕获均在 target 外。

模型首次选错工具、超过公布参数限制、反复核对已知信息仍需更广泛轨迹研究；当前不会自动裁剪载荷、硬拦合法复查或把旧权限拒绝当永久授权结论。此前 Linux 清理间歇失败的根因，以及原评测宿主 TB132 冻结 import/启动准入问题，未在本切片扩张处理。

- [完整审计](../../experiment-evidence/tb135-refusal-feedback-repair-20261022/FINAL_REPAIR_AUDIT.json)
- [真实对比与逐组原件](../../experiment-evidence/tb135-refusal-feedback-repair-20261022/live-comparison.json)
- [新 Native 合成机制证明](../../experiment-evidence/tb135-refusal-feedback-repair-20261022/native-proof/summary.json)
- [源码变化与冻结来源](../../experiment-evidence/tb135-refusal-feedback-repair-20261022/source-delta.json)

两个开发样例均已终态，未创建自动监督或付费后继。
