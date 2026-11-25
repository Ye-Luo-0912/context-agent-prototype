# 按当前验收范围收敛与独立留出

本轮以 358116e3 上的共享工作树为基线，统一 Runtime 的失败提示范围，扩展 long-2.7 裁判，并对同一个冻结 CSV 失败点完成两对 Magpie 交错复跑。

## Runtime 范围与停滞反馈

- 单次失败补充和重复失败提示由一次 BeforeModel 投影选出。配方身份和修订须在当前范围内。有宿主必需域时选未覆盖域的回执。重复计数来自同一指令、配方定义和反例的独立完整捕获，显示已核对的工作区修订范围。新的 PASS 或不同结果结束当前相同结果序列，源码改变使旧反例变成复验依据。[范围和提示](../../crates/agent-runtime/src/execution/snapshot.rs) · [独立捕获判定](../../crates/agent-runtime/src/execution/state.rs)
- 通用停滞提示也核对已退出的只读探索配方。以原生观察摘要和配方来源确认探索域后，单纯由这些回执触发的通用失败提示退出当前交付投影。缺少原生绑定、仍待结算、已绑定验证或存在未决义务的情况保留对应反馈。Core 继续处理审批和完成权威，模型根据当前可区分的证据选择行动。[按原生摘要确认范围](../../crates/agent-runtime/src/execution/state.rs)
- 最终构建的原生正序、反序均在四次失败后提示必需配方，两次冷开同一 Task 结果一致。源码改动后两种顺序都提供必需配方复验线索。必需项通过后，探索失败两次或六次的对照均持久关闭。六次对照的模型请求显示必需覆盖 1/1，通用和配方重复停滞警告均未触发。缺少原生绑定的失败仍可在工作集中看到。

## 独立验收

long-2.7 首份留出在封存候选基础上增加应付为零的合法费率组合。 第二份另行配置授权注册表，把 S02 从 CSV 切换为 JSONL，保留可读取的旧 CSV 作为对照。两个原生验证都在各自的只读工作区执行。原件和提交的 billing.py、audit.json 散列可逐项复核。变体注册表的部署散列与原提交散列分别记录。[留出输入](../../scripts/billing_endurance/long_fixture.py) · [封存和原生调用](../../scripts/billing_endurance/long_run.py)

101 次正式组的候选通过两份留出，共 4 次本地回环。去掉零下限的候选在首份留出得到负五分钟，原生裁判拒绝。按编号猜编码的候选在第二份留出对 S02 返回 30，正确结果为 36，原生裁判拒绝。答复回归覆盖中文错误重放数、声称结算检查零次、否认正确历史引用，并保留人工查阅一个来源和核对整个验收范围的区别。[答复和数据反例](../../scripts/billing_endurance/test_long_fixture.py)

## Magpie 交错复跑

四个样本采用相同的冻结 CSV 候选、保护输入、long-2.7 裁判、28 次总决策上限和 auto/deepseek-v4.1-flash 自动路由。每个样本先做 5 次本地决策，保存两份 S02 预期 62、实得 64 的失败回执，然后冷开同一 Task 继续原指令。执行顺序为基线、新版、新版、基线。真实模型自行选择工具、编辑、验收和答复。四个样本都在最后一次写入后重新验收并提交答复，冷读回各一次。

| 指标 | 基线两份 | 范围投影新版两份 |
| --- | ---: | ---: |
| 正确交付 | 2/2 | 2/2 |
| 冷恢复后首次相关读取 | 第 1、1 次 | 第 1、1 次 |
| 冷恢复后首次可信 PASS | 第 5、4 次 | 第 6、4 次 |
| 到最终答复的真实请求 | 7、5 | 8、6 |
| 同修订同区间重复读取 | 0 | 0 |
| 输入 token | 112,443 | 130,573 |
| 缓存读 token | 65,536 | 73,088 |
| 缓存读占比 | 58.28% | 55.97% |
| 实际 Go 额度 | 0.00532708 | 0.00647124 |

26 笔上游转发与原生决策和用量逐笔匹配，实际 Go 额度合计 0.01179832。两组均符合每百万未缓存输入 0.15、缓存读 0.003、输出 0.60 的等效 list_cost 系数，Go 回执额度约为 list_cost 的 60%。这两对中四个模型样本都在首轮开始检查相关证据，新版两份各增加一次请求。

真实对照的新版构建为 8e06ad9c。检测到带必需域任务的通用停滞提示还会突出探索失败后，补上这一分支的范围过滤，最终构建为 a8fd2150。真实对照使用单验收配方配置。用最终构建本地冷开相同失败点，确认重复提示与实跑发包一致、当前反例进入用户角色，再完成一次修复、验收、答复和冷读回。

## 工程核验与证据

最终构建通过 1,059 项 Rust 测试，3 项按原标记忽略。Python 夹具通过 19 项。原生 1,024 次回环完成 16 阶段，15 次冷恢复保留同一个 Task 和原预算，16 份答复各冷读回一次。完整 long-2.7 离线样本完成八阶段、七次冷恢复和两份留出，合计 30 次本地请求。

原生日志位于 Ubuntu WSL 的 /home/ye_luo/.cache/billing-scoped-convergence.3NxWNg81。comparison.json 保存四臂逐组结果。final-scope-warning.json、final-scoped-native.json 记录配方顺序、覆盖和源码变化。final-closeout-cases.json 记录候选和反例。

```text
cargo build --locked --offline -p agent-tui --bin agent-session
RUST_MIN_STACK=8388608 cargo test --locked --offline -p agent-runtime --lib --test model_output_limit_recovery --test verification_progress_visibility --test autonomous_execution --test turn
python -B -m unittest discover -s scripts/billing_endurance
python -B scripts/doc_consistency.py
git diff --check
```
