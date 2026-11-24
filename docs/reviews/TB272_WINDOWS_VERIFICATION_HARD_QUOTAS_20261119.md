# TB272 Windows 验证硬配额

2026-11-19 在共享工作树 `codex/tb194-bounded-continuation` 实现。开工 HEAD 为 `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。

匹配的 Dokan 2.2 探针确认，挂载目录的 ACL 之外，应用还需要卷设备的安全描述符。Runtime 在宿主持有的 AppContainer Profile 中挂载专用 `Temp` 卷，给当前用户和具体容器 SID 授权。配额运行先在挂起状态加入 Job，再设置 Untrusted 完整性并恢复进程。普通 Low 完整性目录和 Profile 的其他可写目录受 Windows 的写入限制。这里使用 Windows 完整性和 ACL 边界，宿主自行预授予的其他 Untrusted 可写资源属于另外的授权范围。[Windows 完整性控制](https://learn.microsoft.com/en-us/windows/win32/secauthz/mandatory-integrity-control) [AppContainer 访问检查](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer) [进程接线](../../crates/agent-process/src/windows_offline.rs)

截断、预分配和写入在同一个计量锁下检查单文件和全卷上限。删除后尚有句柄的文件持续占用额度。卷、路径映射和持久配额所有权挂在现有 Runtime 验证资源生命周期内。收尾时先确认 Job 退出，再关闭卷并回收 Profile。强杀后的启动回收只处理已释放独占锁的保留记录，挂载链接用非递归操作移除。[卷适配](../../crates/agent-process/src/windows_scratch.rs) [配额账本](../../crates/agent-process/src/windows_scratch/store.rs) [回收](../../crates/tool-runtime/src/verification_sandbox/windows.rs) [Dokan 2.2 API](https://github.com/dokan-dev/dokany/blob/v2.2.0.1000/dokan/dokan.h)

## 原生验收

Windows 实测使用已运行的 Dokan 2.2 驱动和官方签名的同版本用户库。配置 64 KiB 单文件和 128 KiB 暂存总量，覆盖单文件超限、两份 60 KiB 文件后的累计超限以及释放部分空间后继续写。测试走 `verify.run`、证明刷新和独立交付三个入口。容器自身 Profile 非暂存目录和为该容器明确授权的另一 Low 完整性目录拒绝写入。

强杀测试启动两个独立宿主，在同一回收根下各自占用配额卷。活跃容器对另一个会话的卷写入被拒绝。重新调用 Runtime 启动回收入口后核对原 Job、暂存和挂载只属于已退出的宿主。活跃配方持有的记录保持原样，并由该容器实际写入一个新文件确认仍可继续使用自己的卷。

验证日志位于 `C:\Users\Ye_Luo\.cache\codex-tb272`。实际用户态库通过 `AGENT_VERIFICATION_DOKAN_DLL` 指向 `C:\Users\Ye_Luo\.cache\codex-tb271\dokan-release\x64\dokan2.dll`。

单文件和累计上限均通过了实际写入和设定文件末尾两条测试路径。Windows 定向测试共通过六项。全工作区严格 Clippy、格式和文档一致性检查通过。

```text
cargo test --locked --offline -j 2 -p tool-runtime --lib windows_quota_ -- --ignored --nocapture --test-threads=1
cargo test --locked --offline -j 2 -p agent-process --test windows_verification -- --include-ignored --test-threads=1
cargo test --locked --offline -j 2 -p tool-runtime --lib windows_read_confined_recipe_is_shared
cargo test --locked --offline -j 2 -p agent-process --lib windows_scratch
cargo clippy --locked --offline -j 2 --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```
