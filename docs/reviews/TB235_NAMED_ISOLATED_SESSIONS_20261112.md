# TB235 命名会话的隔离工作区与恢复

## 启动路径

`agent-session` 与 `agent-host` 的命名入口支持 `--isolated`。新名称下复用既有任务隔离分配器，保存封存源码基线、可写副本和独立状态。会话名称定位存储，分配清单绑定 Task ID。RuntimeActor 按该绑定管理任务和预算，Core 继续管理审批和副作用。

重开时，宿主持有原有的命名会话锁，先查找原分配，核对来源目录和每个保留检查点的工作区绑定，再打开运行状态。已有共享状态不能原地转成隔离分配。隔离模式记录在分配目录之外。分配目录缺失或不完整、有多个分配、检查点属于另一副本时拒绝续跑。只读 `--check-settings` 可以查看同一份存储计划，首次查看不会创建目录，也无需向模型请求。

IPC 入口与 JSONL 入口各自应用运行策略。隔离检查点带有自主执行预算时，IPC 宿主会引导使用原 `agent-session` 操作员设置续跑。工作区分配复用了已有快照限制和排除规则，因此这一步提供独立文件副本和状态。Git 工作树及可导出的差异交付是后续任务。

## 行为验证

JSONL 回归同时打开两个会话，批准它们各自创建 `report.txt`，并确认源目录没有新增该文件。两个任务各生成一个本机夹具 PNG。在任务已到达持久检查点之后，测试终止其中一个子进程。按原名称重开后核对原 Task ID、工作区绑定、已用预算和 PNG 字节，拒绝读取另一任务的制品。重新下达观察指令后，生成请求总数仍为两次。测试还核对源文件在分配后的编辑不会改写原任务副本，并验证共享会话转换、另一工作区的检查点、歧义分配和缺失分配被拒绝。

IPC 回归启动真实 `agent-host` 进程，读取公开快照、编辑夹具副本、终止宿主并按原名称重开。重开后的工作区和副本编辑一致，源文件保持原内容，模型夹具监听器未收到请求。IPC 用例验证宿主工作区重开，JSONL 用例验证实际任务、预算和制品恢复。进程终止发生在已确认持久检查点之后。

Windows 首轮 JSONL 用例遇到本机测试服务的非阻塞套接字继承问题。测试服务显式切换已接收套接字的模式后复验。较长的隔离路径还暴露了两处 Win32 路径长度故障。权威日志现在通过已存在父目录的绝对长路径替换目标叶子文件，保留单次原子替换和写穿标志。受限工作区打开根句柄时由标准库转换长路径，并保留禁止打开重解析点目标的标志及句柄检查。新增超过 260 个 UTF-16 单元的日志打开、压缩和重开回归，命名会话用例也使用更深的状态根。

对当前仓库做的只读文件元数据估算已经看到超过 10 万个普通文件，超过默认快照文件数上限。这次验证用的是范围明确的夹具源码目录。大型共享仓库还需单独选择源码基线与差异交付方式。

Windows 另用内置 demo 在较深状态目录中以 `--isolated --goal` 启动 JSONL 会话，捕获到持久检查点中的 3 次自主决策。随后由 IPC 入口尝试打开同一名称，启动在开放连接前被拒绝并提示用 `agent-session` 续跑。

```text
cargo test --locked --offline -p agent-tui --test named_sessions --test operator_session -p agent-host --test host_process_variant
cargo test --locked --offline -p agent-storage --lib
cargo test --locked --offline -p agent-workspace --lib isolation::tests
cargo clippy --locked --offline -p agent-workspace -p agent-storage -p agent-compose -p agent-tui -p agent-host --all-targets -- -D warnings
cargo fmt --all -- --check
python -B scripts/doc_consistency.py
```

Windows 和 Ubuntu WSL 各通过 22 项入口集成测试与 12 项工作区隔离测试。Windows 通过 38 项存储测试、上述定向严格 Clippy、格式和文档检查。验证使用本机 HTTP 夹具和内置 demo，供应商请求数为零。
