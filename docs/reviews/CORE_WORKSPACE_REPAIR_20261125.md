# 核心验证修复与双平台验收

2026-11-25 复验覆盖上次审查记录的六项阻碍、十个稳定失败的用例，以及跨进程 Context 的路径驻留查询。验收源码为 `6d24036e3f8df3d7598c2bffe2e300e72a8e83e7`。Windows 原生和 Ubuntu WSL2 各自从干净检出构建发布包，并通过原生入口驱动同一套任务。[原审查和失败日志](CORE_WORKSPACE_VERIFICATION_20261125.md) · [本次机器回执与日志校验值](core-verification-repair-20261125.json)

## 验收结果

| 项目 | Windows 原生 | Ubuntu WSL2 |
| --- | ---: | ---: |
| Rust 工作区通过 / 失败 / 显式忽略 | 4,318 / 0 / 33 | 4,352 / 0 / 31 |
| 已执行的 Cargo 集成目标 | 111 / 111 | 111 / 111 |
| 格式、严格 Clippy、工作区构建 | 通过 | 通过 |
| 四组 Python 测试通过 / 跳过 | 669 / 22 | 654 / 37 |
| .NET 客户端连真实 Host 通过 / 跳过 | 147 / 1 | 147 / 1 |
| 发布文件校验 / 桌面无界面断言 | 81 / 68 | 81 / 68 |
| 额外原生配额与崩溃回收用例 | 3 / 3 通过 | 3 / 3 通过 |
| 每个受限发布包的请求 / 冷恢复 / 答复冷读回 | 1,024 / 15 / 16 | 1,024 / 15 / 16 |

Rust 覆盖全部 20 个成员。表中按顶层测试程序的最终摘要计数。Ubuntu 另执行工作流定义的两个包分片，分别通过 1,618 和 2,734 项。Windows 执行完整工作区作业。两端均使用 Cargo 1.97.1 和 .NET SDK 10.0.301。发布包在无模型配置时按预期退出，六个正常入口检查通过。

每个平台各启动一个 Task，连续交付 16 个阶段。两端都读回了历史控制证据和当前修订证据。末阶段裁判通过 32 个来源检查、4 个旧接口检查和 2 次重放。长程实跑使用 `0ebda516` 的发布程序。之后的改动限于 Rust 与 .NET 的宿主旅程测试。按最终验收提交重新打包后，两端 `agent-session` 的 SHA-256 均与各自的实跑程序一致。两个长程使用脚本模型和本地 HTTP 回环，供应商模型请求均为 0。[长程入口](../../scripts/billing_endurance/run.py) · [发布包与裁判回执](core-verification-repair-20261125.json)

## 原故障的复验

- **必需正文按修订和行区间核对。** Runtime 按实际装配的请求计入预算。移除重复描述符时保存必需文件的修订和行区间，缩减恢复正文前重新验证覆盖。原始读取和恢复读取都向模型发出了同修订正文，消费确认列出实际送达的条目和区间。异修订反例保留预算缺口。真实本地 HTTP 序列还验证了稳定策略前缀、上一轮外置源文件的实际重读、改版后的正文或版本引用，以及冷恢复后的工件字节。[装箱回归](../../crates/agent-runtime/tests/final_pack_body_coverage.rs) · [跨回合发包](../../crates/agent-compose/tests/kv_production_sequence.rs)
- **收尾使用当前要求的验收结果。** 一次必需失败与六次探索失败换序，两端的真实宿主均报告必需项覆盖 0/1，Task 保持 active。触发交付停滞提示时，提示指向必需检查。必需项通过、六次探索失败的对照均关闭为 completed。恢复后的单元回归还在相同停滞计数下比较两种顺序。模型可以继续选择其他工具验证设想，关闭判断使用当前声明的验收域。[失败范围投影](../../crates/agent-runtime/src/execution/state.rs) · [顺序及恢复回归](../../crates/agent-runtime/src/execution/tests.rs)
- **回放和跨进程查询区分预览与已消费证据。** 对原始 46 事件日志，两次准备、两次失败、零次 ACK，普通回放给两条用户消息记零次消费，恢复回放停在已提交的序号 2。现代日志沿用运行起始屏障识别显式确认语义，旧日志兼容用例也通过。Context 进程适配器单独协商路径历史查询能力，实测已选路径、已选区间和未选区间分别得到对应结果。[原始零确认日志](core-verification-audit-20261125/zero-ack.ndjson) · [回放实现](../../crates/agent-replay/src/lib.rs) · [跨进程回归](../../crates/context-contextcore/tests/read_window_service.rs)
- **Windows 受限裁判完成了原任务。** 原故障发生在 Python DLL 已映射之后。Windows 在创建激活上下文时读取 `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\SideBySide` 被拒绝。宿主为受限配方启用 Windows 的 `registryRead` 能力，并把变更后的沙箱策略版本写入验证身份。原生用例实测系统键可读、系统键写入和私有文件读取被拒绝，同时检查写入配额、跨会话隔离和崩溃回收。[Windows 启动实现](../../crates/agent-process/src/windows_offline.rs) · [微软的 LPAC 能力说明](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer)
- **干净检出可直接进入测试。** 外部付费材料在显式运行该用例时读取。CI 纳入 billing 测试和 JS 夹具运行时。Windows 夹具使用规范临时路径和实际盘符，并显式传递 Git 子进程环境。Runtime 拆开 GC 续跑和模型、工具回执结算的调用栈。Windows 调试版会话与耐久性夹具设置 8 MiB 栈。宿主旅程按实际收到的模型轮次、类型化就绪状态和回合终态推进，覆盖纠正、取消、提交和冷重开。[CI 定义](../../.github/workflows/ci.yml) · [回执结算边界](../../crates/agent-runtime/src/actor/tools.rs) · [双宿主旅程](../../crates/agent-host/tests/host_process_variant.rs)
- **写者交接和界面并发更新有独立回归。** 操作日志和项目记忆在写者结束时显式解锁，回归保留同一描述符的副本，核对并发写者拒绝和合法重开。桌面端串行更新日志原文和可见行。GC 评测使用实际读取需求区分正文与引用。读取复用、原生验证输出和格式恢复按实际工具、字节区间、进程结果和用量核验。[写者生命周期](../../crates/agent-storage/src/lib.rs) · [GC 测量](../../crates/agent-eval/src/hygiene.rs) · [桌面并发日志回归](../../clients/dotnet/Agent.Client.Tests/WorkbenchReviewTests.cs)

## 复核入口

```text
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo test --locked --offline -j 2 --workspace --no-fail-fast -- --test-threads 2
python -B -m unittest discover -s scripts/tests -v
python -B -m unittest discover -s scripts/billing_endurance -v
python -B scripts/billing_endurance/run.py --binary <发布包内的 agent-session> --out <新的测试目录> --stages 16 --confined
```

完整命令、两端独立的运行日志和冷读回结果保存在各自的 `~/.cache/context-agent-core-repair-x7ovvj_p`。机器回执记录最终验收提交、实际长测程序的摘要和关键日志的 SHA-256，可据此复核。
