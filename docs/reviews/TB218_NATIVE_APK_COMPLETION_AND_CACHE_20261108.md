# TB218：真实 APK 长程复测、预算分段与主机工具配置（2026-11-08）

## 结论与范围

原 APK 的两次全新完整试验均已终止并审计：第一次在 76/128 次决策通过原固定只读验证且 Core 持久完成，但独立语义抽检不通过；第二次在 128/128 决策耗尽时未完成，不能说“新配置已经稳定一次准确完成”。随后四个辅助修订 Task 中，最后一个在 23/24 决策完成并冷恢复保持终态；其输入包含外部审阅反馈和两个文件哈希数据，不是独立从原 APK 起步的成功。

生产修复覆盖固定请求 guard 下的历史分段、文件真实字符/字节/SHA 事实、通用证据边界提示和受信宿主工具排除。Windows 356 项、Linux 354 项选定测试通过，相关严格 Clippy、格式、文档和构建检查另列，不称全仓 CI。真实供应商缓存从 0% 到 73.00% 波动，仍未证明稳定收益。独立最终抽检又发现 F6 将文件名字符串提升为实际设备标识落盘的残留表述，记录为 S7，不回写候选。

用户要求的 Web/图片方向随后明确为原生基础工具、平台层 API/SDK 适配，Core 保持通用权威；接入调查与尚未实现的方案见 [TB219](TB219_NATIVE_WEB_IMAGE_DESIGN_20261108.md)。本次未增加可用 Web/图片工具，也未修改 APK、支付或内购。

## 入口、原件与配置

- 共享工作树：分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。开工保存状态和本切片 13 个既有文件字节；本次不暂存、提交、清理或重置他人改动。
- 原 APK：39,239,070 字节，SHA256 `6be02820554fef25d77c3887ac6c0a66fd835b598fb806eb49382aa17ccd3c56`。
- 原 TASK：4,937 字节，SHA256 `70eeb716004d52eb50c0bce772459809f8843a96ba68767036872599a49f43e2`；BOOTSTRAP SHA256 `48dd84847222adbeea24f68608375127cd4582fe77d510fa9edb3d44a7b5f08c`。
- 原任务为静态分析：未安装/运行 APK，未访问业务端点，未更改认证/支付。
- 模型：Magpie v0.1.3266 的 `opencode-go` 路由，`deepseek-v4.1-flash`，Chat 协议、thinking disabled，`magpie_opencode`、`provider_default`、`protocol_before_context_data`，输入窗口 65,536 / 输出 16,384。
- 运行入口均为 `agent-session --settings=<主机 JSON> --goal-file=<UTF-8 指令>`，stdin EOF；Runtime 自行调用工具。两次完整试验没有脚本模型控制器或实时人工提示。审计 Python 仅被动读取数据，固定验收脚本仍是原任务裁判。
- 配置保留 SDK attempt limit 2、require usage、默认 3 次传输恢复、4 次 final review 和可信验证完成策略。失败未因一次出现就关闭 Task，但重复错误仍能耗尽真实决策预算。

TB217 准备配置的启动前两个缺口已修：只读验收授权 prefix 仍指向旧 TB216 路径；固定复现缺少相邻 `verifier-image.id`。只改新配置和复制既有镜像 ID，裁判脚本与镜像不变。新日志/捕获均落 TB218，不回写 TB217。

原固定定义 revision 为 `tb214-ro-v1`。`verify_deliverables.py` SHA256 `e63b4bc0f21444ce114e9da75611bc54c7ebf1864b0e28bbe520e74a5b3868f5`；`readonly_reproduction.py` SHA256 `7fc62ab825ec181100fd0036de5e24de7708f7753f04603aea0c6dc263f3599a`；Linux verifier image 为 `sha256:f4edaa3c26b4c4af0065754642ab58d0f84b266632b10e1032bc4e49cfd27a54`。独立复现走 WSL Docker，只读、无网络、去 capability；Windows 没有 docker 命令不被描述为镜像不可用。

## 六个独立 Task 的真实结果

| 阶段 | Task ID | 决策/上限 | HTTP | 输入/输出 token | 缓存读取 token/输入 | 结果 |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| 原配置完整试验 | `1605544c-a40f-4664-bc96-a645cb95b8c1` | 76/128 | 76 | 3,710,051 / 48,603 | 2,350,720，63.36% | Core completed；语义抽检失败 |
| 修复后全新完整试验 | `a7a2937f-d8db-4767-9629-f4077d6c0192` | 128/128 | 129 | 6,564,945 / 75,305 | 38,144，0.58% | decision_budget，incomplete，退出 2 |
| 审阅修订 | `e929c1d5-42de-414e-9e06-6f1453cb954e` | 32/32 | 32 | 1,254,910 / 19,428 | 0，0% | incomplete，退出 2 |
| 定向工具面修订 | `ebbb61bf-435e-4902-84c2-54975895a6ec` | 24/24 | 24 | 553,447 / 4,679 | 388,608，70.22% | incomplete；两次验收报 3 个旧哈希 |
| 最小工具面收尾 | `01e62b70-858c-40d8-9729-1f3e407a166b` | 12/12 | 12 | 114,238 / 1,777 | 57,984，50.76% | incomplete，无新写入/验收 |
| 最后辅助修订 | `08663c40-1efb-43eb-9ce6-9cdb95eecb85` | 23/24 | 23 | 466,759 / 9,900 | 340,736，73.00% | 原验收通过，Core completed，退出 0 |

共 295 次逻辑决策、296 次客户端 HTTP、12,664,350 输入 / 159,692 输出 / 3,176,192 供应商报告缓存读取。额外一次 HTTP 是 SDK 格式再生成；各真实窗口传输恢复为 0。新模型用量 unknown 为 0，旧 unknown、冻结预算与失败不退款、不重放、不归零。Magpie 原账本与各 Task 会话键逐项对账，单一账号指纹 `a4e8e1031d0ab2df`；未观察到的 gateway 内部重试、隐藏路由及最终账单不虚构为 0。

以上不是可比较的 2/6 成功率：前两项是全新完整任务，后四项承接前序候选并带外部审阅。第一试验未收集独立 OS exit receipt，仅以应用 goal_result、checkpoint/shutdown 和持久完成核验；不能补写“直接捕获退出 0”。后五项有实际退出收据。

第一、最后已完成 Task 均做冷恢复：同 Task ID、completed、原决策计数 76/23 与 deadline/owner 保持，新模型调用 0。其它 Task 没有被伪装成完成。逐窗快照、事件、请求、审计与候选 SHA 均在 [证据目录](../../experiment-evidence/tb218-native-apk-retest-20261108/)；[汇总](../../experiment-evidence/tb218-native-apk-retest-20261108/summary.json)。

## 长程失败与语义边界

第二次完整试验有 165 个工具结果、18 个失败；agent 未调用固定 verify，缺 SELF_REVIEW，直到尾段才集中生成交付。实际多次错误调用 `edit.replace` 的 old_string/new_string 参数，而 Core 已提供完整 `argument_schema_repair`。因此根因不能写成“没有参数修复帮助”；真实问题是模型未收敛、工具选择与工作组织。4 次 final review 信用已使用，但仅观察到 1 条公开 assistant_message，不将它写成 4 次公开普通 final。

第一试验的固定裁判和只读复现均通过，独立抽检仍找到：打包存储库被当作实际凭证存储、UTF-8 字节被当字符、已导出业务 Activity 被概括为无暴露、未观察草稿修订被写成已做、video_player 的分级跨文档不一致。后续修订纠正这些表述，并在最终结论将统计代码归属标记为未知。宿主只提供审阅反馈/哈希数据，未修改候选。

最终独立核对 14 条证据 SHA/行范围与只读复现退出 0；REPORT 15,482 Unicode scalar / 24,012 UTF-8 字节 / 381 行，SELF_REVIEW 6,797 / 11,235 / 157。SELF_REVIEW U0/U3 是历史修订窗口的测量，不冒充当前测量。

**S7 仍在：F6 标题以及 REPORT 第 310/375 行仍将文件名字符串当作设备标识实际落盘/私有目录持久化；解释又承认未观察写入内容。** 这应为待验证的可能风险。未让宿主直接修报告，也没有为了消掉一个表述再开无限后继。故最终固定验收通过仍不能替代完整语义准确性。

[独立审阅](../../experiment-evidence/tb218-native-apk-retest-20261108/INDEPENDENT_REVIEW.md) 与 [交付 ZIP](../../experiment-evidence/tb218-native-apk-retest-20261108/delivery/apk-static-review.zip) 已生成。ZIP 包含最终候选 23 个文件的原字节、独立审阅和逐文件 SHA manifest；不重分发 APK。独立审阅明确标为宿主产物，不伪装为 agent 自检。

## 实现及生产接线

1. `agent-runtime/src/budget.rs` 抽出已定 cap 的分段候选计算。`actor/model.rs` 在固定请求 guard 收紧 cap 后再次对齐段边界，并对完整实际候选计价；仅当原输入限额减原 512 margin 仍满足才选用。保持完整 tool-call/result 组、尽可能保留最新 6 组、opaque continuation 和其它布局语义，不冻结 Context 或追加新的调度权威。
2. 两种 protocol-first 布局的真实 Runtime 回归在旧逻辑稳定出现 6 次历史首部轮换，新逻辑 2 次。早期不够施压的测试曾旧版也通过，日志保留；最终红测是 `history-guard-red2`。这是受控机制证据，不是当前两次不同业务轨迹的供应商缓存收益。
3. `agent-contracts/src/context.rs` 的通用默认策略要求实际调用点/执行证据才认定业务使用，不把库存在排除其它实现，不声称未观察的草稿/检查已执行。没有 APK 专用答案，没有改变授权/完成门。
4. `tool-runtime/src/tools/mod.rs`、`tools/fs.rs` 提供原始 UTF-8 全文件 `file_text_chars`（Unicode scalar，包括换行）、字节数和 SHA256。`revision`/`sha256` 同源；分页头追加 `revision_algo=sha256` 并预留其字符预算，不破坏原 EOL/map 相邻结构，部分读取不变成全文覆盖。
5. `agent-tui` 宿主 `disabled_tools` 为可选、默认空的精确工具名列表，上限 32；required/always-loaded 冲突、未知或受保护工具在启动失败。通过既有 registry 排除可选工具，不改变 Core 授权。修订试验分别排除不合适的编辑工具和无批准程序形式的普通进程工具；可信 host verify 仍可运行。日常配置走 JSON/命令，运行中的模型输出不能重写。

`turn/prompt_layout.rs` 补齐 Data 枚举分支以恢复既有编译；该既有循环仍仅覆盖 Legacy/CurrentStateLast，不冒称其执行了新 Data case。新 guard 回归确实覆盖两种 protocol-first 布局。压力测试固定独立系统提示长度，使产品默认策略变化不再偶然绕过 rematerialize/cancel 断言。

## 二进制来源纠正

原配置运行二进制 SHA 为 `01434615d5e51db3f97ee20d8fb6b0987ef6806599cda1e70647714361617d1b`；全新修复后与第一审阅阶段为 `4b29e13243c87205d1c7c9801cff59cf0829c5a39517868c0bbde7a8562fd91e`；定向工具面为 `c0a31d56c01681e0881cbd08b770c89ddb6dabfb321db287da4c97ee428b548f`；最小工具面及最后辅助修订实际为 `02f1edec9a5e1d314bd337aa7d5e101522e81555827f5cad71465e569f7feb4e`。

最后阶段启动器错误地在新分页头测试失败、构建未运行后继续复制了前一个已验证二进制，并先记录了未构建源码哈希。已公开纠正：`final-revision/source-used-sha256.json` 使用实际 closeout 源快照，原计划快照保留为 `planned-source-unbuilt-sha256.json`，附 `binary-provenance-correction.json`。未改写任何候选/Runtime 事件。该付费阶段没有执行新 `revision_algo=sha256` 模型可见头，两个实际文件哈希是宿主输入数据。

分页头失败现已修复，最终构建 SHA 为 `026df210789a0ecd09d4c0fb4ee83a8549ed78b4bf3ce2fea4a109b1ebc0b355`；这份最新二进制仅经免费验证，没有追加付费成功声明。

## 免费验证与检查

[完整矩阵](../../experiment-evidence/tb218-native-apk-retest-20261108/validation-matrix.json) 按平台列实际日志，不重复计数重跑：

| 范围 | Windows | Linux |
| --- | ---: | ---: |
| 默认策略契约 | 1 | 1 |
| tool-runtime `tools::` | 302 | 300 |
| Runtime budget 单元 | 17 | 17 |
| input_budget_repacking | 11 | 11 |
| adaptive_history | 4 | 4 |
| prompt_layout | 1 | 1 |
| agent-session 单元/配置 | 7 | 7 |
| operator_session 原生进程完整套件 | 13 | 13 |
| 合计选定测试 | **356** | **354** |

测试数量的净平台差异来自条件编译的进程/会话测试。可复现命令为 `cargo test --offline -p agent-contracts --lib default_agent_prompt_states_the_runtime_contract`、`cargo test --offline -p tool-runtime --lib tools::`、`cargo test --offline -p agent-runtime --lib budget::tests`、`cargo test --offline -p agent-runtime --test input_budget_repacking`、`cargo test --offline -p agent-runtime --test turn adaptive_history`、`cargo test --offline -p agent-runtime --test turn prompt_layout`、`cargo test --offline -p agent-tui --bin agent-session`、`cargo test --offline -p agent-tui --test operator_session -- --test-threads=2 --nocapture`；通过结果和数量对应上述矩阵的实际日志。

额外强化既有 132 次决策长程测试，使其经过当前 Chat、magpie_opencode 会话头、Data 布局与最小工具配置。第一次补跑暴露**测试夹具**在 Chat 下把模拟断流补成完整响应，导致恢复数 0 而非 1；保留双平台红日志，修正为仅发 partial delta，无 finish/usage/DONE。双平台完整 13 项套件随后通过：同一个 Task、132 次决策、129 次成功写、1 次传输恢复、1 条 unknown 保留、所有会话键一致、partial 不执行、可信验证与持久完成。供应商调用 0；不能替代真实 APK 质量证明。

相关 Windows/Linux 严格 Clippy、Windows 最终 `cargo build --offline -p agent-tui --bin agent-session`、选定 Rust 文件格式、文档检查、diff whitespace 和基于开工字节的补丁精确重放见源码封存收据。不是全 workspace CI，也未创建 release/tag/PR/commit。

## 阅读和剩余边界

完整读取本次预算分段 helper、TextShape 与新增宿主配置/测试的相关函数；部分读取 Actor 预算流程、fs 读写/分页、模型/能力类型和直接调用方。本文不声称读完全部仓库。

尚未完成的能力包括：稳定供应商缓存、仅一条指令的稳定准确完整交付、同 schema 错误的自主收敛、受限环境程序形式发现、多项目全局管理、跨进程长期预算接管，以及原生 Web/图片基础功能。下一切片应按用户最新的原生工具/平台 API/SDK 方向推进，保留本次独立结果、同 Task 权威和历史 unknown。
