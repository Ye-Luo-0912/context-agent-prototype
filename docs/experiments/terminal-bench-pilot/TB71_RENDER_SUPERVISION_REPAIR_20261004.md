# TB71前置修复：进度投影总预算与Actor终止监督

本次用户明确要求“找到底层原因并解决优化再次重试”。已完成两个生产边界的可靠RED→GREEN与接线、受影响包完整验证及新ELF/ABI/fake集成。准备阶段供应商生成0；新的单次原完整TB71准入与启动记录在独立测评报告，不将本地修复通过当作真实任务通过。工作树仍为main/HEAD50bccd2086bb7a6cce6adb7638635bb74440f027，既有共享未提交变更保留，没有暂存/提交/重置。

## 直接根因与真实失败复现

TB70实际stderr已证明prompt.rs1590 TASK PROGRESS debug assertion，19次模型/46工具后停滞，原8h timeout/reward0保留。执行源单条有界不等于组装后的总块有界：stall和delivery各追加同一recovery JSON，decision budget/stall/delivery都被priority100保护，裁剪器跳过所有100。低优先行清空后仍超2048；debug panic，release原代码则返回超限文本。focus_frame_tokens在Context分配与最终send guard之前调用renderer，不能靠增加模型输入预算解决。

实际ExecutionState::view生成stall1226/delivery1502/frontier239字符，旧生产renderer可靠RED Cargo exit101。仅读TB70原46条ToolFinished，经已有公开输出观察入口重建诊断投影，原stall1227/delivery1503/frontier283；fixed含LF3101、header40，丢frontier后的保护区约2856>2048，同断言RED。后者是legacy输出-only attribution诊断，不是完整Runtime状态复现、旧checkpoint restore或业务效果重放。

第二个可靠RED使用真实product Compose/SimpleContext与gated模型操作，实际进入headless事件drain，发布usage/fs.list后下一轮Actor内同步capabilities panic。RuntimeHandle自身持有broadcast Sender，Actor已停但events.recv不关闭；旧CLI只等事件或总wall deadline，300秒配置下panic后2秒不返回。初次误用不存在agent-cli binary target是调用失败，不计产品RED。

## 生产修复与权威边界

`crates/agent-runtime/src/prompt.rs`改为构造前共用2048 Unicode字符预算。decision计数、stall、delivery分别获有界关键份额；重复recovery JSON只保留一份，预算不足时删除完整condition并递增omitted_conditions，过大结构记录以显式省略说明代替，不截坏JSON。控制字符转义，可选固定行及列表按完整记录挑选。typed ExecutionState、任务/回合真相、权限、effect身份、lease/恢复权威不变；不是放宽cap或删除断言后任意返回。预留与最终PromptLayerCosts继续读取同一个render结果，没有改角色或把工具正文升为System指令。

Root在`crates/agent-runtime/src/command.rs`新增RuntimeHandle::actor_closed，仅读现有mpsc命令receiver闭合，不增加RuntimeCommand、轮询状态或第二个调度者。closure不等Actor已经joined、effect清理、取消ACK、checkpoint或任务持久完成。既有ordered shutdown回归证明serving不闭合，stop后即使retained handle仍保持event sender开放，命令闭合观察也返回，RunCompleted与模块顺序不变。

`crates/agent-tui/src/cli.rs`在等待中观察上述closure，最多4096次try_recv保留queued typed终态/usage。正常TurnCompleted或已settled失败维持原含义；lagged明示失败，无可信终态时failed/runtime_stopped及时收口。最终snapshot不可得标task_state unknown，不用先前active Task伪造awaiting_operator_review。沿原完整checkpoint捕获+原子保存helper，捕获失败不写假末checkpoint，也不把admission checkpoint冒充final。新增runtime_actor_closed/event_drain_complete仅描述事件和控制可见性，不清unknown账本、预约或重放效果。原30秒ordered shutdown/5秒failed executor界与65秒capture交接保持。

仅5个Rust文件相对TB70改变：prompt.rs、新task_progress_budget_tests.rs、command.rs、已有instance/shutdown.rs、cli.rs。RuntimeActor/Core/Context接口权威与依赖方向保持；没有修改原题、裁判、应用候选、grant作用域或预算。

## 行为验证与实际命令

| 范围 | 结果 |
| --- | --- |
| 新renderer正常行为回归 | 6/6：组合、单长字段、Unicode/控制符、整条JSON、大量sources、实际预留/计费、低权限正文、真实Actor |
| Windows完整prompt | 67通过/1忽略；需指定TB70路径的诊断另显式执行通过 |
| 真实Runtime/Core/SimpleContext+builtin process/fs | 11决策/10工具，final progress1995字符；budget11/400、stall6、delivery10、recoveryJSON1；同Task active、原文件不变 |
| TB70只读投影修复后 | 原字段长度不变，render2026字符、recoveryJSON1 |
| 新CLI故障/队列/retention边界 | 7新增，headless定向22/22；真实panic两秒测试界内返回，已报告与unknown各保留一次，ACK空/无假checkpoint |
| WindowsCLI完整bin及相关集成 | 122+1+8+1=132通过 |
| Windows完整agent-runtime | 18个harness结果段合计839通过/2忽略，exit0 |
| Linux两个受影响包完整测试 | 22个harness结果段合计973通过/2忽略，exit0，无初失败/重跑 |
| Windowsconformance | 35通过，exit0 |
| Windowsworkspace all-target Clippy | -D warnings，exit0 |
| Linux受影响两包all-target Clippy | -D warnings，exit0 |
| workspace fmt | --check，exit0 |

合计harness段不是独立产品验收或唯一test-ID数量。两个完整suite忽略项为显式TB70_FROZEN_EVENTS诊断与既有F12 endurance；没有擅自把ignored记通过。renderer无cfg(debug_assertions)分支，但未执行release-profile测试，不从Bookworm debug ELF推导release运行验证。没有远端CI run或合入证明。源码读取为相关生产链完整读取/调用方局部审查及上述执行验证，不声称全仓逐行审计。

实际关键命令：

```text
cargo test -p agent-tui --bin agent-tui headless_observes_real_actor_panic_even_while_event_sender_is_retained -- --nocapture
cargo test -j 2 -p agent-runtime -- --test-threads 2
cargo test --offline --locked -j 2 -p agent-runtime -p agent-tui -- --test-threads 2
cargo test -j 2 -p agent-conformance -- --test-threads 2
cargo clippy -j 2 --workspace --all-targets -- -D warnings
cargo clippy --offline --locked -j 2 -p agent-runtime -p agent-tui --all-targets -- -D warnings
cargo fmt --all -- --check
```

详细RED/GREEN日志位于target/tb71-progress-renderer-repair-20261004、target/tb71-headless-*.log、target/tb71-validation-20261004。本报告JSON保存命令/日志摘要和scope，不隐藏首次错误调用。

## SDK收尾与新冻结版本

真实Harbor0.23对Native非零退出抛NonZeroAgentExitCodeError，与AgentTimeoutError一样记录后继续原collect及分离裁判；不需改adapter/host。额外adapter→wrapper→SDK合成子进程exit1在0.975420秒返回，private CAPTURED、drain/fsync/exit marker完整，SDK仅scrub普通jobs中的合成secret。该fixture不是Rust Runtime或TaskId验收。原capture回归Windows12通过/5skip、Linux17通过，零供应商、零应用probe。

504个Cargo/Rust输入已冻结，Root manifest SHA8b7bbc077cc600d44e0fe20c3db3dd1d9e66ed21b680316ac6a8df585ec6409b。Bookworm build manifest SHAefab17d0eade829c0b32d7cc51d6194010844f219eecff67f4eb30e6c1ae3fa3，两份文件仅CRLF/LF序列化不同，mapping和normalized bytes相同；构建和测试前后504路径及摘要无漂移。

新ELF为target-debian12-agent-progress-supervision-20261004/x86_64-unknown-linux-gnu/debug/agent-tui，287343992 bytes、SHA4463010359b48495bb45e9480e0eee35695a5fe882b9a88604546568429cb6f3。cached Rust1.97.1 Bookworm、locked/offline/-j2、networknone/pullnever、只读source；ext4新buildoutput仅导出ELF，5旧ELF保持。build2m20s exit0，原task镜像help/strict banner/最大GLIBC2.34通过。

真实新Native→本地fake relay集成通过，两次同body/1次许可恢复，failed metadata与terminal ledger durable先于retry；Functions-only/storefalse/backgroundfalse/无previous_response_id。正常final TaskId可观测、event_drain_complete true/runtime_actor_closed false、2checkpoint隔离binding一致、原source不变。synthetic已知5/2、未知10440/128保持，不是供应商费用、自然未知重试或paid隔离验收。paid原/app兼容入口仍TaskWorkspaceBinding opt-in=false。

新单次运行已选定tb71-autonomous-e2e-progress-supervision-400-20261004，仍400/460/16M/3276800/原28800秒，无minimum或成功循环。复用已授权本地模型路由/凭据，不写新key；旧TB70及更旧未知预约、取证卷、成绩保持。真正原任务质量、自然重试分支与最终账单仍必须由新窗原证据判断，启动与监督见独立测评报告。
