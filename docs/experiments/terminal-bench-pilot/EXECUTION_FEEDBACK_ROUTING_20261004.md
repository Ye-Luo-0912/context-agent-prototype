# 执行质量反馈与验证来源接线

2026-10-04，用户在准备阶段停滞修复完成后要求继续。本片针对剩余同版重读与验证闭环接线完成离线实现；原 TB69 的业务候选、题包、裁判、账本和失败证据保持，供应商调用为0。

## 实际发现

TB69 原轨迹 seq77 首读 `api/db.py` L1–36，seq102 的下一请求 ACK 完整覆盖同 path/revision/范围，seq110 再读完全相同版本、范围和正文，seq111 已记 `redundant_evidence`。Runtime 的 `fs_read_motive=body-visible-current` 只在 metadata；TurnFrame 的协议工具消息只发送 model_content，下一模型请求缺少这项精确反馈。config 的 seq60→102→114 是另一独立样本。73次成功读取中的26个 BodyVisibleCurrent 动机不等于26次全部无效；新范围、重验证和当前正文缺失各自区分。

TB69 seq1270 的 `task.manage` 参数同时含合法 `base_anchor_revision` 和多余 `base_revision`。公开 schema 没有禁止额外字段，Core 准入后才由 deny_unknown_fields parser 拒绝；文本分类因包含 base_revision 而标成 stale_revision，提示重读文件。模型提出的数据库为空、迁移缺失及路由需验证等 open loops 未进入持久进度。

独立生产审查还发现：verifier source lease 以 verification revision 记录，BeforeModel 和 GC roots 两处却以完整 anchor revision 查询。仅记录计划进度的 CAS 会升 anchor revision、保留 verification revision，导致仍需使用的具体验证来源丢失。这个问题已真实离线复现，但本窗TB69没有可信recipe或成功progress CAS，不能据此解释它。

## 生产实现

1. PromptAssembler 从最终 retained TurnFrame 提取成功、完整、精确身份/范围且已 ACK 可见的读取事实，放入 user-role 的有界 JSON。最多2条、总计1024字符，不复制正文，不进入System，也不保证当前请求仍有正文。只有 BodyVisibleCurrent 产生历史重复说明；新范围、新版本、NeedsRevalidation、CheckedFresh、缺字段或截断均不作重复证明。原ToolOutput正文、SHA、broker额度与范围证明不改，读取仍由显式工具调用和Core决定。
2. 反馈是可省略的运行期投影。Context仍得到原正文预算；最小保留交换判断不计可选反馈；最终发送超限时先省略反馈再裁正文/schema。组装器记录自身生成块的类型化index，省略不扫描文件正文标签。循环重组、settlement撤销和两种counterfactual使用同一开关。ModelStarted费用分层直接读最终input与对应stats，避免重新组装加回被省略的块。
3. task.manage schema 增加 additionalProperties:false，与既有 parser 一致。额外字段由Core在派发前按SchemaMismatch拒绝；模型收到正确参数形状后显式再次提出CAS。真实版本过期、目标/约束不可修改、计划文本不产生可信验证及普通final不完成的边界保持。
4. 两处 verifier-source 查询使用 task.anchor.verification_revision。仅更新计划不丢仍需验证的source；不再需要验证或真实authority basis变化时，旧source释放，不永久pin，也不复活旧证明。

原 typed_verifications=0 不是验证结果丢失：原 `/app` 根目录仅api和entrypoint，没有可发现的可信项目recipe；process.run的预派发归因是Opaque、VerificationReuse::None。语法检查、curl、自写脚本或exit0只能提供操作观察。本片没有把它们升级成业务proof，没有增加隐藏裁判循环或自动完成政策。

## RED 与 GREEN

- 成功读取：真实Builtin/Core/SimpleContext产生ACK之后，后续ModelRequest缺少反馈，行为断言RED；最终回归完整收尾后检查四次请求，首读与新范围不误判，同范围已曝光事实可见，原正文逐字不变。
- task.manage：真实Core→Actor回归在修复前得到StaleRevision而非SchemaMismatch；修复后参数拒绝不派发，正确CAS恰一次，真实stale与goal/constraints额外字段仍拒绝。
- source affinity：无泛化Verify role的真实Actor回归，修复前进度CAS之后具体source丢失；修复后检查对应模型请求的GC roots、host显式unload后的重载、not-due释放及basis变化不复活。
- 可选反馈预算：独立复核发现初版预扣会挤掉必需正文。真实查询边界 `B=5515/F=92/R=5515` 下旧查询只给5423；另将发送限设为无反馈实际成本2405，旧逻辑删除必需sentinel。两条均可靠RED，修复后GREEN。sentinel正文包含反馈标签，证明不会按标签误删；费用分层与真实发送内容一致。

初版脚本模型在complete内断言反馈缺失造成panic与外层等待；最终检查移到正常TurnCompleted/shutdown后，不将fixture panic冒称另一个现场停滞原因。两个source测试中间GREEN失败分别误取收尾GC roots及误要求未重载source已经在loaded-catalog roots，已经纠正。预算费用断言初版多计27tokens，是把current_state_frame的WORKING SET STATE user sidecar混入historical_context；已按实际层修正。失败日志保持，验收以final-v2日志为准。

最终已执行：

- 新增四个integration targets：Windows7/7、Linux7/7通过。
- Linux `cargo test --offline -j 2 -p agent-runtime -p tool-runtime --no-fail-fast`：exit0，21个harness结果段汇总1168通过、2忽略；包括子harness，非unique测试计数。原恢复、权限、final-pack、settlement、压力GC与工具回归通过。
- task.manage既有单测5/5、读取反馈prompt单测3/3通过。
- Windows与Linux两包all-targets严格Clippy均通过。全仓fmt check、diff check已通过，仅既有relay CRLF提示。

相关日志在 `target/execution-feedback-final-v2-green-20261004.log`、`target/execution-feedback-windows-tests-20261004.log`、`target/execution-feedback-linux-full-tests-20261004.log` 和两份execution-feedback-clippy日志。`python -B scripts/doc_consistency.py` 已通过（13份live文档）。

## 验收限制

本片证明一般执行反馈与验证来源接线，未证明真实模型必然减少重读或已经完成在线迁移；TB69的具体历史阻塞点与原reward0保持。没有放宽Core审批/effect/恢复权威、OperatorClosureOnly、必要证据完整性或原题断言。本地受影响模块通过不等于全workspace或远端CI通过，未暂存/提交共享改动。

只读复核TB69最终12份证据SHA全部匹配，监督仍PAUSED；没有旧恢复、未知预约清账、人工候选或新付费窗口。机器可读回执见 [EXECUTION_FEEDBACK_ROUTING_20261004.json](EXECUTION_FEEDBACK_ROUTING_20261004.json)。
