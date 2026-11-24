# TB243 按需工具、代码导航与失败续跑

2026-11-13。基于共享工作树 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。工作范围是 Runtime 模型请求、原生导航工具、验证反馈及命名会话的实际验收。

## 工具发现与导航

Runtime 的普通请求只组装当前工具 Schema。先前的 `tool_catalog/v1` 快照从请求组装移除，生产装包也省去了为渲染该快照而读取全目录的步骤。可见的 `capability.manage` 说明如何按关键词或角色搜索和载入精确名称。已知名称时可直接加载。未加载目录项的状态变化不会写入普通请求。目录和显式搜索由现有 dispatcher 管理。工具加载只改变模型表面，Core 检查操作权限、审批和 effect 身份。工具可按任务需要重复调用，有限授权、任务总预算、输入与输出资源界限各自结算。[请求组装](../../crates/agent-runtime/src/prompt.rs)、[生产调用](../../crates/agent-runtime/src/actor/model.rs)、[目录入口](../../crates/agent-runtime/src/capability/mod.rs)

`code.symbols` 可以扫一个文件或目录。默认仍返回定义，`mode=references` 用完整标识符找跨文件词法提及。提及可能来自声明、注释和字符串。结果按文件标记与 `fs.read` 一致的字节修订，保留扫描覆盖和制品分页。编辑仍可先读取当前源码，再把修订和锚点交给 `edit.patch`。[导航](../../crates/tool-runtime/src/tools/code.rs)

进程已退出并结算为失败时，`verify.run` 从捕获尾部抽取工作区位置和短错误摘要，并保留日志引用。识别常见编译器位置、Rust 编译器指向和 Python 回溯。进程相对路径按配方实际工作目录解释，工作区外的回溯帧留在原始日志。结构化位置和摘要是观察。需要展开源码时，`code.diagnostics` 通过已有的受限文件读取返回当前内容及其修订。同一文件在一次展开中复用读取结果。[诊断与渲染](../../crates/tool-runtime/src/tools/code/diagnostics.rs)、[配方进程接线](../../crates/tool-runtime/src/tools/process.rs)

## 真实跨文件任务

选择活动的交付裁判及其现有测试。把 `validation.json` 写成合法 JSON 数组或 null 时，原裁判在读取 `manifest` 时抛 `TypeError`。Windows 和 Ubuntu WSL 都复制这两个文件的原始字节并启动命名隔离会话。宿主持有独立判定脚本及原始可行交付夹具，配方绑定源码修订。试跑启用已有的 `require_verified_completion` 和 `retain_settled_probe_failures`。基线执行了 7 项检查，2 项出现异常。

1. 首轮模型请求只有 12 个基础及任务工具，通过目录搜索并载入 `code.symbols`。定义定位到裁判函数，提及定位到测试调用。运行 `shape.exact` 得到真实失败，诊断指向 `scripts/general_agent_event_flow.py:204`，原始日志可读。
2. 第 7 次决策后持久写检查点并正常关闭进程。按相同会话名启动新的进程，核对相同 Task、隔离目录、截止时间、预算所有者和已用额度。读取原失败制品后，以原 Task ID 执行 `continue`。
3. 续跑根据保留的文件位置和异常定位源码，读取两个文件当前修订。在一次批准的 `edit.patch` 中修改裁判和补回归。复跑项目及独立判定，共 8 项通过，Core 发出持久 `TaskCompleted`。
4. 关闭后导出隔离差异，独立核对结果树。验收命令重建另一棵结果树，再执行同一宿主配方，8 项通过并写下通过回执。复核回执仍为 `passed`。交付包含两个文件的已验收修复，原项目与宿主持有的独立脚本均核对了字节。

两平台各经过 3 次批准，分别是失败复现、补丁、复验。任务用本机脚本化 Chat SSE 响应驱动，运行时、进程、回合、检查点、真实 Python 测试和独立验收均实际执行。外部供应商请求 0 次。共享工作树的两个业务案例文件仍为原始版本，案例修复在隔离交付中。

## 上下文与缓存实测

Windows 的中间版本保留了失败路径和制品引用，异常正文落在恢复后有界日志片段之间，模型须再读一次原日志。最终把简短异常紧邻失败位置放进现有日志头部，原日志仍可按需读取。恢复后的首个请求实际包含位置和 `TypeError`，模型直接读源码。

| 本机证据 | 中间版本 | 最终版本 |
| --- | ---: | ---: |
| Windows 完成任务的模型决策 | 12 | 11 |
| Windows 续跑阶段模型请求 | 5 | 4 |
| Windows 续跑阶段请求体字节 | 149,902 | 109,265 |
| Ubuntu 最终任务决策与续跑请求 | | 11 / 4 |

用 TB242 的真实发布二进制在相同设置下另取首个请求对照。Windows 首请求为 16,213 → 14,964 字节，Ubuntu 为 16,215 → 14,966 字节。两端的首请求各移除了 1,043 字节目录正文，工具数仍为 12。其余差异包含精简后的能力说明和输出预算提示。这些是本机 HTTP 字节。缓存路由和供应商结算仍需实测。

继续优化可从同一 `call_id` 在决策观察与失败证据里的重复引用入手，按实际首轮需要保留位置、失败摘要、当前修订和一个可取的制品引用。加载不同工具仍会变化 Schema。可用固定任务测量连续决策中工具表面的变化次数及最终 wire 前缀，再对照供应商实际缓存用量。大目录目前可读固定的查询制品，按相关性结果翻页的游标还可单独验证。语言级定义和引用需要单独接入有版本的语义索引。

## 可复核证据

证据位于 `C:\Users\Ye_Luo\.cache\codex-tb243-navigation`。Windows 最终运行目录是 `cross-file-45fof2ha`，Ubuntu 为 `cross-file-pd6r5qa9`，中间版本为 `cross-file-rai5vpdp`。各目录有 `judge-before.log`、分进程 JSONL、各阶段首个请求、`stages.json`、`result.json`、独立验收回执与 `delivery/`。使用 `cross-file.py`、`validation-shape-judge.py`、本地新版 `agent-session` 与 TB242 已验收的旧二进制可复跑。证据目录中的修复快照来自真实工作树源码。

本轮执行的 Rust 构建与定向验证按平台记录在同目录的 `*-final-*.log` 和 `*-verified-*.log`。Rust 使用 `--locked --offline -j 2`，测试使用 `--test-threads 2`。

| 定向验证 | Windows | Ubuntu WSL |
| --- | ---: | ---: |
| Tool Runtime 导航与目录 | 52 通过 | 52 通过 |
| Runtime 提示与装包 | 162 通过，1 忽略 | 162 通过，1 忽略 |
| Runtime 发现与失败证据 | 149 通过 | 149 通过 |
| Compose wire 和原生执行事实 | 7 通过 | 7 通过 |
| 命名会话 | 7 通过 | 7 通过 |
| 合计 | 377 通过 | 377 通过 |

双平台的 Runtime 和 Tool Runtime 严格 Clippy 通过。格式、文档一致性与本轮修改的差异检查通过。初次运行中的提示测试仍断言目录正文存在，调整为检查隐藏工具名称和描述不进入请求，两平台的提示目标已重跑通过。
