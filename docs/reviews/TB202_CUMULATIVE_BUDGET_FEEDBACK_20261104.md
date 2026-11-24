# TB202 agent累计预算反馈与提前收敛

2026-11-04，本轮完成仓库agent的累计预算反馈、提前交付引导和最终准入检查。验收使用脚本化传输、本机HTTP账本与正式headless Native。外部供应商调用为0。

Runtime现在向自治决策提供累计输入、输出、转发、全部预留及unknown子集。剩余额度按已提交加全部预留扣除，cached输入包含在输入总量中。账本不可用时余量显示unknown，已有观测继续保留。接口、生产接线、脚本行为及实际模型质量分别记录。

## 生产行为

- `ModelTransport::cumulative_budget_feedback`是同步只读接口，默认无来源。快照限定schema、窗口身份、上限和单调计数，拒绝窗口更换、额度回填、unknown退款及峰值下降。重试、共享模型和调试日志包装均转发该接口。
- 显式配置`OPENAI_CUMULATIVE_BUDGET_FEEDBACK=1`启用私有HTTP适配。每次模型尝试结束后，使用既有凭据读取同源`budget-status`。读取禁用代理和重定向，超时2秒、正文最多4096字节。共享端点与凭据的主模型和维护模型共用观测，活跃调用和读取失败会使余量不可用。
- CredentialRelay从已结算的持久账本提供经过鉴权的只读快照。GET不转发模型请求、不修改账本。存在活跃请求或账本不健康时返回503，unknown预留持续扣减。
- Runtime在决策、时间、转发或token接近边界时给出`CONVERGENCE phase=deliver`，要求收口有界修改、执行最终消费者检查、保存交付并报告未完成项。token阈值为窗口内已观察到的最大单次预留乘5，转发阈值为5。决策阈值在预留本轮后剩余不超过4次，时间阈值使用已完成轮次的平均耗时估算5轮余量，首轮使用总时长10%与30秒中的较小值。
- 已确认的永久累计耗尽会停止新准入。维护和材料化完成后、安装及发布主模型操作前再次检查账本与截止时间。本轮决策预留持续记账，最后一次合法决策仍可派发。
- Native累计预算停止输出`cumulative_budget`、`autonomous_cumulative_budget`、`status=stopped`和exit2，保存现有待审阅Task及checkpoint。`round_budget=false`区分累计账本停止。Core继续负责审批、权限及effect恢复，OperatorClosureOnly继续要求操作方闭合持久Task。

普通compose默认关闭私有账本适配。新准备的managed autonomous计划显式绑定该能力，并在准入时检查Native能力标记。配置和SDK接线见[配置说明](../CONFIGURATION.md)。

## 复查后补修

首次实现在主模型轮开始前检查预算，但BeforeModel维护和材料化可能随后消费共享额度。新增回归在这两个实际准备审计边界推进模拟账本，修复前派发了主模型并最终报告DecisionBudget。修复后两条路径均停止于CumulativeBudget、主模型0次、决策扣减1次，保留unknown及未闭合Task。原始失败和通过记录均保留。

Native出口复查发现新增停止原因落入默认成功分支。正式Native回归修复前实际exit0，修复后exit2，并保留类型化原因、checkpoint和源文件。正常路径的实际交付写入与读回继续通过。

较小维护请求曾可能压低下一次主请求所需的收口预测。本轮已改用单调的最大预留，Python回归发送第二个较小请求并核对峰值不下降。

## 执行验证

| 验证范围 | Windows | Linux |
| --- | --- | --- |
| Runtime自治集成 | 40通过 | 40通过 |
| 正式Native预算引导与累计耗尽出口 | 2通过 | 2通过 |
| Provider预算过滤及既有相关诊断 | 4通过 | 4通过 |
| 持久账本回归 | 9通过，计入下方42项 | 9通过 |

Windows合同累计预算测试2项、截止时间估算1项、profile身份1项和TB201正式Native阻塞回归1项通过。Windows Python合并执行42项，其中40通过、2项平台跳过。它包含9项账本、26项宿主和7项有界profile检查。严格Clippy覆盖contracts、runtime、provider、compose库，Runtime自治集成，以及TUI二进制和Native集成。

正常Native场景真实执行5次模型POST和5次鉴权元数据GET。第一轮之后观察到7000已提交输入与1000保留unknown，余量2000。fixture仅在收到收口反馈后选择交付进程，在max_runs=1的既有grant中实际写入并读回文件，然后提交待审阅报告。累计耗尽场景执行1次POST和1次GET后停止，保留Task和checkpoint。两种场景均使用本机fixture。

关键命令如下，完整参数、退出码、原始日志和基线位于[本轮证据](../../experiment-evidence/tb202-cumulative-budget-feedback-20261104/)。

```text
cargo test --offline -p agent-runtime --test autonomous_execution -- --nocapture
cargo test --offline -p agent-tui --test native_fact_channel cumulative -- --nocapture
cargo test --offline -p provider-openai --lib budget -- --nocapture
cargo clippy --offline -p agent-contracts -p agent-runtime -p provider-openai -p agent-compose --lib -- -D warnings
cargo clippy --offline -p agent-runtime --lib --test autonomous_execution -- -D warnings
cargo clippy --offline -p agent-tui --bins --test native_fact_channel -- -D warnings
python -B -m unittest scripts.tests.test_terminal_bench_attempt_ledger scripts.tests.test_terminal_bench_autonomous_e2e scripts.tests.test_terminal_bench_bounded_long_profile -v
python -B scripts/doc_consistency.py
```

Linux通过WSL运行同一源码，构建目录为`target/tb202-linux`。文档结构、定向差异空白和本轮补丁回放另有真实命令记录。

## 验收限制与后续检查

本轮完整读取两个新增预算模块，完整审阅本轮增量，局部读取直接调用的准备、准入、收尾、配置及测试路径。该范围属于定向源码审查。验证覆盖本地脚本和真实Native生产接线，真实模型是否采用引导、任务质量以及实际账单变化尚待测量。

收口阈值采用保守峰值和固定5次余量，这是本轮实现选择。峰值不能描述后续请求形状的全部变化，当前缺少不同任务长度的阈值效果对照。元数据读取也尚缺长期p95开销与不可用占比测量。

后续agent核心检查优先覆盖中途纠正、维护期取消、旧checkpoint恢复和预算变化同时出现的闭环，并继续检查多个验收项合并为最终消费者后的证据完整性。现有用例分别覆盖恢复不返还决策/unknown、取消和审批围栏，组合故障矩阵尚未执行。其他受信账本可通过ModelTransport接口适配，当前具体HTTP实现使用显式私有地址。

共享工作树未提交改动以开工时选定文件的本地字节为基线。本轮补丁、回放验证、最终源文件摘要和命令结果在`FINAL_REPAIR.json`及`manifest.json`中记录，历史付费实验不属于本轮验收来源。
