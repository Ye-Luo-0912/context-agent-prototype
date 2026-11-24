# TB271 Windows 验证暂存和临时目录

2026-11-19。工作树 `codex/tb194-bounded-continuation`，开工 HEAD 为 `ca9a83af50c03ea5194c1999c13b8bf9b4f69491`。

## 代码改动

Windows 验证暂存在打开输入条目前排除指定的私有状态子树。此前输入根覆盖该子树时，暂存会先读取和计量它的文件，再从副本中剔除。用大于现行单文件读取上限的私有日志复现了启动前失败。修复后，私有子树退出扫描，同目录下的获准输入仍进入副本。[暂存和回归](../../crates/agent-workspace/src/isolation/delivery.rs) [扫描入口](../../crates/agent-workspace/src/isolation.rs)

Windows 验证将 `AGENT_VERIFICATION_SCRATCH`、`TEMP`、`TMP`、`TMPDIR`、`HOME`、`CARGO_TARGET_DIR` 和 `XDG_CACHE_HOME` 绑定到同一个 AppContainer `Temp` 目录。目录从当前容器的 SID 查询。Windows 在进程启动时会设置容器自己的 `TEMP` 和 `TMP`。旧实现给其他别名分配了第二个目录，所以写到 `AGENT_VERIFICATION_SCRATCH` 的文件无法从系统临时目录读回。Job 确认退出后，现有保留记录通过原 Profile 身份回收临时数据。[Windows 路径解析](../../crates/agent-process/src/windows_offline.rs) [运行和回收](../../crates/tool-runtime/src/verification_sandbox/windows.rs) [AppContainer 环境](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer) [系统目录查询](https://learn.microsoft.com/en-us/windows/win32/api/userenv/nf-userenv-getappcontainerfolderpath)

## 硬配额接入实测

本机运行 Windows 11 Pro，当前进程令牌未启用管理员身份且不持有 `SeManageVolumePrivilege`。NTFS 磁盘配额针对卷上的用户所有权，VHD 挂载需要卷管理权限。两者无法直接充当当前验证进程的单文件和专用临时目录配额。[NTFS 配额](https://learn.microsoft.com/en-us/windows/win32/fileio/disk-quota-limits) [VHD 挂载](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-attachvirtualdisk)

本机的 Dokan2 驱动版本为 `2.2.0.1000`。同版本官方签名的 `dokan2.dll` 和 `memfs.exe` 从本轮缓存运行。标准用户成功在单独测试目录挂载并读写标记。结束样例时留下的挂载链接，经核对测试路径和样例退出后用非递归操作回收。活跃样例的所有者也能用 Dokan API 发起卸载。样例本身没有单文件和总字节硬配额参数。[参考发行物](https://github.com/dokan-dev/dokany/releases/tag/v2.2.0.1000) [样例参数](https://raw.githubusercontent.com/dokan-dev/dokany/v2.2.0.1000/samples/dokan_memfs/main.cpp) [非递归移除挂载链接](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-removedirectoryw)

为样例挂载目录成功设置 AppContainer 访问权限后，容器写入挂载卷仍返回系统错误 5。相同容器可以写入系统默认 `Temp` 和自己的 `LOCALAPPDATA`。接入能够实际强制配额的文件系统，需要核对卷的访问权和其余可写 Profile 路径，并验证中断后的挂载所有权。Windows 的 `max_file_bytes` 和 `max_scratch_bytes` 仍在启动校验阶段拒绝。[启动校验](../../crates/tool-runtime/src/verification_sandbox.rs)

## 复验

Windows 工作区隔离和暂存组通过 17 项。扩展的三入口测试从系统临时目录和各工具别名读回同一文件，强杀测试确认回收已退出配方的 AppContainer `Temp` 和暂存副本，并保留同一状态根下正在运行的配方。Workspace 的 Linux 交叉编译、全工作区严格 Clippy、格式和文档检查均通过。原生测试日志和 Dokan 探针证据保存在 `C:\Users\Ye_Luo\.cache\codex-tb271`。

```text
cargo test --locked --offline -j 2 -p agent-workspace --lib isolation -- --test-threads=3
cargo test --locked --offline -j 2 -p tool-runtime --lib windows_read_confined_recipe_is_shared
cargo test --locked --offline -j 2 -p tool-runtime --lib host_crash_reclaims_its_job
cargo check --locked --offline -j 2 --target x86_64-unknown-linux-gnu -p agent-workspace --lib
cargo clippy --locked --offline -j 2 --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```
