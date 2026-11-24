# TB100 执行身份链修复版原题原裁判完整复测

## 托管启动里程碑

当前状态 RUNTIME_STARTED_UNGRADED：Task Scheduler/systemd 已接管，真实 TaskId `d2fb5071-5ed6-4b8f-9380-235867897c52`、RunId `c3074313-41a3-494e-9a83-0015356a6a87`、trial `live-database-cutover__5BZsmjg`。已见实际模型和工具执行，本次只读观察中完成供应商转发4次；这是早期进度，不是总次数、原成绩或重复改善结论。控制消息0、应用探针0。522源码/副本、冻结ELF和plan再次核对保持。监督 `tb100` 每15分钟只读跟进；无可操作变化保持安静，终态审计后删除，不创建后继。

以下为启动前的准入准备记录，准备时状态为 PREPARED_PENDING_MANAGED_HOST_LAUNCH；当前状态见上方托管启动里程碑。

用户本次明确授权修复版再跑一次原题原裁判完整付费复测，原配置和预算保持，重点核查重复调用与真正完成。仅此一窗，无自动后继。

- identity：`tb100-autonomous-e2e-execution-lineage-20261018`；前一完整付费窗为 `tb97-autonomous-e2e-algorithm-closure-20261017`。
- ELF：`target/tb100-execution-lineage-retest-20261018/linux-agent-build/agent-tui`，SHA256 `5f62d414a2bbd558092a9dcfca8cf05fcd983deeedca5827f998d3e2f3d38dd8`。
- 冻结 522 份 Rust/Cargo 源码及副本；全部与 TB99 验收快照一致，九份成功验收日志 SHA 已核。
- 原题40文件、controller7文件、原裁判及全部镜像锁保持。
- 逐字段对照 TB97：仅 identity、binary_relative、binary_sha256、grant_sha256、grant_expiration_ms 五字段变化；其余 plan 字段完全一致，grants 除有效期逐项相同。
- 原预算：400 模型决策，460 供应商转发，16,000,000 输入 token，3,276,800 输出 token；agent 28,800 秒，host 32,400 秒。模型/推理参数、上下文/工具预算和重试策略保持原值。
- 离线 network=none 构建成功，原任务镜像下 `--help` ABI exit0；preflight 无 blocker。既有用户授权的 keyless CPAH loopback 通道 TCP 可达，准备阶段供应商调用0。

[当前修复和本地验收范围](TB99_EXECUTION_LINEAGE_ROOT_REPAIR_20261018.md)：Windows/Linux 四包测试1735/1737 passed，各0 failed/3既有ignored；两端 Compose 跨回合真实 Core/Native/Actor 集成各4、conformance各35通过。五包 Clippy、全工作区全目标编译和格式通过。此次复用验收并核实日志与源码哈希，没有重新执行 full-workspace tests、桌面/.NET、MSVC 或远端 CI。TB99 prompt 源码未变；本轮只更换修复后的程序，不追加提示词。

## 执行及审计边界

仅调用一次既有 Task Scheduler/systemd 托管启动器。使用全新原始环境，不导入旧候选、Runtime/checkpoint、数据库或原裁判反馈。运行期间只读监督：不向候选或模型注入反馈，不执行应用探针，不修改候选、运行源码、配置、预算或重试策略；不得重启、重放、另开或追加付费窗口。宿主失败且副作用/用量不明时保留证据和缺口，不自动恢复。

旧 TB95 四笔 unknown（147/364/393/394，输入预留973164、输出98304）、TB97 第190笔 unknown（输入167146、输出24576）及冻结证据保持，不冲销或重放。TB97 首轮 .NET 意外 live 的真实调用数、token 和账单缺口仍为 unknown，独立保留，不能计为零。

终态在新目录按 TB95 口径、TB96 `analyze.py` 方法比较 TB100/TB97/TB96/TB95：区分模型决策与供应商转发重试；报告精确参数重复、排除 `process.session` poll 和同路径/版本/范围成功读取重复。只用完整最终轨迹判断变化；单次试验不能隔离模型随机性或证明供应商降本因果。

分别记录原裁判 reward/18项结果、最终交付与失败证据，以及 OperatorClosureOnly 下 Runtime 持久 Task 状态。普通 final、exit0 或 budget finalization 均不能替代持久完成。核对完整 admission/settlement 账本、全部供应商已知用量及 unknown 预留，区分运行中预留与终态 usage_unknown；核实 source/hash 锁、旧冻结证据和原预算。

最终写入 `TB100_EXECUTION_LINEAGE_RETEST_FINAL_20261018.md/json`，最小更新 CURRENT/NEXT_TASKS，完成审计后删除本窗监督并停止。

准备记录：`target/tb100-execution-lineage-retest-20261018/preparation.json`、`source-manifest.json`、`validation-gate.json`、`old-evidence-lock.json` 和 `linux-agent-build/build-receipt.json`。
