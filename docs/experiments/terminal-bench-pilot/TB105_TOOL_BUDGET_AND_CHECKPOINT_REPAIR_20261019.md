# TB105 工具预算与 checkpoint 一致性修复

2026-10-19。状态：优先的两项 Runtime 根因已完成本地修复和验收；供应商 0，未启动付费窗。检查 ID 和运行实例证据关联仍是后续范围，本报告不称所有根因已修复或原题已完成。

## 故障与生产修复

原 TB103 在装箱时仍把不可用的 `task.complete` 算入 mandatory 预算，挤掉 `task.manage` 后才剪裁关闭工具。现在 Actor 先确定本轮是否为文本终结及关闭权威是否不可用，`RoundSurfacePlan` 在任何装箱计算前排除该关闭工具，随后运行原有排序和 fit 算法。其他 MustSurface、显式 load 优先级、任务需求和 Core 权限保持；遗漏行保留原 demand/origin/cost，满采样槽也保留关闭原因且不重复计数。预算仍为 4096，没有把所有控制工具改成 mandatory。

原生 `Stopped` 回执 API `ok=true`、子进程 `success=null`，会被执行记账接纳为中断失败见证，却被另一套 checkpoint attention 谓词拒绝。现在 `execution_outcome` 统一解释 live 结果与保存见证：API 失败、自然失败退出、Stopped/Cancelled/TimedOut 都不能算执行成功；Running、缺失退出结果和未排空成功不解除失败。API 原始 ok 和 native 字段不改写，失败记录和见证保留，checkpoint 的身份、摘要、任务、范围和边界校验仍执行。这里只表达原执行中断，不自动推断业务缺陷、执行重放或业务 PASS。

生产位置：`crates/agent-runtime/src/actor/model.rs`、`surface.rs`、`execution/state.rs`、`execution/validation.rs`。没有新增生产提示词，`prompt.rs` 和 `budget.rs` 的字节保持。RuntimeActor/Core/OperatorClosureOnly 权威边界保持，普通 final 不产生持久 Task 完成。

## 验证与证据

- 两个关键回归先红后绿：真实 Builtin schema 加载 `fs.mkdir` 后的饱和工具面，以及合法 session 启动身份下 API-ok 的 stop 回执。原始失败日志位于本轮 target 目录。
- 原 TB103 完整回执/参数/checkpoint 模板只读离线重放通过：原 stop 生成的 checkpoint 及序列化往返有效，保留 1 条失败和原生见证；原工具 schema 经当前生产装箱选择 `task.manage`，为 **4030/4096**。没有运行原候选、原裁判或模型。
- 真实 Actor/Core 的离线模型与可信 host 回执集成：拒绝关闭后 `task.manage` 进入实际请求并成功持久更新检查节点；stop 原始回执被 6 次诊断挤出近期环后仍保留见证，checkpoint 写入带校验 envelope 的 store，load_verified 后继续通过 validate。任务仍 active，completed 列表为空。
- 原生状态回归覆盖 stopped、cancelled、timed_out、停止但带 exit0、失败退出且输出未排空、完整成功、成功未排空和 running；含重复观察、恢复往返和不产生可信验证。
- 满遗漏采样槽测试验证关闭 omission 只计一次，并保留业务 MustSurface 和原 cost。已有 schema 拒绝、未知 required tool、文本终结、权限、取消/恢复和身份边界回归纳入 Runtime 全部测试。

| 检查 | Windows | Linux |
|---|---|---|
| agent-runtime --tests | 995 passed / 0 failed / 2 ignored | 997 passed / 0 failed / 2 ignored |
| agent-conformance | 35 passed | 35 passed |
| agent-runtime 全 targets Clippy -D warnings | 通过 | 通过 |
| workspace 全 targets cargo check | 通过 | 未执行 |
| cargo fmt --all -- --check | 通过 | 不重复执行 |

精确命令、退出码、时长、日志 SHA 和测试计数在同名 JSON 以及 `target/tb105-runtime-budget-checkpoint-repair-20261019/*-validation.json`。均 offline/locked；Linux Docker 为 network none、固定已有镜像、源码只读，使用已有缓存/工具链，无下载。没有执行 .NET 测试或全工作区 CI。

初次 Actor 饱和夹具未声明原样本的 context.manage preference，先由断言发现并修正夹具；隔离重放夹具补了 serde 依赖并离线生成锁；Windows 历史长路径哈希读取补了 extended-path 前缀。这些失败保留在日志/过程记录中，不冒充生产成功或旧证据损坏。

## 保留与范围

开工快照 693 源文件；本轮 4 个生产文件和 2 个测试文件变化，其余 **687** 逐 SHA 保持。开工冻结清单 **487** 文件、前次终态审计中 **5941** 个冻结文件哈希、旧用量/控制记录 **29** 项通过。旧 TB95/TB97/TB100 unknown 和 .NET 意外 live 实际调用数/token/账单 unknown 缺口不冲销、不重放；旧报告、原候选、源码副本和付费 ELF 不改写。

本次完整读取本轮生产差异、工具装箱实现及结果判定函数；Actor 装配路径、直接调用方、验证/修复/持久化契约及测试为定向读取，不是全库源码审计。现有 Task/ExecutionState/Checkpoint 继续作为任务真相。

检查 ID 误写不应静默变成成功关联，工作区源码哈希也不证明服务实际加载的代码；这两处引用/目标实例证据缺口本切片尚未修复。原候选 prepared/sequence 落后、缺少成功写入自检和最终切换、延迟超限也未因此消失。没有把旧原题 SQL/命令硬编码到 Runtime，没有宣称真实重复调用率下降或业务已完成；本轮结束不自动创建后继付费测试。
