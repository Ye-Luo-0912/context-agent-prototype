# TB241 功能验收与交付摘要绑定

## 实现

`agent-session --validate-delivery` 接受操作员设置中明确声明的配方 ID。Workspace 先复核封存基线和交付包，再从未变更的基线文件与 `after/` 重建完整的临时结果树，校验其物理目录身份和结果树摘要。验收的当前目录在该副本内，临时 Runtime 文件目录与输入树分开。整个入口在加载供应商环境、启动 Runtime 或读取当前可写副本前处理。

配方通过已有程序解析、子进程环境规则和 `CommandChild` 启动。程序在观察退出状态、确认受控进程树清理和有界读完输出后再给出运行记录。超时、清理无法确认、可验证的非零退出和交付范围内的文件变化各有明确状态。清理无法确认时保留临时副本路径供定位。

命名会话的 operator 状态目录为每个配方保留最近一次本地回执。回执记录 Task、快照摘要、交付清单摘要、结果树摘要、配方完整定义摘要、开始和结束时间及有界输出。派发前先持久提交 `in_progress`，结果落盘沿用原子替换，避免中断后的查询沿用上一次通过。 `--check-delivery-acceptance` 重新校验交付并比较绑定，查询本身只读取回执。交付和配方变更返回 `stale`，交付完整性错误拒绝读取通过状态。

验收回执描述实际执行过的指定配方。程序用同一已验证结果树做执行前后核对。配方仍以操作员账号的本机权限运行，环境和工具链变化需要新的一次验收来取得新证据。结果保存于本地可信会话目录，Runtime 的 Task 终态和 Core 的验收凭据独立处理。

## 行为验证

- 实际 CLI 集成用临时重建副本运行 Python 验收，读取未改动的基线文件、变更后的交付文件和已删除路径。实时可写副本事先已改动，验收仍使用导出的精确版本。
- 验证缺失回执、通过、非零退出、结果树变化、配方变化、覆盖范围内文件被配方改写、超时，以及篡改交付文件后的拒绝。
- 在 TB240 留存的真实仓库隔离交付上，两平台各跑一次声明的配方，随后将配方修订从 `v1` 改为 `v2`，确认查询由 `passed` 变成 `stale`。供应商凭据文件不可用，真实供应商请求为零。
- Windows 实际中断验证使用同一交付和同一配方先取得通过回执，再开始一次暂停的验收。观察到新的 `in_progress` 已落盘后终止本轮 CLI，重新查询返回 `in_progress` 和退出码 2。

```text
cargo test --locked --offline --no-fail-fast -j 2 -p agent-workspace -p tool-runtime -p agent-compose -p agent-tui --lib --test named_sessions --test operator_session -- --test-threads 2
cargo clippy --locked --offline --workspace --all-targets -j 2 -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

Windows 和 Ubuntu WSL 分别通过 633 和 634 项定向测试，各跳过 1 项。两端全工作区严格 Clippy、格式和文档一致性检查通过。Windows 实际仓库通过回执在本机缓存目录 `tb240-demo-smoke-41mo2_uv/tb241-acceptance.json`，过期查询结果在同目录的 `tb241-acceptance-stale.json`。WSL 的两份记录在 `tb240-demo-smoke-oo8s9kay`。
