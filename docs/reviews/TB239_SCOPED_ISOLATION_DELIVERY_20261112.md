# TB239 大型项目的隔离范围与离线交付

## 源码范围

`agent-session` 从操作员设置读取 `isolation_sources`。显式文件只打开其祖先和该文件，显式子树只枚举该子树。未选中的兄弟路径不进入源码枚举。原文件数、目录深度、每文件大小、总字节和清单上限仍适用于实际选中内容。固定的仓库元数据、Runtime 状态和生成目录排除仍适用。选定路径必须为无重叠的项目相对路径。

选择排序后写入封存清单和工作区绑定，纳入快照摘要。再次扫描同一范围验证源树稳定，另核对可写副本的初始内容。重开复用原绑定，显式传入另一范围会被拒绝。旧整树快照保留原清单版本和摘要格式。

## 交付和复核

`--export-delivery` 和 `--verify-delivery` 均在启动 Runtime 和模型配置前处理。导出使用命名会话锁和隔离工作区现有的 Runtime owner 锁。导出目标为项目和分配目录之外的新目录。导出对照封存快照与当前可写副本，生成 `delivery.json`、`before/`、`after/` 和 `verification.json`。失败保留部分目录，最终回执缺失的目录不能通过复核。

复核命令重新验证封存基线身份，检查交付目录的完整覆盖和文件 SHA-256，按清单在内存中重建目标文件树的摘要，并与导出回执核对。当前可写副本的内容和 Runtime 检查点不参与复核。复核需要能访问同一个封存基线。哈希证据覆盖字节、路径和 Unix 执行位，任务功能和供应商表现需要各自的验收。

## 验收

- 用低枚举上限构造整树失败的源目录，验证显式选择可分配，父目录中的未选择文件不被复制。
- 校验文本、二进制、删除、空目录和执行位，拒绝输出重用、工作区内导出、运行中导出和交付字节篡改。修改可写副本后原交付仍能用封存基线复核。
- 真实 `agent-session` 回归覆盖预检、隔离、重开、拒绝改变范围、离线导出和离线复核。复核经过外部任务检查点的干扰，验证其不依赖当前 Runtime 检查点。

```text
cargo test --locked --offline --no-fail-fast -j 2 -p agent-workspace -p agent-runtime -p agent-compose -p agent-host -p agent-tui --lib --test named_sessions --test operator_session --test host_process_variant -- --test-threads 2
cargo clippy --locked --offline -j 2 -p agent-workspace -p agent-runtime -p agent-compose -p agent-host -p agent-tui --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

Windows 和 Ubuntu WSL 分别通过 957 和 966 项定向测试，各跳过 1 项。两端严格 Clippy、格式检查和文档检查通过。

在当前共享仓库上实际选择 `AGENTS.md`、`Cargo.lock`、`Cargo.toml` 和 `crates/agent-workspace/src`。每个平台封存 15 个文件、620208 字节。通过本机 HTTP 夹具让 Runtime 在隔离副本新增 `hello.txt`，两端各发出 3 个本机模型请求。关闭会话后导出和独立复核回执相同，Git 可直接比较交付的前后目录，原仓库的对应路径保持原状。Windows 快照记录 0 个执行位，WSL 的 D 盘挂载记录 15 个，摘要保留各自文件模式。Windows 样例在本机缓存目录 `tb239-project-smoke-bpl9t3zk`，WSL 样例在 `tb239-project-smoke-s3pq7j56`。

首轮内置 demo 试跑成功分配并保存会话，预期的写入没有发生。日志确认 demo 将 `MODEL OUTPUT BUDGET` 提示选作当前用户消息。改用本机 HTTP 夹具完成写入和交付验收。真实供应商请求为零。
