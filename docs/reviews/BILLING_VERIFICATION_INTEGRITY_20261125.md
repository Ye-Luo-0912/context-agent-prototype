# 长程计费验收完整性与 Runtime 恢复

基线为 358116e3。本轮完成五处修复。新版 long-2.6 通过 101 次 Magpie 自动路由请求交付八阶段，最终候选通过独立留出复核。原 long-2.5 的实验记录继续按原裁判版本解释。

## 独立验收与答复

- 每版的共同来源都有不同的重放总数。32 个来源逐版核对后，每个来源的所有已发行版本均可区分。CSV 状态码精确匹配，未知状态保留事件身份，跨分片首次出现仍优先。第 6、8 阶段同时覆盖按费率计费和触及封顶的来源。重放失败时，裁判报告当前分片、数值与旧分片或状态处理变体的匹配情况。模型可以据此选择要验证的设想。[数据生成、裁判和诊断](../../scripts/billing_endurance/long_fixture.py)
- 第八阶段先提交当前回执和答复，再按 SHA-256 封存候选到独立只读验证工作区。留出输入改变 v8 正常来源、v5 对照来源和 CSV 的未知及非精确状态。原生验证调用同时检查重放、去重、结算、审计和六项旧 CLI 用例。正例通过，固定读取 v5、在去重前丢弃未知状态及剥除状态空格三个负例均被拒绝。每个正例留出复核使用两次本地回环。[封存与复核入口](../../scripts/billing_endurance/long_run.py)
- 答复检查核对当前明确声称的重放、去重、结算、旧 CLI 与重复重放次数。显式历史陈述可以保留旧值。最终答复的历史和当前 ID 分别绑定到审计中的角色。每阶段的 exact 回执都要落在最后一次候选写入与用户答复之间。[答复校验](../../scripts/billing_endurance/long_run.py) · [原生回执和答复顺序](../../scripts/billing_endurance/run.py)

## Runtime 和请求账本

- 在挑选最近失败回执前先应用当前必需域条件。原生正序、反序均执行两条失败配方并改动源码。改动后及冷开同一 Task 时，发给模型的重验提示都指向必需配方，关闭请求仍因当前缺证而被拒绝。[范围投影](../../crates/agent-runtime/src/execution/snapshot.rs)
- Runtime 在工具参数格式错误、请求用量已确认、决策额度仍有余量且 Core 恢复状态允许时，产生一次同 Task 的新决策。拒绝的整份响应不进入工具队列，重试计入原预算，恢复计数随检查点保存。原生 HTTP 回放用重复 JSON 键触发拒绝，已知用量的单次故障用 2 次请求和 2 次决策提交答复，两次连续坏回包在第 2 次停下，用量未知和仅余一次预算各在第 1 次停下。四组均为零工具启动，重开均匹配原 Task。[调度与边界](../../crates/agent-runtime/src/actor/tools.rs) · [恢复预算状态](../../crates/agent-runtime/src/execution/output_limit.rs)
- relay 分别记录本地请求、实际向上游提交的转发尝试和回执状态。离线八阶段通过 26 次本地决策和 2 次留出回环，转发为零。原生取消回放保留了终态、检查点及缺少关联的用量事件序号。活跃请求未获得完整宿主用量记录时，验收保留该缺口。[转发与终态](../../scripts/billing_endurance/run.py)

## Magpie 正式复跑

自动路由沿用 auto/deepseek-v4.1-flash。上限为同一 Task 合计 1,024 次决策、4 小时和单次 2,048 输出 token。八阶段分别用了 12、10、7、19、13、16、9、15 次。CSV 阶段的两次失败都报告了 S02 当前 CSV 分片，随后验收通过。去重阶段首次返回对象，裁判指出每个来源需要整数，随后验收通过。七次冷恢复核对 Task、总截止时间、累计预算和检查点序列。八份答复冷读回各一次。

101 笔转发全部收到已知回执，并与原生请求逐笔匹配。实际路由回报为 opencode-go/deepseek-v4.1-flash，缓存字段冲突为零。

| 观测指标 | 上次 long-2.5 完整组 | 本次 long-2.6 完整组 |
| --- | ---: | ---: |
| 真实请求 | 109 | 101 |
| 输入 token | 1,850,815 | 1,757,620 |
| 缓存读 token 占输入比例 | 27.66% | 26.73% |
| Go 实际额度 | 0.26155295 | 0.12390469 |
| 按上次计价系数估算的 Go 额度 | 0.26155295 | 0.24780946 |

按逐笔 list_cost 反算，本次每百万未缓存输入、缓存读、输出 token 的等效系数为 0.15、0.003 和 0.60，上次为 0.30、0.006 和 1.20。每笔拟合最大误差为 0.000000004。按同一口径，本次用量组合节省约 5.25% 的额度。两组夹具、裁判和采样不同，缓存比例为各自实测值。[上次完整组](BILLING_CORRECTION_DISCOVERY_20261125.md#最新构建的八阶段完整回归)

试验稿在 CSV 阶段的错读旧分片和接受带空格状态码两类失败反复出现后，由操作者在第 211 笔回执已知时取消。上游 211 笔均有回执，210 笔匹配原生用量操作，末笔在取消边界缺少原生关联。试验稿的原生记录读取随后遇到缺失 attempt_accounting 字段，最终运行器用本地取消回放复核了该边界。试验稿 Go 额度为 0.67374926，两组实际合计 312 笔、0.79765395 Go 额度。

## 工程核验

Ubuntu WSL 构建的 agent-session 完成 1,024 次本地回环，共 16 阶段和 15 次冷恢复，16 份答复各冷读回一次。Runtime 库通过 763 项，Provider 库通过 249 项，Turn、自主执行、验证进展和响应恢复分别通过 225、57、7、7 项。Rust 共 6 项按原标记忽略。Windows Python 验收通过 18 项。Turn 使用 8 MiB 测试栈复跑。

原始证据目录为 Ubuntu WSL 的 /home/ye_luo/.cache/billing-review-fixes.juOfwVCx。magpie-final、magpie-long26、offline-final、loopback-1024 保存各组日志。verified-final.json 保存逐笔对账汇总、候选散列、冷读回数量和同口径重算。scoped-native.json 与 native-protocol.json 保存局部原生对照。

```text
cargo build --locked --offline -p agent-tui --bin agent-session
cargo test --locked --offline -p agent-runtime -p provider-openai --lib
RUST_MIN_STACK=8388608 cargo test --locked --offline -p agent-runtime --test turn --test autonomous_execution --test verification_progress_visibility
cargo test --locked --offline -p agent-runtime --test model_output_limit_recovery
python -B -m unittest discover -s scripts/billing_endurance
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
git diff --check
```
