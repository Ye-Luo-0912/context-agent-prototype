# 执行结果与证据重用算法修复（2026-10-18，本地无供应商调用）

状态：`LOCAL_EXECUTION_ALGORITHM_REPAIR_VALIDATED`。本次修复已接入生产路径并通过双平台Runtime全包验证；未启动付费窗口，不能宣称新的原题成绩或真实重复率。仅改变5个Runtime文件，其余517份TB97 Rust/Cargo源码保持。系统/业务提示文字没有增加；原审批、任务完成权限、预算和重试配置未改变。

## 故障、根因和修复

TB97原轨迹有324次同版本/同行范围成功读取额外重复，其中205次原motive为checked-fresh、42次为body-visible-current、71次为needs-revalidation、6次为protocol-checkpoint-body-missing。这些类别是观察证据，不代表全部重复都有相同原因。原裁判两项失败（迁移期hard failures、姓名case/accent语义）仍是真实业务缺陷，不可由Runtime测试替代。

1. **执行状态错误地沿用API成功。** Context之前已区分API与子进程结果，但Runtime的ExecutionState主路径仍用output.ok推进、解除命令失败与记验证结果；is_command_tool还没有process.session。因而成功poll返回exit1时不会记执行失败，运行中的poll也可能被作为成功执行处理。新execution_result以受信native process facts给出成功/失败/未完成三态；只有自然退出0、success=true且输出完成才确认成功。运行中和未排空成功输出不能解除旧失败或产生新失败；停止、超时、取消不构成自然成功。原API回执保留，执行账本及verification推进使用执行真值。process.session纳入既有命令失败账本，没有新任务权威。
2. **失败命令跳过正文缓存失效。** record_protocol_body原本在!output.ok时提前return，但失败命令也可能已经写过文件。现在先按可信mutation footprint失效/挂起，再决定是否保存成功读取正文。未知写只挂起，原版本经真实重验证可恢复，变化版本不可复活；未放松unknown副作用重放边界。
3. **正文替换只有新近程度，容易被一次扫描挤掉工作内容。** 在相同四席位/32KiB聚合、16KiB单窗限制内，重组现有协议正文时优先保留任务验证源，再从最近128个frame steps识别反复使用的精确当前窗口，最多使用现有席位的一半，其余保留给新证据。窗口键包含版本、range和完整性；频率随有界观察区间淘汰，不能把旧版本、其他range或错误观察算成可用正文。此为正文驻留/替换算法，未添加任何系统提示、业务引导或纠错段落。

相关生产路径：actor/tools.rs收到完成结果→observe_persistable_tool→ExecutionState::observe_tool_inner；同一完成路径调用ActiveTurn::record_protocol_body；BeforeModel组装通过rehydrated_protocol_bodies应用新替换策略。Core审批/operation/effect提交和TaskAnchor完成权威保持原接线。

## 可复现的修前失败与修后验证

- session_failure_is_execution_debt_even_when_poll_api_succeeds：修前exit1的成功poll产生0条失败债务，断言期望1而失败；修后正确记债务，随后running观察不能清除它，也不凭空产生新失败。
- repeated_current_window_survives_a_scan_without_growing_body_budget：修前热点窗口被8个一次性文件挤出，首项是scan-7；修后热点窗口留下，最新扫描窗口也保留，总席位不变；将当前版本改为v2后v1正文不再入选。
- execution_result_requires_natural_complete_child_success：覆盖running、未排空、自然成功、非零退出、stop/cancel/timeout、缺失exit，以及伪造普通metadata不能覆盖API失败。
- failed_opaque_execution_suspends_cached_body_until_revalidation：失败未知写后旧正文不能无证明回注；相同版本重验证可恢复，不同版本不可恢复。

完整受影响包命令：`cargo test --offline --locked -j2 -p agent-runtime -- --test-threads=2`。Windows GNU 963 passed/0 failed/2 ignored；Linux 965 passed/0 failed/2 ignored，各23个测试组，含Actor生产接线、Turn、检查点恢复、完成门、输入预算和doc-tests。两项ignored为既有TB70冻结输入用例与F12 endurance free-lane用例，未新增跳过。

`cargo clippy --offline --locked -j2 -p agent-runtime --all-targets -- -D warnings`通过；`cargo check --offline --locked -j2 --workspace`通过；`cargo fmt --all -- --check`通过。Linux使用既有固定builder镜像、network=none、source只读，原生命令/脚本夹具；没有供应商调用或候选应用探针。这些是Runtime全包测试与全工作区编译，不是全工作区重跑测试、远端CI、Windows MSVC或全部features认证。

## 完成语义与剩余限制

持久Task在OperatorClosureOnly下仍需显式operator关闭；普通final、成功子进程或计划勾选都不生成完成权威。该策略本身不属于这次需要绕过的缺陷。上述修复让执行失败、未完成和可用证据正确进入既有决策循环，不能保证模型以后不再重复已经可见的内容。artifact重复页、业务实现质量和真实收敛仍需独立观察；本轮没有新的付费实测，所以不报告下降后的真实重复率，也不把算法夹具结果当原题通过。

TB97原退出approval_denied还包含第387轮畸形argv被拒绝和第399轮验证SyntaxError，不能把该退出状态当作两项业务失败的唯一根因。本轮没有把业务candidate人工改好，也没有放松Core授权或注入新提示来掩盖失败。

三轮3008份冻结捕获重新逐SHA核对，manifest与provider receipts保持。旧TB95四笔unknown、第190笔TB97 unknown及.NET意外live费用缺口保留，不冲销、不重放；未创建监督或付费后继。共享工作树原改动、分支main与HEAD未重置/暂存/提交。

审查覆盖：完整读取并核对所改算法判断与直接接线、相关契约和必要测试；其他函数和仓库只作局部检索，没有宣称全仓源码审查。证据目录target/tb98-execution-algorithm-repair-20261018：before快照、两份修前失败log、source-delta.patch、final-source-manifest.json、双平台log/summary、Linux命令receipt、Clippy/check log和frozen-integrity.json。供应商调用0；未修改任何旧冻结报告或结果。
