# 长任务收尾与写后证据

## 结论

普通会话有一条可复现的失败路径。模型先读文件、查询项目记忆、改写四个文件，随后两个检查都成功。第 11 个请求仍带有旧文件内容，原实现直到尝试答复被拦后才列出四份需要复查的文件。即使模型完成了读回，较小的中继输入余量还会挡住答复请求。

本次提前展示这些缺口，并让普通会话沿用已有的累计输入重打包机制。模型决定是否读回。Runtime 不自动调用工具，不把检查通过当作文件内容已确认或任务已持久完成。

## 同动作回放

基线为 `c3ec4a5a`。[八组实测记录](RESULTS.json) 中的输入上限为整组共享，冷启动使用独立目录。初始工具轨迹来自[上一轮项目记忆运行](../memory-autonomy-pair-20261221/REPORT.md)前 10 个已结算决策的 20 次工具调用。新目录中只执行限定的本地样例操作。未重发旧模型请求。各组的题面、代码裁判和最终文件摘要一致。

| 对照 | 旧版已送达回合 | 新版已送达回合 | 第 12 包旧版字节 | 第 12 包新版字节 |
| --- | ---: | ---: | ---: | ---: |
| 240,000 输入 | 3/3 | 3/3 | 79,341 | 79,341 |
| 205,000 输入 | 0/3 | 3/3 | 79,340，转发前拒绝 | 48,342 |
| 187,000 输入 | 0/3 | 2/3 | 79,340，转发前拒绝 | 43,003 |

- 这六组都执行同样的 24 次工具调用，顺序、ID 和参数的摘要相同。旧版脚本在第 11 包固定读回四个文件，新版脚本只读取提示中列出的路径。单独的 `OldGuided` 和 `NewIgnore` 对照都没有读回，首轮均被最终证据检查拦下。首次失败会终止后续题面，0/3 代表没有交付，未执行的题面不能算作独立失败。
- 新版第 10 包列出四份文件和 `rollup.public`，第 11 包还列出 `rollup.baseline`。第 12 包不再重复提示。直接比对每份工具结果序列化后的 SHA-256，三个新版答复请求都完整保留了两项检查和四份读回结果。宽松组中第 10 与第 11 包分别额外使用约 428 和 447 字节，没有请求数收益。
- 205,000 组第 12 包前剩余 66,535 个准入单位。中继按请求体字节加 4,096 预留。新版经过两次本地预览，原文仍在，单包缩小 39.07%。187,000 组第三轮只剩 6,237 个单位，最终尝试的必需层及预留仍为 19,546，Runtime 在模型派发前以 `RunInputBudget` 停止。
- 各组代码裁判均通过 8 项。送达要求非空公开答复和 `TurnCompleted`。模拟服务固定回复，前 13 次使用既有消费数列模拟累计压力，后续为固定观测值。没有测量自然采纳、真实答复正确率、生产缓存或资金扣减。新增供应商请求为 0。

## 代码边界

[父请求组装](../../../crates/agent-runtime/src/actor/model.rs) 与[答复检查](../../../crates/agent-runtime/src/actor/model/reply_evidence.rs) 共用同一组文件依赖与回执。新提示直接生效，需要可用的只读 `fs.read`、本轮成功的原生写入、当前版本事实以及仍有版本差异的答复依据。已知检查回执可用时或剩一次后续决策时才有机会出现。仅报告已执行操作不会因为提示新增读回义务。局部范围不能抵消更大范围的证据缺口。文本末轮、已经在执行恢复或没有余量装下提示时跳过。提示为用户角色数据，最多 768 字节，最多八条路径和四项当前检查，超量时保留省略数。

普通会话只有在可信预算反馈包含明确的字节预留规则、传输层能对当前请求准确报价时才使用预留检查。现有 Chat 适配器具备此能力，未扩展到不支持确定性报价的协议。重打包仍走原 Context 预览、预算检查、工具集合和最终消费确认。保留未知预留，完整交换为裁剪单位，优先把验证和读回放在一起，必要时保留最后一次读回。自主任务原有的累计耗尽处理继续生效。[评测传输层](../../../crates/agent-compose/tests/coding_revision_completion.rs) 的本地报价与实际派发使用同一缓存分区前缀。

## 验证

修改前先复现了缺少及时读回提示、超额请求仍派发、必要层装不下仍派发。随后复现了未知用量完全占满输入时漏掉本地拒绝。对应回归已通过。

| 检查 | Windows | WSL2 Ubuntu |
| --- | ---: | ---: |
| Runtime 库 | 931 通过，2 忽略 | 934 通过，2 忽略 |
| Compose 编码与记忆集成 | 26 通过，4 忽略 | 26 通过，5 忽略 |
| 输入重打包、最终覆盖、只读子研究、答复新鲜度 | 16、3、5、6 通过 | 16、3、5、6 通过 |
| 自主执行、输出限制恢复 | 57、9 通过 | 未重复运行 |

[收尾集成回归](../../../crates/agent-compose/tests/coding_revision/delivery_window.rs) 包括模型采纳、忽略、局部确认和只报告操作。还覆盖了[预算不足和未知预留](../../../crates/agent-runtime/tests/input_budget_repacking.rs)以及[最新交换和不完整批次](../../../crates/agent-runtime/src/actor/final_pack_body_tests.rs)。Windows 全工作区严格 Clippy、Ubuntu 两个库及相关测试目标严格 Clippy、格式和文档检查通过。未运行托管 CI 或全工作区 Rust 测试。

本地回归使用 `RUST_MIN_STACK=8388608`，WSL 设置 `CARGO_TARGET_DIR=/mnt/d/cargo-target-linux`。以下为主要检查命令。

```sh
cargo fmt --all -- --check
# Windows
cargo clippy --offline --workspace --all-targets -j 3 -- -D warnings
cargo test --offline -p agent-runtime --lib -- --test-threads=2 --quiet
cargo test --offline -p agent-runtime --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test autonomous_execution --test final_pack_body_coverage --test model_output_limit_recovery -- --test-threads=2 --quiet
cargo test --offline -p agent-compose --test coding_revision_completion -- --test-threads=2 --quiet
python -B scripts/doc_consistency.py
# WSL2 Ubuntu
cargo clippy --offline -p agent-runtime -p agent-compose --lib --test coding_revision_completion --test input_budget_repacking -j 3 -- -D warnings
cargo test --offline -p agent-runtime --lib -j 3 -- --test-threads=2 --quiet
cargo test --offline -p agent-runtime --test input_budget_repacking --test reply_evidence_freshness --test read_only_research --test final_pack_body_coverage -j 3 -- --test-threads=2 --quiet
cargo test --offline -p agent-compose --test coding_revision_completion -j 3 -- --test-threads=2 --quiet
```

本机原始材料位于 `D:\memory-autonomy-closeout-20261221`。用 `python -B -X utf8 D:/memory-autonomy-closeout-20261221/verify.py` 核对本地证据。回环脚本依赖本机原组回执和离线预检目录，限在 WSL 仓库根目录使用。以下命令用当前测试二进制在新目录追加一次纯本机模拟，对应输入上限为 205,000。已存在的结果目录不会被重用。

```sh
python3 -B /mnt/d/memory-autonomy-closeout-20261221/matched.py /mnt/d/cargo-target-linux/debug/deps/coding_revision_completion-11c5b013fbdf3439 guided 205000 Recheck205
```
