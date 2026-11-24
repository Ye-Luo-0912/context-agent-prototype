# TB72 后续问题修复与下一次原题测试

2026-10-05。用户明确要求“优化全部问题并完成下一个测试”，并选择“原题干净环境完整自主测试”。本次已实现下述有证据支持的 Runtime／通用策略／Harbor 接线修复，Windows 程序已重建；**新原题测试尚未启动，仍未完成**。本会话 `wsl.exe --list --quiet` 返回 `Wsl/E_ACCESSDENIED`，Linux 构建、真实 Docker 保留验证和正式准入不能执行。没有新增供应商请求、正式成绩、Runtime TaskId 或恢复旧任务。

机器记录：[修复与检查](TB73_AGENT_OPTIMIZATION_AND_TEST_20261005.json)。待测试请求及宿主错误记录分别在 `target/tb73-offline-admission/next-test-request.json`、`wsl-capability.json`；它们不是 runner 的 admission/current/final 或供应商回执。

## 上一段失败与本次范围

TB72 r3 原正式结果仍为 reward 0、18 条 CTRF 中 17 通过 1 失败，唯一失败是 `test_stage_a_no_failed_requests`：3,462,108 次请求中 157,550 次传输失败，允许 346；hard failure 为 0。Stage B 的 16 条均通过。首次可用断连样本接近迁移完成时间，晚得多的模型过载重试不支持作为此前断连的原因。158 决策进入 `decision_budget_finalization` 后普通 final 退出，真实 Task 仍等待操作者复核，不能称持久完成。

本次复核了最终离线导出文件的 SHA，并局部读取迁移 `run()`／`run_online_cutover()`、API lifespan／等待中间件及完整 Gunicorn 配置。`run()` 先提交 `complete=true`，在线切换随后再设 false、HUP、等待旧 worker、补尾并发布 true；中间件的 Event 首次 ready 后不再撤销。由源码可以推导存在 ready 提前发布及并存 worker 的条件性时序风险，**尚未通过真实调度重现证明所有断连的具体因果链**。导出源码和原候选均未人工修题；下一测试由改后的 agent 从原题自行实现。

重复读取、重复参数和 Context 降级计数不自动等于浪费或 GC 故障。当前区间曝光、失效证据、取消和未知副作用边界保留；本次没有改变 GC 算法、冻结 Focus 或增加模型维护调用。缺失 Git 前提、错误路径／角色／等待参数继续由现有类型化工具拒绝与修复反馈处理，不放宽权限或通过初始化假仓库消除失败。

## 已实现的改动

1. **统一无副作用拒绝的义务语义。** `ExecutionState::record_obligation` 与已有失败记录路径使用同一 `proves_no_effect` 分类。缺少／歧义修改锚点、隐藏边界等已证明目标未变的拒绝保留工具结果与负面事实，但不再另开完成债务；随后同版本读取也不再产生虚假的 `Resolved` 义务事件。stale revision、真实缺失资源、失败进程和未知效果仍按原规则处理。没有将拒绝当成功修改或通过验收。
2. **恢复建议优先显示实际任务失败。** 已确认仓库不可用的 Git 前提置于任务失败之后，各类别内仍按重复次数和新近程度排序，共享两行上限。JSON 打包先省略可选前提的完整记录，再省略任务失败；省略数保留，不删除底层失败或给予完成豁免。
3. **公开现有发现搜索余量。** RuntimeActor 在同一轮快照投影 `discovery_searches_used`，下一实际模型请求显示本用户回合已用、剩余及同查询限额。旧序列化视图缺字段仍为 unknown。8 次总搜索、同查询 2 次、只在新用户回合重置均保持；耗尽拒绝提示可用的 inspect/load/admit/fetch 操作，不增加授权。
4. **补齐通用验收范围策略。** 默认 system 741→869 UTF-8 bytes，要求跟踪每项要求及证据、按请求范围验证，并明确成功编辑或小样本不证明完整验收。仍保持通用 agent 定位、精确工具 schema、外部内容为数据、未知效果不可重放及 OperatorClosureOnly。没有加入原题解法、裁判反馈或成功循环；实际模型质量改善仍需新实跑。
5. **正确接线环境保留。** 已从 Harbor 0.23.0 原始 wheel 核实：`delete=false` 仍执行 `compose down`，只有公开 `keep_containers` 分支执行 `stop`。新增严格布尔 `preserve_agent_environment`，按已验证源目录角色仅给 agent 设置该 SDK 选项；独立 verifier 保持原 SDK teardown。未来原完整测试配置显式保留 agent，未改旧计划。真实容器／网络／数据保留证明仍须 Linux Docker 验证，不能仅凭这项代码或 SDK mock 宣称已经保留。

## 本次实际验证

| 检查 | 结果与限制 |
| --- | --- |
| `cargo test --locked --offline -p agent-contracts --lib -- --test-threads=1` | 最终 200 通过；初次因策略文字与原断言不一致失败 1，保留原跨交付事实核对要求后全通过 |
| `cargo test --locked --offline -p agent-runtime --lib execution::tests -- --test-threads=1` | 116 通过，包含无副作用事件及可选 Git 前提不挤掉任务失败 |
| `cargo test --locked --offline -p agent-runtime --lib prompt::tests -- --test-threads=1` | 56 通过、1 失败；失败的真实 broker 封存测试在工作区临时目录中精确重试仍失败，不能称该目标全通过 |
| `cargo test --locked --offline -p agent-runtime --test verification_progress_visibility discovery_usage -- --test-threads=1` | 真实 Core／RuntimeActor／SimpleContext 路径 1 通过，下一模型请求 0→8 搜索用量可见，第九次拒绝且 executed=false；此仅搜索场景不需要产物绑定 |
| artifact 绑定的其余 4 个 Runtime 可见性集成 | 默认 Temp 首先因 journal 元数据改名被拒；改为工作区 Temp 后在业务断言前因 seal artifact 的 `NTSTATUS 0xc0000008` 失败。未削弱封存实现或跳过失败断言 |
| Python 原题 runner／cached environment／continuation／inference retry | 46 通过、0 skip，临时目录置于工作区。初次默认 Temp 有 4 项原子改名拒绝，改换有写权限目录后通过 |
| Harbor 0.23.0 真 SDK constructor/start/stop | 包含于上行；agent 保留时 delete 真／假都调用 stop，verifier 仍 down。Docker 命令 transport 被 mock，供应商 0、真实容器验证未执行 |
| `cargo clippy --locked --offline -p agent-contracts -p agent-runtime --all-targets -- -D warnings` | exit 0；Cargo 报 NTFS 增量缓存 hard-link fallback 提示，不是 Rust lint 通过的替代证据 |
| `cargo fmt --all -- --check`、`git diff --check` | exit 0 |
| `cargo build --locked --offline -p agent-tui`、新 Windows 程序 `--help` | 均 exit 0；未调用模型。旧日常程序另存副本，旧实验 ELF 未替换 |

新 Windows 程序 SHA256 为 `fcdbd7c43cfc0b41d35ca349f61d83689ca275099ef3396d2431a2699b75fd38`。869-byte system SHA、当前 508 Cargo／Rust 输入快照、Python 和 Windows 构建记录保存在独立 `target/tb73-offline-admission/`，只证明此次离线版本，不是新 Linux 冻结 ELF 或正式质量成绩。未执行完整 workspace 测试／CI。

## 下一次测试的已选定条件与剩余工作

请求身份为 `tb73-autonomous-e2e-acceptance-retention-20261005`，尚未预留／准入。起点是原题、全新数据库和进程，不安装最终 9 文件候选、不恢复旧 Runtime。原 40 题包文件已重新核对，gpt-6-luna Responses max、维护调用 0、400 决策／460 本地转发／16M input 含预约／3,276,800 output 含预约／28,800 秒及现有严格串行纯推理重试规则保持。此为用户本次明确授权的一次新完整测试，旧系列费用与未知预约不冲销。

恢复本会话 WSL 执行能力后，剩余顺序是：Linux 受影响测试与 artifact 集成；新隔离零供应商容器的 stop／容器网络卷留存证明；新不可变 ELF 及 ABI；新身份 prepare、输入／controller／grants／计划冻结核验；现有独立 Windows Task Scheduler＋Linux systemd 宿主启动；只读监督至原裁判、终态账本和保留资源清单。只有真正启动后才记录新的 Runtime TaskId、typed seq/time 和在飞／结算事实。

当前 `official_grade=null`、新供应商 0；没有写 runner 的 admission/current/final 或代写 provider receipt。tb70、tb71、tb72、tb72-coding 的 TOML 状态重新读取均 PAUSED。没有自动创建后继付费窗、清理旧卷、增加旧预算或清未知。新测试最终报告保存后应暂停其监督，不继续收费身份。

本次源码检视是相关生产函数／调用方／契约和必要测试的局部读取，Harbor 构造及 stop 源码直接核验；不宣称完成全仓源码审查或已修复所有原题业务质量问题。
