# TB192：单次模型输出上限的有界恢复

**2026-11-03已实现并完成免费定向验收。** 模型单次输出达到上限后，Runtime现在保留同一Task和已接受的工作，要求下一次决策使用小块完整输出。截断响应中的工具调用不进入派发队列；连续触顶、恢复次数耗尽或原决策/token/时限预算不足时停止。实际Native的3个本地上游场景通过，供应商推理调用0；这不改变TB191的原reward0或证明原题业务已经成功。

## 问题与公开实现

TB191最后一次上游HTTP200/response.incomplete明确报告max_output_tokens。原Provider虽然支持ModelOutputLimit，严格中转的HTTP502只进入普通Transport；即使Runtime增加继续分支，中转仍会因usage_unknown锁住后续请求。两层均需要生产接线，不能只增加“继续”提示。

其他agent同样遇到输出截断，不能假定它们总能自动处理。Claude Code的[官方错误文档](https://code.claude.com/docs/en/errors#response-exceeded-the-output-token-maximum)说明这类上限，并建议交互式continue、适当配置上限以及分块输出。OpenAI的[推理模型文档](https://developers.openai.com/api/docs/guides/reasoning#allocating-space-for-reasoning)明确要求识别incomplete/max_output_tokens，也说明可能在可见回答之前耗尽输出额度。OpenCode issue只作为用户报告线索，没有据其证明所有版本都已自动恢复。

本项目采用在原预算内重新决策的办法：继续原目标，生成更小但完整的下一步；不拼接或补猜不完整工具参数，不重复已接受的工具工作。

## 实现与生产接线

- Provider仅在配置的严格中转端点返回唯一且匹配的502/usage_unknown/max_output_tokens以及buffered_new_decision_v1恢复信号时，映射到ModelOutputLimit。该信号不设置同请求transport retry授权；错误状态、其他原因、重复诊断或未启用严格中转仍按原失败处理。直接供应商SSE输出上限沿用既有类型化识别。
- RuntimeActor先记录失败模型请求的已知/未知用量，再在同一回合重新装箱。ExecutionState保存最多连续3次、每Task累计8次恢复额度；每次新决策继续消耗原round/autonomous budget，原时限与Core权限继续生效。新的受信任固定反馈被计入实际提示预算，建议小调用/小补丁并观察后继续。
- 一次成功响应清除连续触顶状态，累计次数不退还。检查点保存恢复历史并兼容旧的空状态；取消后仍保留已用额度，同一实例恢复较旧检查点会合并现有花费，不能通过回退领取新额度。
- 中转只在已完全缓冲、未向Native交付正文、无服务端工具副作用的function-inference边界允许新决策。旧请求input的规范化SHA保留，改metadata不算新输入；旧截断输入以后也不能重放。恢复必须先有持久准入/终态记录，并继续占用旧unknown预留及原总请求/token/费用上限。
- 新鲜长程profile通过fixed_policy和共用relay builder启用最多8次恢复，GLM-5.3-Flash/max/default、65536单次输出、460转发/400决策、16M输入/3276800输出与原时限保持。其他旧调用默认0；旧账本缺省0兼容读取，账本检查仍为证据用途，may_resume=false。

直接改动位置为[Provider](../../crates/provider-openai/src/lib.rs)、[Actor失败处理](../../crates/agent-runtime/src/actor/tools.rs)、[提示装箱](../../crates/agent-runtime/src/actor/model.rs)、[恢复预算](../../crates/agent-runtime/src/execution/output_limit.rs)、[状态与校验](../../crates/agent-runtime/src/execution/state.rs)、[检查点恢复](../../crates/agent-runtime/src/actor/restore.rs)、[检查点债务](../../crates/agent-runtime/src/checkpoint.rs)、[严格中转](../../scripts/terminal_bench_pilot/credential_relay.py)与[生产profile builder](../../scripts/terminal_bench_pilot/run_autonomous_e2e.py)。

## 已执行验证

本次为问题导向的局部读取，覆盖上述生产路径、直接调用方与必要契约/测试；不是仓库全量审查。没有运行全部单元或双平台全套。命令均在共享工作树执行；Rust使用compact_cargo的offline/locked与局部构建缓存。

| 验证 | 真实命令/范围 | 结果 |
| --- | --- | --- |
| Actor/Core恢复 | python -B scripts/compact_cargo.py test -p agent-runtime --test model_output_limit_recovery | 4 passed；同Task保留旧工作、丢弃半截调用、原轮数边界、取消及旧检查点回退 |
| ExecutionState校验 | python -B scripts/compact_cargo.py test -p agent-runtime --lib execution::output_limit | 2 passed；累计/连续次数、序列化、非法检查点和旧空状态 |
| Provider终态/信号 | python -B scripts/compact_cargo.py test -p provider-openai --lib diagnostics::tests:: | 9 passed；启用/不启用与缺失恢复信号、错误/重复诊断及原wire预算 |
| 中转及profile相关Python | output_limit_recovery、retry_gate、attempt_ledger、incomplete_usage_snapshot、autonomous_e2e、magpie_glm_max_profile六模块 | 75 passed、1平台skip；5项新恢复测试，含旧输入/metadata重放拒绝、有限次数、旧/其他错误fence、终态fsync失败、原profile额度 |
| 实际Linux Native+严格中转 | native_recovery_probe.py --run-id r2 --binary-dir binaries-r2 | 3场景、9fake请求、2真实工具，供应商0 |
| 严格Clippy | python -B scripts/compact_cargo.py clippy -p agent-runtime -p provider-openai --lib -- -D warnings；另恢复Actor测试目标 | passed |
| 局部格式/文档 | rustfmt --check --edition 2024 --config skip_children=true，10个本次Rust文件；python -B scripts/doc_consistency.py | passed，文档检查仅验证结构/链接 |

[Actor初始回归](../../experiment-evidence/tb192-output-limit-recovery-20261103/actor-red.log)先在TurnCompleted断言失败；初轮接线后[取消回归](../../experiment-evidence/tb192-output-limit-recovery-20261103/actor-green.log)又确认额度未持久化。修复后[4项最终Actor回归](../../experiment-evidence/tb192-output-limit-recovery-20261103/actor-budget-final.log)通过，[2项状态单元](../../experiment-evidence/tb192-output-limit-recovery-20261103/recovery-selected-tests.log)通过。初轮实际Native仍因中转unknown fence失败，原[失败日志](../../experiment-evidence/tb192-output-limit-recovery-20261103/native-recovery-r1.log)保留；补齐中转后使用新二进制r2通过。

Python第一次六模块命令从scripts/tests启动，导致profile模块无法导入scripts.tests，其余71项passed/1skip；没有生产代码失败。仅该未成功导入模块改从仓库根执行，4项通过。[初次输出](../../experiment-evidence/tb192-output-limit-recovery-20261103/relay-focused-r3.log)和[修正命令输出](../../experiment-evidence/tb192-output-limit-recovery-20261103/profile-focused-r4.log)均保留，不能把初次命令记作全绿。

实际Native使用同一新构建ELF，SHA256为a33317772c36d7704005b96084055c0961610c698f6a0417a7ed1f11f60db458；由Debian12固定builder、network=none/offline/locked构建。构建在离线容器内，Native场景在Linux宿主执行，通过本地loopback上游，不是原题镜像验收。详见[构建回执](../../experiment-evidence/tb192-output-limit-recovery-20261103/binaries-r2/build-receipt.json)与[Native结果](../../experiment-evidence/tb192-output-limit-recovery-20261103/native-results-r2.json)。

| 实际Native场景 | 决策/上游/工具 | 结束与未知预留 |
| --- | --- | --- |
| 首次截断后恢复 | 4/4/2 | result.txt为完整COMPLETE；没有danger.txt；同Task/Run，model_ready_for_review，Task仍待操作员；1unknown，18011输入/98304输出预留保持 |
| 持续截断 | 4/4/0 | 连续3次恢复后model_output_limit/exit1；4unknown，74033输入/393216输出预留保持 |
| 原总预算不足 | 2/1/0 | 第二次决策在relay原预算门被拒、未转发；1unknown，18011输入/98304输出预留保持。此负例将relay总输出故意设为一次预留98304，仅用于免费边界证明 |

## 交付范围与限制

本次修复的是“可识别输出上限导致整轮立即结束”及其严格中转准入链。未改变单次输出大小、模型强度、Core授权、unknown结算或OperatorClosureOnly；恢复能继续，但不保证模型下一轮一定正确分块，反复失败仍会停止。已接受工具效果不自动重放，未知效果仍按原恢复规则处理。

TB191原题业务与持久任务仍未完成，MYSQL_HOST交付启动缺口也未由本切片修复。没有新付费复测或自动后继，未运行候选应用/裁判探针，未修改旧候选、原供应商账本或冻结证据。共享未提交改动保留；本次没有私自暂存、提交或合并。真实减少中断、耗时和业务质量需要另一次明确授权的新鲜窗口检验。
