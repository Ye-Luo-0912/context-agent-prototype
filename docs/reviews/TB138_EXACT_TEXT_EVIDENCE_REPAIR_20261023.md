# TB138 精确文本证据根因修复与验证

实验执行：2026-10-22；交付审计：2026-10-23（Asia/Shanghai）。选定任务：继续定位并修复通用 Agent 执行中的信息缺失。本轮接续 TB137，修复文件读取与编辑回执的证据保真问题，保留精确替换、审批和完成语义。

## 已复现的根因

1. **长行被静默截断。** `edit_echo` 原来只取每行前 120 个字符。把 300 个相同前缀之后的 `OLD` 改为 `NEW`，成功回执完全看不到改动，也没有行内截断标记；`edit.patch` 同时声称 `this echo is final, no re-read needed`。预览范围与文字承诺不一致。新增回归在旧实现上失败，修复后通过。
2. **行尾样式不能说明文件末尾是否有换行。** `first\nlast` 与 `first\nlast\n` 的原读取正文均显示两行、`line_ending=lf`。revision 不同，但摘要无法直接说明 EOF 差异；必须另行取得原始字节才能判断。新增回归在旧实现上失败，修复后通过。
3. **回执格式化会删除真实尾随空格。** 编辑预览末尾的 `.trim_end()` 把格式换行与文件最后一行中的空格一起去掉。本轮改为仅去除预览格式的末尾 LF，真实空格保持。

TB137 旧模型误生成双 LF 时，旧回执已经显示第二个空行。该次模型漏看可见证据是独立问题，不能追溯归因为本轮发现的静默截断或 EOF 缺失。本轮也不通过自动删空行、trim 文件或宽松匹配来隐藏错误。

## 实现与实际接线

- [`TextShape` 与 `edit_echo`](../../crates/tool-runtime/src/tools/mod.rs)：按同一 UTF-8 内容版本计算字节数、行数、EOF 类型和末尾连续换行数。EOF 区分 `none/lf/crlf/cr`；连续换行按 CRLF、LF、CR 物理标记计数，CRLF 计一次。行数沿用现有 `str::lines()` 语义。长行使用原有有界首尾保留器，明确标记 `line middle omitted`；中间内容仍可能省略，不承诺展示每个改动字符。
- [`fs.read` / `fs.write`](../../crates/tool-runtime/src/tools/fs.rs)：把 `text_bytes/eof/trailing_newlines` 放入模型可见正文及元数据；写入回执同时返回 revision。读取页预算预先扣除新增头部，既有正文上限保持。局部读取仍只声明实际交付范围；EOF 信息不会把局部页变成完整正文。缓存按原 revision 和页键复用，文件末尾变更后重新生成。
- [`edit.replace`](../../crates/tool-runtime/src/tools/edit.rs)：返回同版本精确结构及诚实的有界预览，保留真实尾随空格。
- [`edit.patch`](../../crates/tool-runtime/src/tools/patch.rs)：每个输入文件的 revision 和精确结构按 `files[]` 索引保留在预览之外，无变化调用也返回结构；明确预览不是任务验证。最多 16 文件的全部清单保留，预览按剩余额度缩小，原 1200 字符预览上限和 2400 字符批量正文验收上限保持。

相对 TB137 的 714 项源清单，本轮修改 4 个已有 tool-runtime 文件，新增 [`text_shape_feedback.rs`](../../crates/agent-runtime/tests/text_shape_feedback.rs) 集成测试，得到 715 项源清单；710 项原字节保持。Core、Runtime 生产编排、文件精确匹配与既有 EOL 归一化代码保持。没有新增授权、自动重放或 Task 完成判据。

## 验证范围与失败记录

| 最终检查 | Windows | Linux |
| --- | ---: | ---: |
| tool-runtime 库 | 377 通过，1 忽略 | 377 通过，1 忽略 |
| Runtime 库 | 627 通过，1 忽略 | 629 通过，1 忽略 |
| Runtime 定向集成 | 20 通过 | 20 通过 |
| Compose 事实/读取权限边界 | 5 通过 | 5 通过 |
| Conformance | 8 通过 | 8 通过 |

Windows 的 tool-runtime、Runtime 全目标 Clippy `-D warnings` 通过。最终选定文件格式检查、差异空白检查及现行文档检查通过。具体命令、平台容器和退出码保存在 [机器审计](../../experiment-evidence/tb138-exact-text-evidence-repair-20261022/FINAL_REPAIR_AUDIT.json)；没有把定向检查称作全仓 CI。

Runtime 新集成测试通过真实 Actor/Core/Builtin 路径完成 7 次脚本模型请求、8 个工具结果：错误补丁产生双 LF，下一请求能看到结构值；模型按回执 revision 提交精确修正；fs.write 无末尾换行、edit.replace 长行末尾修改、局部读取均进入实际请求。最终文件字节核对通过，verification 列表没有凭空产生 PASS，Task 未被普通 final 完成。

实际旧、新 Native CLI 合计 **12 个合成请求、供应商 0 调用**。同一组动作覆盖 EOF、故意保留双 LF、长行后缀替换以及 16 文件不同结尾。两版最终 18 个文件的 SHA 完全相同；新版结构及截断标记进入模型请求，旧版缺少相应信息。两版均正常退出、checkpoint 校验通过、Task 留待 operator review。这证明接线和本组动作的字节行为保持，脚本模型不证明自主决策质量。

初始失败完整保留：

- 两个缺陷回归在修改前失败，日志为 `before-long-echo.log`、`before-eof.log`；对应修复后定向回归及最终库检查通过。
- Windows 首次默认并发运行出现两个既有 supervision 清理测试的 `tree helper timed out`，结果为 375 通过、2 失败、1 忽略；同源以 `--test-threads=4` 重跑，377 通过、1 忽略。未修改 supervision，尚未确定超时根因，不能宣称进程清理间歇问题已经修复。
- Linux 首轮前三组通过后，检查脚本错误指定不存在的 Compose `native` 测试目标而停止；纠正为现有事实/读取权限目标后完成后两组，没有改动生产代码或削弱测试断言。

本轮完整核对四个文件的新增差异和新增测试，并定向读取读取分页、缓存、精确匹配、预览及直接反馈调用路径。没有完整逐行审查四个大型源文件的全部无关功能，也未做全仓源码审查。

## 四个真实模型样例

新 identity：`tb138-eof-evidence-live-pairs-20261022`。旧版为 TB137 ELF，新版为本次冻结 ELF。两组配对均要求仅用 edit.patch 将两个文件改成精确的 `head\nready\n`；一个初始文件带末尾 LF、另一个不带，第二对交换文件分配，并调换运行顺序为 baseline-a、fixed-a、fixed-b、baseline-b。每对初始字节相同，最终验收直接比较 bytes，不做换行或空白归一化。

配置保持 gpt-6-luna、Responses、max、requested priority、既有 8317 本地路线；每组 12 决策，共享上限 56 转发、2M 输入、524288 输出、全局 4 次/单请求 1 次重试。仅授予 work/ 写权限、单次内容 4096 字节、进程授权 0；用户提示禁止 fs.write、外部进程和网络。没有向运行中模型注入评测反馈或手工修复候选。

| 样例 | 模型决策 | 工具结果 | 精确额外重复 | 新 EOF 证据进入请求数 | 字节验收 |
| --- | ---: | ---: | ---: | ---: | --- |
| baseline-a | 4 | 4 | 0 | 0 | 未通过，a.txt 少末尾 LF |
| fixed-a | 5 | 7 | 2 | 3 | 通过 |
| fixed-b | 5 | 7 | 2 | 3 | 通过 |
| baseline-b | 6 | 7 | 2 | 0 | 通过 |

合计结果：

| 指标 | 对照，两次 | 修复，两次 |
| --- | ---: | ---: |
| 场景通过 | 1/2 | 2/2 |
| 模型决策 | 10 | 10 |
| 工具结果 | 11 | 14 |
| 精确额外重复 | 2 | 4 |
| 此前请求已可见完整正文的读取 | 2 | 0 |
| 上报输入，含缓存 | 39,484 | 35,709 |
| 其中 cached input | 2,176 | 4,352 |
| 上报输出 | 3,287 | 2,012 |

新版两次精确字节验收通过，新增 EOF 信息实际进入 6 份后续请求。模型轮次没有降低，工具调用与精确重复计数增加；后者可以包含修改后合理复核，不能全部当作浪费。本轮支持反馈信息补全及该小样例质量改善，不证明长期任务整体成功率、稳定降低重复或费用因果。请求层上报 token 也不等于供应商账单或缓存因果收益。

共 **20 次转发，0 次 relay 重试，0 次用量未知**。准入/终态逐笔闭合，logical/chain 关系核对通过；上报输入 75,193、输出 5,299。Gateway 三份文件 SHA 及进程起止一致。四个 Native 全部正常退出、checkpoint 有效，持久 Task 均为 `awaiting_operator_review`、`task_completed=false`；正常退出不代替字节验收。没有核实 gateway 内部尝试次数或供应商账单。

## 交付与保留限制

- [机器审计](../../experiment-evidence/tb138-exact-text-evidence-repair-20261022/FINAL_REPAIR_AUDIT.json)、[逐组真实结果](../../experiment-evidence/tb138-exact-text-evidence-repair-20261022/live-comparison.json)、[Native 对照](../../experiment-evidence/tb138-exact-text-evidence-repair-20261022/native-proof/summary.json)。
- [源变化清单](../../experiment-evidence/tb138-exact-text-evidence-repair-20261022/source-delta.json)、[最终封存](../../experiment-evidence/tb138-exact-text-evidence-repair-20261022/FINAL_SEAL.json)。新版 ELF SHA：`e4e3100e5cf61f60940f9b69e2498780df83cbb75f7a936b784f3b58aad850c1`。
- 上一阶段 [TB137 批量拒绝范围修复](TB137_BATCH_REFUSAL_SCOPE_REPAIR_20261022.md) 的 391 项冻结证据核对保持，其中 4 次历史 unknown 及预留原样保留。本次 0 unknown 不消除历史 unknown。

修改留在共享工作树，未暂存或提交。本轮没有原题原裁判复测、自动监督或付费后继。仍需区分模型漏看已有信息、完整正文确实缺失和合理复核；本轮已修复确定的反馈缺陷，不承诺模型从此不会写错文件、不会重复读取，也不把未定位的进程清理超时列为已解决。
