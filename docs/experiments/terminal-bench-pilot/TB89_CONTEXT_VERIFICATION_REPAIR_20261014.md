# TB89 上下文与验证闭环查因及仓库修复（2026-10-14）

状态：IMPLEMENTED_LOCAL_VALIDATED_SUPPLIER0。本次修复仓库机制并完成双平台本地验收，供应商请求0；原TB89 reward0、18项中13通过/5失败保持冻结。未手修原候选、恢复原Task、追加付费窗或监督。

344份实际逻辑请求逐JSON/SHA/Task/Run在本地核验，setval在226份公开输入出现；这不支持“整个序列逻辑被GC丢失”，也不证明每份都有完整、当前迁移程序。初次生成脚本的typed fs.write seq476（20740字节）经本地AST检查，序列校准仅在initialize中，CDC的_upsert_row、_apply_row_event、replicate没有setval。这是初始版本的静态分析，未冒称重建所有最终版本。原dump与裁判日志独立证实，最终序列57698/34358/1037287生成的下一用户/商品/订单ID均与已迁移行冲突。初始化检查没有形成最终状态下通过的独立写入验证。

325份检查图中，267份省略后排检查；最终第三项从未进入图。生产renderer先显示前排长描述、源码摘要、启动元数据，超预算后直接break；源码组也一直取第一组。另一方面，失败并非全被隐藏：第337至343轮七份输入明确保留api_ok=true但子进程exit1/success=false，模型仍普通final结束。因此不能把全部原因归于packing；工作区源码current不代表数据库/部署状态验收，验证失败与未运行范围也需要明确闭环处理。

| 修复 | 生产接线与边界 |
| --- | --- |
| 全部检查先获得摘要与范围提示 | 原1536字符、最多6项预算不变；ID、调用状态、源码current、world epoch先呈现。范围提示按序列化长度公平分配并标注partial，完整描述/摘要/启动细节只用余量，不再藏掉后排检查。 |
| 显式验证缺口 | failed/unobserved/incomplete、exit0_only、external_state_current=unknown；提案和进程成功不产生业务PASS或完成债务。 |
| 关联源码公平选择 | 对需调用后续观察的检查轮换一组原有双源码；hash重验证和Context材料化使用同轮选择，不新增读取权限、hash额度或正文预算。 |
| 会话依据保持启动版本 | poll沿用原start_operation_id、检查定义及启动source_versions，不拿后来源码重标旧子进程。本风险在定向回归复现，付费轨迹未观察到同会话版本替换，不冒充已证实的本轮根因。 |
| 默认验证策略 | 保持既有八句限制；数据/状态变化会使旧检查过时，相关且获授权时对最终切换/独立恢复后的消费者执行写入和读回；失败应修复重验或报告未解决。Core审批、effect、恢复及OperatorClosureOnly政策保持。 |

实现位于crates/agent-runtime/src/prompt.rs的render_validation_checks、execution/validation.rs的validation_source_paths与associate_validation_check、Actor重验证/材料化直接调用方和crates/agent-contracts/src/context.rs默认策略。回归位于validation_projection_tests.rs、execution/validation.rs、agent-tui/tests/native_fact_channel.rs。共修改7份当前源码，保留所有先前未提交改动。

| 实际检查 | Windows | Linux |
| --- | ---: | ---: |
| Contracts / Core单元 | 212 / 163通过 | 212 / 163通过 |
| Runtime单元 | 519通过，1既有忽略 | 521通过，1既有忽略 |
| Native→Core→broker→本地HTTP | 8通过 | 8通过 |
| Conformance | 16单元及11/5/3集成通过 | 16单元及11/5/3集成通过 |
| Clippy四package/all-targets | 零warning | 零warning |

fmt通过。Linux使用既有固定Debian12 builder、源码只读、network=none；Clippy复用既有同版工具链只读挂载，无新安装。扩展Native回归有21次seed及2次同fixture Task/新Run恢复后的真实HTTP请求；长上下文压力、六项同时可见、最后一项失败、源码更新失效、字段修复提示和普通final不结束持久Task均已核。fixture报告的70000 output仅制造packing压力；本地脚本不证明真实付费模型会选择正确验证，也不是PostgreSQL业务通过或降本证据。

先定向复现后排行丢失与poll源码依据丢失。首次过滤器0测试、fixture路径不匹配、usize接线编译、策略超过八句、test-only Clippy风格问题均保留记录，最终没有放宽边界使检查通过。

逐SHA核350份旧报告、523份原冻结源码副本、811份原capture文件及其源文件、原ELF与plan保持。原FINAL_AUDITED及停止回执不覆写，旧未知不冲销、不重放。提案、当前源码、启动标签或exit0仍不足以证明最终数据、加载版本或持续覆盖。修后原题业务未付费复测，不从局部验收推定全题质量或因果降本。

脱敏轨迹分析、逐命令回执、源码前后SHA及实施diff位于target/tb89-context-verification-repair-20261014和同名JSON。本次完整读取所改方法、直接契约/调用和必要测试，其他大文件局部读取；无全仓审计声明。未输出/上传私有请求正文或密文，未解密hidden reasoning；更早独立隐私事件记录保持。
