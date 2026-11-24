# TB240 当前输入和离线交付边界复审

本轮读完了 demo 运输实现和离线交付模块，沿四种提示布局的展平、真实 `agent-session` 启动、操作员设置、命名会话计划与源码快照分配检查直接调用链。供应商请求和缓存通过对应回归验证。仓库的其他历史模块沿用此前记录的审查范围。

## 发现和修复

1. **demo 可能执行错误的输入。** TB239 的实际仓库试跑在自主回合把 `MODEL OUTPUT BUDGET` 选作用户正文，预期的 `fs.write` 没有发出。Runtime 将当前回合的消息范围与最终提示同时生成，作为进程内字段供 demo 使用。demo 从这个范围读用户指令，也用同一范围内的调用 ID 判断哪个工具已经返回。写入提示陈述工具回执，操作成败由 Core 的类型化事件表达。请求序列化省略此字段。
2. **离线导出和复核被凭据文件阻塞。** 在 TB239 的现有封存基线和交付包上，把设置的 `env_file` 指向不存在的文件，旧版 `--verify-delivery` 退出 1。解析操作员文件时校验路径写法，打开和校验凭据路径归入实际模型环境准备。离线命令由封存基线和交付数据决定结果，真实启动和 `--check-settings` 仍检查凭据位置和可读性。
3. **Windows 同一父目录的两种拼写会留下半成品。** 用真实目录 `Code`，选择 `Code/one.txt` 和 `code/two.txt`。旧版预检通过，分配以 `NTSTATUS 0xc0000035` 退出，留下隔离模式目录。新分配和预检统一在建立隔离模式前检查父目录拼写。已经在大小写敏感文件系统成功封存的同类旧快照仍能打开。

## 验证

- 四种提示布局加入上下文、预算提示和以前的同名工具结果，验证 demo 仍从当前输入派发一次。
- 真实命名自主进程分别用允许与拒绝策略处理同一 demo 写入。检查 Core 工具结果、文件字节和原目录。
- 真正运行导出和复核时使用缺少凭据文件的操作员设置，继续覆盖错误检查点、变化的可写副本及交付篡改。
- 验证混合大小写在新分配前被拦截，另验证已存在的大小写敏感基线仍可读取。

```text
cargo test --locked --offline --no-fail-fast -j 2 -p agent-contracts -p agent-workspace -p agent-compose -p agent-runtime -p agent-tui -p provider-openai --lib --test named_sessions --test operator_session --test cache_wire_flow --test adaptive_cache_flow -- --test-threads 2
cargo test --locked --offline -j 2 -p agent-tui --bin agent-session -- --test-threads 2
cargo clippy --locked --offline --workspace --all-targets -j 2 -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

Windows 和 Ubuntu WSL 分别通过 1469 和 1474 项库与集成回归，各跳过 4 项。范围包含缓存请求捕获和自适应缓存。另有两端各 9 项 `agent-session` 二进制单元测试通过。两平台全工作区严格 Clippy、格式和文档检查通过。

用上一轮的实际仓库范围重跑内置 demo，两端各选中 15 个文件、622743 字节。通过真实 `agent-session --isolated --goal` 在隔离副本生成 `hello.txt`，关闭后导出并取得相同的离线复核回执。原项目的对应路径未改变。Windows 额外用已经存在的 TB239 交付包复核缺失凭据的设置，摘要与旧回执一致。Windows 的混合大小写示例预检和新分配均拒绝错误写法，更正后同一个会话名可用。真实供应商请求为零。

当前按会话名定位交付复核仍需可定位的原项目路径与封存基线。跨主机搬运与将项目功能验收绑定到结果树摘要是后续范围。
