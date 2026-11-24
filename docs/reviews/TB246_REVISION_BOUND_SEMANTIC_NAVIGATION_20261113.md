# TB246 带源码修订的语义导航

2026-11-13。共享工作树分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。

## 生产接线

宿主设置 `AGENT_SEMANTIC_INDEX` 时注册只读工具 `code.navigate`，正常的目录搜索和加载接管工具可见性。输入用工作区相对文件、行列、源码 SHA-256 和操作来定位。解析、校验和显示在 Tool Runtime，Compose 注入宿主配置。仓库无需运行新进程来回答导航，Core 的既有审批与操作身份适用。[目录接线](../../crates/tool-runtime/src/registry.rs)、[宿主接线](../../crates/agent-compose/src/native_services/mod.rs)

准备脚本在外部分析前记录宿主声明的源码与项目配置摘要，分析后核对再原子发布。只保留导航需要的 SCIP 文档路径、符号、位置和角色。全局符号按索引器标识匹配，局部符号按文档隔离。输入行列从 1 开始，列按 Unicode 字符计算。适配器处理 SCIP 旧式区间、新式区间和 UTF-8、UTF-16、UTF-32 三种列号单位。[准备脚本](../../scripts/prepare_semantic_index.py)、[SCIP 协议](https://github.com/scip-code/scip/blob/v0.10.0/scip.proto)

查询时验证当前请求的文件修订与所有声明的分析输入。过期请求、过期索引、未覆盖文件和无法读取的输入都有明确结果。过期输入不会返回语义位置。返回的每个位置带源码修订，输出覆盖仅限该索引的文档，结果数受限时给出相应状态。索引内容按 SHA-256 复用已解析结构，每次导航仍重新核对源码。位置与正文走普通工作区范围，索引文件由宿主从工作区外配置，工具参数没有索引路径。[索引与位置](../../crates/tool-runtime/src/tools/code/semantic/index.rs)、[导航](../../crates/tool-runtime/src/tools/code/semantic.rs)

## 本机实跑

用真实 `scip-python 0.6.6` 索引仓库的 `general_agent_event_flow.py`、现有测试和两个含同名函数、别名、字符串和非 BMP 字符的对照文件。由 `scip v0.10.0` 转出 JSON。索引器在独立本地目录安装，源码及索引均留在本机。第一次生成时，该版本因隔离副本缺少 Git 版本信息报错。给索引器传入显式项目版本后生成了两个有效索引。[索引器用法](https://github.com/sourcegraph/scip-python)

Windows 与 Ubuntu WSL 用同一份索引 bundle 和真实 `agent-session` 完成以下验证。

- 首次模型请求有 11 个 Schema。搜索 `semantic definitions references` 后找到 `code.navigate`，显式加载后为 12 个。
- 从真实测试的 `60:21` 跳到实现的 `187:5`。从实现反查测试引用，能识别带 Unicode 前缀的别名调用，跳过另一模块中同名函数的调用。
- 宿主编辑隔离副本的测试文件后，旧索引返回过期。换入重新生成的 bundle 后，同一个进程返回测试的 `61:21`。用旧源码修订发起查询也收到 `stale_source`。
- 两端的准备脚本从相同输入生成完全一致的 SHA-256。缺少列号编码、输出目标在模型工作区、索引前后输入发生变化的情形均拒绝生成 bundle。

这次使用本地脚本化模型检查实际工具路径与返回内容，外部模型请求为 0。证据位于 `C:\Users\Ye_Luo\.cache\codex-tb246-navigation`，其中 `windows-final-semantic-wire.log` 和 `linux-final-semantic-wire.log` 指向实际请求、事件和各阶段结果。

两端各通过 101 项定向 Rust 测试，覆盖导航 18 项、工具目录 35 项、Compose 原生工具 5 项、Runtime Host 33 项、命名会话 7 项和依赖边界 3 项。使用 `cargo test --locked --offline -j 2` 与 `--test-threads 2`。两端 `cargo clippy --locked --offline -j 2 -p agent-compose -p tool-runtime --all-targets -- -D warnings`、格式、差异与文档检查均通过。证据目录保留按平台分组的日志与 `implementation-sha256.txt`。

## 边界

索引由操作者按语言和项目生成，分析输入列表需要覆盖相关配置与源码，项目结构或依赖变化后由操作者重新生成。缓存保存解析结果，源码修订每次验证。本轮检验的是 Python 的真实索引和通用 SCIP 消费接口。后续可用 Rust 或 TypeScript 的真实导出验证多语言兼容，并在更大项目上测量重复校验的耗时。[使用说明](../AGENT_RUNTIME_SESSION.md)
