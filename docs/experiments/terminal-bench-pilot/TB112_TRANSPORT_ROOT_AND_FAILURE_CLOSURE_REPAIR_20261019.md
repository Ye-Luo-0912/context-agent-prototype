# TB112 推理断流根因边界与失败闭环修复

2026-10-19。已修复并验证两项仓库内缺陷：Responses失败终态不停止读流、v5重试停止原因在Rust被丢弃。没有加提示词，也没有改模型/权限/预算/重试上限。**TB111更深的外部断流原因仍未隔离，不能宣称已根治供应商或转发器故障。**

## 证据能确定什么

TB111本地gateway用量库有8条对应记录，按准入时间/顺序及前5笔完全一致的usage与receipt交叉核对；同一auth_index的哈希贯穿8条。后三条CodexExecutor内部记录408、failed1/canceled0，对应HTTP200 SSE里的request_timeout错误。三次约5.3/5.2/15.8秒，远小于本仓库1500秒idle、1800秒absolute；已接收的事件分别created+in_progress+error（第三次另有output_item.added），没有完成事件，relay没有pending半行/半event。第6请求16call/16output配对、顺序和唯一性离线检查通过，未证明更广泛的请求正确性。

[CLIProxyAPI v8.0.32读流生产代码](https://raw.githubusercontent.com/router-for-me/CLIProxyAPI/v8.0.32/internal/runtime/executor/codex_executor_stream.go)在上游scanner结束且没有成功终态时生成不完整流错误；[错误定义](https://raw.githubusercontent.com/router-for-me/CLIProxyAPI/v8.0.32/internal/runtime/executor/codex_executor_terminal.go)把它标为408。与本机记录的错误字节指纹、类型匹配。它是这个边界的通用错误，不能据此证明真实超时、无额度、账号切换或坏提示。原始上游流和底层scanner错误未保留；检查时该服务request-log/logging-to-file关闭，无法从现存证据再分远端主动EOF、网络中断、上游大帧或转发器解析丢失。只保存脱敏时间/usage/错误哈希，未读取导出OAuth或API凭据，未修改共享转发服务配置，也未发送额外付费诊断请求。

## 复现和生产修复

1. 修前relay仅遇response.completed才停止读取；error/response.failed/response.incomplete后保持连接会等EOF，若同流后接成功帧甚至把失败覆盖并错误结算为成功。新增本地HTTP回归修前3个失败覆盖子例失败，keepalive错误帧用例超时；修后完整失败帧立即结束本次读取，首个终态胜出，尾随成功不提交。报错归因responses_terminal_failed；保留unknown用量、先写失败账本，再按原v5额度决定重试，未把部分输出交给Runtime。未完整分帧的事件仍不能充当终态。
2. Rust relay_stop_reason白名单停留在老版本，不含retry_request_limit等8项v5终止原因；修前回归得到None，导致TB111只有空HTTP423。现在接受这8项已知标签用于诊断，仍要求显式relay模式、匹配endpoint和单一header，未知/重复/跨endpoint拒绝，诊断header不授予重试。
3. 真实agent-tui二进制接收HTTP423后保留原因、checkpoint和原始指令，Task不完成，模型轮次保持1、工具0；普通不完整流同样保留任务。没有把失败变成完成，没有另建调度器、自动恢复未知副作用或给预算加码。

Windows假服务接受socket可继承nonblocking，读请求的现有read_exact用法会偶发WouldBlock；测试现显式blocking，生产不改。扩展suite还发现旧wire-budget用例期待502；在冻结修前源隔离回放同样得到423，证实是v5无重试额度语义与旧断言不符。修正该测试为423/retry_run_limit，保留未知预留和后续拒绝断言。初次编译的一处测试辅助方法拼写错误及Linux cargo-clippy启动方式失败均保留原日志；最终验证命令已纠正，不计作通过。

## 验证与真实范围

| 检查 | Windows | Linux |
|---|---:|---:|
| provider-openai --lib | 195通过 | 195通过 |
| agent-tui真实二进制transport_checkpoint | 2通过 | 2通过 |
| 10组Python流/relay/重试/账本/原题准备/恢复边界 | 156通过、1跳过 | 157通过 |
| provider-openai + agent-tui全目标Clippy | 通过 | 通过 |
| cargo fmt --all --check | 通过 | 未重复 |

原失败日志、初轮扩展suite失败、冻结基线复现、最终命令/log SHA与计数分别保存在experiment-evidence/tb112-transport-root-repair-20261019。源码700冻结，6文件变化、694保持；2个生产文件为credential_relay.py与provider-openai/lib.rs，其余4个测试。定向读取了relay事件/终态处理、重试分支和provider HTTP错误路径；Runtime/TUI调用链为局部读取，并非全仓源码审查。未执行全Runtime suite、全workspace CI、.NET、真实推理探针或应用探针。离线构建新ELF，不将本地通过当真实任务或供应商可靠性证明。

## 后续一次复测

用户已明确授权修复后重跑同一原题原裁判。新身份tb113-autonomous-e2e-terminal-stream-20261019，保持TB111的原模型/提示/权限/400决策460转发16M输入3276800输出8小时及v5重试60/2/unknown3/headroom1。本地修复已具备验证，新窗用来检验实际行为并继续收集边界证据；不带入任何旧候选/Runtime/观察反馈，不重放TB111或退回unknown。所有本轮准备/运行/冻结原件在experiment-evidence；保留TB111三笔unknown及旧TB108/TB107/历史缺口。只启动该一次新窗，终态分别审计原裁判、实际交付、持久Task和重复率；如仍外部断流，报告缺口，不自动追加。
