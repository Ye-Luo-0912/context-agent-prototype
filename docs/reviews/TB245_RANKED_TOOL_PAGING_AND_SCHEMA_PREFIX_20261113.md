# TB245 按相关性分页与工具 Schema 前缀

2026-11-13，基于共享工作树 `codex/tb194-bounded-continuation` 和 HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。

## 分页修复

`capability.manage` 先按相关性排结果，旧实现再按最后一个工具名字过滤下一页。定向回归用三个结果复现，`zzz.needle` 排第一，续页直接丢掉 `aaa.find` 和 `bbb.find`。旧生产二进制在 Windows 和 Ubuntu WSL 搜索 `search` 也能复现，`search.grep` 后返回空页。[回归](../../crates/agent-runtime/tests/host/catalog.rs)

两条工具目录入口复用同一分页逻辑。第一页给出 `next_cursor`，后续页按已排序结果的偏移续接。游标绑定规范化查询、角色和匹配结果的 SHA-256。匹配项的名称、说明、归属或目录状态变化时返回 `stale_cursor`，无效游标返回 `invalid_cursor`。同名旧游标仍可从当前排名中继续。单页按现有正文与元数据上限保留整行，首个多页结果保留完整排名制品，续页可直接用游标。120 项夹具验证了没有漏项或重复，新生产入口的第二页返回 `context.manage`。[分页逻辑](../../crates/agent-contracts/src/discovery/catalog_page.rs)、[Runtime 接线](../../crates/agent-runtime/src/capability/mod.rs)、[内置目录接线](../../crates/tool-runtime/src/registry.rs)

## Schema 顺序和实际请求

Runtime 先按原有规则完成工具选择，再把 dispatcher 配置的基础 Schema 放在前面，其他工具在后。两组内保持名称顺序。活跃调用产生的 `MustSurface` 仍决定可用性和预算优先级，其 Schema 在排序时保留按需工具位置。中间版本曾按当前 `MustSurface` 整组排序，实跑发现执行一次就会把新工具移回前面，最终调整后加载与调用期间 Schema 完全一致。[表面规划](../../crates/agent-runtime/src/surface.rs)

在 Windows 和 Ubuntu WSL 上，用 TB244 二进制及本轮二进制走同一条本地 Chat 和 Responses 路径。每个执行先搜索 `code.symbols`，显式加载，读取真实文件的符号，再卸载并正常结束。两端 Schema 字节结果一致。

| 加载或卸载时相邻请求的公共 Schema 前缀 | TB244 | TB245 |
| --- | ---: | ---: |
| 按顺序完全相同的 Schema 数 | 2 | 10 |
| Chat 的 `tools` 数组前缀 | 1,350 字节 | 5,772 字节 |
| Responses 的 `tools` 数组前缀 | 1,342 字节 | 5,780 字节 |

共享的 Schema 定义内容保持一致。加载后的两个相邻请求有 12 个同序 Schema，卸载后恢复原有集合。因为 Chat 的 `messages` 和 Responses 的 `input` 都先于 `tools` 序列化，完整 HTTP JSON 在本机样本中先于工具数组分叉。Windows 加载前后两次请求的整段公共前缀，Chat 从 3,483 降到 3,358 字节，Responses 从 3,452 降到 3,327 字节。两端各协议的六次请求总量都少 625 字节，来自按需搜索结果省去重复的已加载工具列表。供应商调用为 0。供应商如何将数组、消息和请求路由用于缓存仍待实测。

## 验证与证据

本机证据位于 `C:\Users\Ye_Luo\.cache\codex-tb245-discovery`。分页失败见 `windows-pagination-red.log`。双平台分组测试和编译记录在 `*-final-*.log`。完整请求对比由 `catalog-wire.py` 采集，`compare-wire.py` 汇总为 `wire-comparison.json`，含原始目录名和前缀字节数。独立的本机脚本模型负责决定序列。

同一实际仓库缺陷也在两端用最终二进制重跑。模型通过按需工具定位，先运行失败配方，重启后按原 Task、原截止时间与已用预算续跑，在第 11 次决策完成。首轮仍只携带一处失败引用。两个重建结果树各通过八项独立验收。记录见 `windows-final-cross-file.log` 和 `linux-final-cross-file.log`。

Windows 通过 806 项、Ubuntu WSL 通过 808 项定向测试，两端各有 1 项忽略。覆盖目录契约、内置目录、Runtime 库和 Host、Compose 缓存 wire 与依赖边界。测试参数为 `--locked --offline -j 2` 和 `--test-threads 2`。两端通过 `cargo clippy --locked --offline -j 2 -p agent-contracts -p agent-runtime -p tool-runtime --all-targets -- -D warnings`。中间版本的游标说明使启用技能时的工具预算余量降到 54 个估算 token，低于既有 64 门槛。最终由搜索结果给续页说明，原预算回归通过。格式、文档和差异检查通过。修改文件的摘要见 `implementation-sha256.txt`。
