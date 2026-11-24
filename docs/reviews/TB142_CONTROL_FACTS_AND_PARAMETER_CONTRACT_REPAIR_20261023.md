# TB142 控制事实与能力参数契约修复

日期：2026-10-23。用户要求“继续 完成修复”，本轮落实 TB141 建议最先处理的两个切片：Runtime 自有只读控制事实、公开能力和参数契约。实现已接入当前工作树的生产路径，供应商调用 0；没有重跑付费实验。

开工分支 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，794 项已有共享工作树状态保持。核对了 TB141 的 717 项源 SHA 后才修改。最终只改 6 个已有源文件，711 项原字节不变；无暂存、提交、release 或 tag。

## 实际故障与修复

### 1. 控制结果在分派边界丢失事实

Runtime 自己执行 `capability.manage`，但 `execution_facts` 把控制结果交回 builtin host 翻译；builtin 并不拥有这个生产者，因此真实搜索、查看结果成为未知事实。批量写入拒绝之后，即使查询没有改变业务文件，范围提示也会退出。

[`capability/mod.rs`](../../crates/agent-runtime/src/capability/mod.rs) 的 `run_manage` 现在为自己执行的 `search/inspect/read_skill` 结果写入原生类型化事实：工作区修改上界为 false、验证意图为 false，不捏造资源版本或 PASS。搜索原有的内部溢出工件行为保持。控制结果从保留名称的自有通道读取这些事实；外部 capability 的原生权威键仍先被清除，伪造控制名称也不能获得事实。普通加载、卸载和无原生章的结果继续保守处理，不从 ReadOnly 声明或显示文字推导安全性。

补测还发现消费端把 `NoSearchMatch` 等只读失败统一当成未知结果，单补生产者仍不足以覆盖查询失败。[`recent_work.rs`](../../crates/agent-runtime/src/recent_work.rs) 现在允许可信修改上界明确为 false 的失败保留原批范围；它不把失败枚举当成空集。未知修改、无章结果和 `CheckFailed` 仍清掉提示。提示仍是历史建议，权限状态保持 unknown，不生成要求、不重放调用、不阻止显式操作。

### 2. schema 与实际支持范围不一致

无插件目录的 Native 组合仍公开 `read_skill`；`inspect/load/unload/read_skill` 缺少 `name` 能通过旧平面 schema；`artifact.read` 的 `reference="none"` 也到执行端才被拒绝。

- 控制 schema 根据组合是否接入插件目录声明 `read_skill`。目录接入后，技能激活和正文访问仍在读取时重新检查；没有把活动技能列表硬编码进恢复状态或 schema generation。
- [`schema_profile.rs`](../../crates/agent-contracts/src/schema_profile.rs) 增加有界的对象 `allOf` / `if` / `then` 必填规则，只允许“外层已要求的字符串枚举字段，选择一组已声明的必填字段”。最多 16 条规则、每条 64 个枚举值和 24 个字段，并计入编译预算。分支不能放宽字段类型或额外字段约束；未知组合、else、嵌套逻辑等继续拒绝。旧编译档缺少新字段时仍可读取，修复提示包含条件必填信息。
- `name` 非空且按操作必填，搜索仍允许没有 `name`。字段说明区分工具名与技能 ID。技能未配置、未找到和读取失败返回相应类型与恢复说明，不再一律提示修改参数形状。
- [`artifact.rs`](../../crates/tool-runtime/src/tools/artifact.rs) 对引用增加命名空间前缀形状检查，提前拒绝 `none`、裸文件名和空前缀。`context://` 仍只返回原有命名空间纠正，不读取 Context。完整 artifact 定位、draft/sealed、血统、摘要和目录约束仍由原定位器与访问检查执行；前缀通过不等于引用有效或获准访问。

新约束初版曾挤占 schema 预算，既有回归检测到了 `task.manage` 被遗漏或余量不足。随后压缩重复说明，没有提高 4096 上限、删除参数约束或降低测试要求。最终完整真实工具组合：无插件目录 `4014/4096`，接入目录 `4028/4096`，分别保留 82、68 余量，均满足原有至少 64 的要求。

当前 OpenAI Responses 适配器原有 `strict:false` 与 schema 原样传输保持。官方文档将严格结构化输出的组合语法限制与非严格模式区分；本轮只验证本地编译、Core 和真实 Native 发出的非严格请求，未验证真实供应商接收新条件 schema，也不宣称严格模式兼容。[Function calling](https://developers.openai.com/api/docs/guides/function-calling#strict-mode)、[Structured Outputs](https://developers.openai.com/api/docs/guides/structured-outputs#supported-schemas)。

## 实际 Native 对照

冻结 TB140 ELF 与最终新 ELF 分别启动一个新 Task，同一份脚本响应、原始文件与授权，仅本地假供应商，共 **24 个合成请求、供应商调用 0**。调用顺序包含缺少 name、裸 artifact 引用、无提供者的技能读取、批量拒绝、写报告、搜索、查看、查看未命中、独立写入和最终报告。

| 行为 | TB140 对照 | 修复版 |
| --- | --- | --- |
| 三个错误调用 | 到处理端才成为 invalid_request | Core schema_mismatch，executed=false |
| 报告后原批范围 | 保留 | 保留 |
| 搜索、查看、查看未命中之后 | 提示已丢失 | 提示持续保留 |
| 后续单目标实际结果到齐 | 提示退出 | 提示退出 |
| 获准 a.txt / 未获准 b.txt | a 成功、b 原字节保持 | 相同，最终文件及报告 SHA 全相同 |
| checkpoint / 持久 Task | 有效 / awaiting_operator_review | 有效 / awaiting_operator_review |

两版 Native 均按审批拒绝退出 3；普通 final 没有伪造持久完成。集成回归还在提示保留后由测试宿主撤销 a.txt 的真实授权，后续 a 写入被拒绝，证明提示没有替代 Core 判断。首个 Native 审计脚本误以为失败分类仅在 `_runtime` 中，在两次进程都结束后报 KeyError；保留原脚本和全部捕获，使用公共契约的两个合法分类位置离线重审通过，没有重跑 Native 或改候选。

该对照固定了模型动作，只证明生产机制和权限边界；调用数两版相同，不是模型自主决策、重复率或费用优化结果。

## 执行验证

| 检查 | Windows | Linux |
| --- | --- | --- |
| Contracts | 230 lib + 7 集成通过 | 相同 |
| tool-runtime | 380 通过、1 ignored | 相同 |
| Core | 172 通过 | 相同 |
| Runtime lib 最终版 | 637 通过、1 ignored | 639 通过、1 ignored |
| Runtime 定向集成 | 212 通过、1 ignored | 相同 |
| Compose 事实/读取授权边界 | 5 通过 | 相同 |
| Conformance | 8 通过 | 相同 |
| 四包全目标 Clippy，-D warnings | 通过 | 未执行 |

本轮通过的依赖检查按最终变化范围复用，最后复核 artifact 新引用测试；没有把重复执行或 tool-runtime 子进程自测输出累加到套件数量。工具完整测试使用单线程；这不能证明旧 Windows 进程清理时序问题已修复。首轮 schema 预算失败、只读未命中消费端失败、早期失败日志均保留。

主要命令与完整参数记录在 `experiment-evidence/tb142-control-contract-repair-20261023/*free-checks.json`。入口：`python .../free_checks.py windows v3 resume`；Linux 在 Ubuntu WSL 中使用相同入口、`linux v3 resume`，并通过固定 Debian 构建器、`--network none`、`--offline --locked` 运行。执行了选定 Rust 文件格式检查、文档一致性和选定 diff 检查。它们是定向本地验证，不代表全工作区 CI。

## 源码、证据与剩余范围

最终源清单 `source-final.json`，SHA `0abf2127c8c6c0f4abe0221a486bee0c83dfacbf49cf620f1f1e1a354eb43916`。最终 ELF SHA `7fa250817014b10a7b7568af85eccfe087ce104a4baa68dc6d32e074616130cc`，构建前后均核对 717 源。中间候选的源快照、构建与失败结果另保留，不冒充最终候选。

机器审计：`experiment-evidence/tb142-control-contract-repair-20261023/FINAL_REPAIR_AUDIT.json`；Native 对照：同目录 `native-proof/summary.json`；最终封存：`FINAL_SEAL.json`。旧 TB141/TB140 冻结文件与历史 unknown 不改写，无后台付费调用、监督或自动后继。

本轮完整读取并修改了上述变更函数及其必要直接调用路径、相关契约与测试；其他模块按相关段落读取，未做全源码审查。TB141 其余建议仍独立待办：Windows 清理根因、编辑完整正文事实统一、验证配方展示和更长混合序列验证。未用本轮短合成对照宣称这些问题已解决或长程业务质量已提高。
