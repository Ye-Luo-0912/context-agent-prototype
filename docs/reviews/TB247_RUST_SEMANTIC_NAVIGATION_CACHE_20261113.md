# TB247 真实 Rust 导出与语义导航缓存

2026-11-13。共享工作树分支 `codex/tb194-bounded-continuation`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。索引和基准均在工作树外的副本中运行。

## Rust 导出和导航

用 rust-analyzer 0.3.3057（2026-09-21 独立发布）索引本仓库 20 个 crate 的实际源码。索引命令为 `rust-analyzer scip <copy> --output <index.scip> --config-path <config.json> --exclude-vendored-libraries --num-threads 4`，Cargo 离线，实验配置关闭构建脚本和过程宏，使用 `scip v0.10.0` 的 `print --json` 转出数据。初次生成耗时 147.41 秒，峰值约 4.58 GiB，导出 560 份文档与 835,862 个 occurrence。导航字段精简后仍约 83 MB，超过当前 16 MiB 单包上限。rust-analyzer 日志含重复符号与无名模块诊断，以下验收覆盖有直接实证的导航位置。[rust-analyzer SCIP 实现](https://github.com/rust-lang/rust-analyzer/blob/2026-09-21/crates/rust-analyzer/src/cli/scip.rs)

初次试跑在 `ToolCatalogSearchPage` 返回 `ambiguous_symbol`。实际导出同时包含跨整份文件的模块区间和更窄的符号区间。Runtime 现在选择被所有候选范围包含的最具体符号，等范围和交叉范围的冲突继续报告歧义。实际 `agent-session` 在 Windows 与 Ubuntu WSL 均从 `agent-runtime/src/capability/mod.rs:2092:26` 跳到 `agent-contracts/src/discovery/catalog_page.rs:21:12`，并从定义反查到 Runtime 和 Tool Runtime 的引用。外部模型调用为 0，模型回合由本机脚本驱动。[范围选择](../../crates/tool-runtime/src/tools/code/semantic/index.rs)

在隔离副本的定义文件前插入一行后，旧索引以 `stale_index` 拒绝旧位置。用 rust-analyzer 重新生成同一范围的索引，宿主原子替换 bundle，同进程返回第 22 行。旧修订的反查以 `stale_source` 拒绝。两平台共用 WSL 生成的真实 Rust 索引，分别运行自己的 `agent-session`。[导航与校验](../../crates/tool-runtime/src/tools/code/semantic.rs)

## 缓存与校验

解析时共享全局符号字符串，建立符号到文档的反向查找。重复查询仍按 bundle 内容的 SHA-256 复用解析结果。索引哈希移出异步执行线程，解析缓存的发布串行化。同一次查询将已声明的源码和配置集中交给阻塞 I/O 线程，仍逐文件通过原有的工作区受限打开，逐块读取并验证内容哈希。只保留本次需要转换位置的源码。原始查询文件在返回前重新校验。准备和校验规则沿用 TB246 的声明输入范围。[源码校验](../../crates/tool-runtime/src/tools/code/semantic/basis.rs)、[受限文件读取](../../crates/agent-workspace/src/lib.rs)

压测使用相同源码、同一 `ToolCatalogSearchPage` 的定义和引用请求。兼容基线只包含范围选择修复。小分片为 4 份文档、12,047 个 occurrence、26 项输入和 1,191,475 字节。大分片为 103 份文档、158,106 个 occurrence、641 项输入和 15,821,952 字节。大分片每次核对 17,217,548 字节的输入。索引位置来自真实导出，工具计时从 dispatcher 调用开始，包含导航、读取、校验和输出。模型 HTTP、任务编排和索引器时间独立测量。

Release 主对照为每平台三轮交替运行，每轮每种操作 12 次。每轮剔除该操作的首个样本，余下每种操作 33 次。Windows 的索引和源码位于本机 NTFS，Ubuntu WSL 的 Release 主对照位于 ext4。另测 Ubuntu WSL 仅把索引放在 `/mnt/c` 时的表现。开发构建和挂载盘结果分别保留。

| 分片与操作 | Windows P50 前 → 后 | Windows P95 前 → 后 | WSL P50 前 → 后 | WSL P95 前 → 后 |
| --- | ---: | ---: | ---: | ---: |
| 小分片定义 | 12.73 → 8.35 ms | 14.04 → 9.34 ms | 18.25 → 6.09 ms | 22.88 → 7.17 ms |
| 小分片引用 | 12.83 → 8.25 ms | 15.86 → 8.98 ms | 17.00 → 7.76 ms | 23.31 → 9.32 ms |
| 大分片定义 | 355.43 → 149.60 ms | 418.26 → 181.05 ms | 584.20 → 47.86 ms | 662.40 → 66.32 ms |
| 大分片引用 | 355.74 → 181.97 ms | 419.04 → 244.62 ms | 593.13 → 47.53 ms | 650.75 → 61.81 ms |

优化后大分片的所有热样本命中解析缓存。Windows 的索引读与哈希、源码核验、符号查找中位数分别约 16、130–160 和 0.1 毫秒。Ubuntu WSL ext4 对应约 15、29 和 0.2 毫秒。仅把索引放到挂载盘后，优化版定义和引用中位数为 153／171 毫秒，挂载盘路径每项有 7 个热样本。现阶段进一步优化优先看不可变、内容寻址的索引分片。要避免全量读取可变源码，需要先建立可核验的变更序列、重启复位与漏报回退。相同大小和修改时间无法建立源码内容身份。

Windows 与 Ubuntu WSL 各通过 68 项定向测试，覆盖导航 18、目录 35、受限文件读取 5、命名会话 7、依赖边界 3 项。双平台通过 `cargo clippy --locked --offline -j 2 -p agent-workspace -p tool-runtime --all-targets -- -D warnings`。

## 可复核证据

本机证据在 `C:\Users\Ye_Luo\.cache\codex-tb247-rust-index`。含 rust-analyzer 发布摘要、两个生成日志、输入摘要、索引分片、`queries.json`、基准 JSONL 和实际模型请求。Windows 实跑目录为 `rust-wire-vqjc5jwo`，Ubuntu WSL 的请求复制到 `rust-wire-387s5liv`。旧范围行为、兼容基线和优化后的二进制分别保存。
