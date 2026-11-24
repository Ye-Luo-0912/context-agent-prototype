# 自主 benchmark 宿主生命周期与持久账本

2026-10-02，**IMPLEMENTED_ZERO_SUPPLIER_CHECKS_PASSED**。此次完成运行基础设施切片，没有新付费窗口、模型调用或正式 benchmark 成绩。TB66 仍为 `NOT_GRADED_HOST_LOSS`，其第99笔未知请求、缺失最终回执和原证据保持。机器记录见 [HOST_DURABILITY_20261002.json](HOST_DURABILITY_20261002.json)。

## 故障边界及复现

普通 WSL 启动客户端被终止后无法独立保住 Linux 子进程。使用12秒、仅写本地计数的零供应商 sentinel，待首次落盘后终止本次 `wsl.exe`：3秒后计数仍为0，预定的结束文件未出现，进程属于 `/init.scope`。证据在 `target/host-lifecycle-precheck-20261002/result.json`。初始夹具的5秒冷启动等待不足，已改为30秒再执行此复现；不把启动等待错误算作 agent 故障。

单用 systemd 仍不够。本机第二次实际反例中，提交 WSL 客户端结束后，普通用户 systemd 服务继续到计数29，随后 WSL 不再运行，服务的最终结束文件未写出。保留 `target/host-lifecycle-local-20261002-1790946961769542900` 的原记录。由此增加独立 Windows 会话持有者，而没有修改全局 WSL 配置。这两类复现证明启动方式的生命周期缺口，不能证明 TB66 是被应用更新、特定 Job Object、WSL shutdown 或用户操作终止。

最终方案的真实测试由 Windows Task Scheduler 托管隐藏的单次 PowerShell waiter，waiter 持有 WSL 会话，systemd 托管 Linux worker。强制杀死最初的 Windows 提交进程后，worker 计数继续，Linux PPID为1、UID为1000、cgroup属于本身份的 systemd unit，随后 Linux/Windows 两层均写出 exit0。相同身份重复提交被拒绝；测试只在终态之后删除本测试的计划任务定义。证据为机器记录中的 `lifecycle_proof` 引用。宿主 exit0 不是正式评分或持久任务完成。

## 实现及生产接线

- `scripts/terminal_bench_pilot/launch_independent_e2e.ps1`：验证身份及准备时冻结的启动器摘要，独占保存 Windows admission；以当前用户有限权限注册一个无触发器、无自动重启、隐藏的按需计划任务。单次 waiter 不属于原工具调用的进程树；记录实际宿主退出，拒绝再次登记同一身份。
- `scripts/terminal_bench_pilot/independent_host.py`：WSL root 仅提交 systemd unit，实际 worker 使用普通用户，`Restart=no`，独占 host admission，校验计划/宿主/runner 摘要、UID和实际 cgroup。保留 venv Python 入口路径，避免解开 symlink 后丢失 Harbor 依赖。Windows waiter 持有 WSL 到服务结束；没有直接子进程的降级回退或自动恢复。
- `run_autonomous_e2e.py`：新准备计划冻结两层宿主入口，运行前校验受托管身份；原 Harbor 普通 agent、原公开输入、原退出后裁判和400决策/460转发/16M input/3,276,800 output/28800秒 agent 上限保持。宿主9小时为 setup/collection 外壳上限，Windows外壳33300秒；这是有时限的进程管理，不延长 agent 时限，也不能保证强制退出时请求已结算。
- `credential_relay.py`：本入口启用独占 `provider-attempt-ledger.jsonl`。每次转发前先写入有界 admission 并 flush/fsync；有效用量的 settlement 必须持久写入后才释放预约或允许后续请求。预约/结算写失败、文件消失、被替换或截断都会围栏新受理；保留已知观察和预约，不假装结算完成。原合格纯推理重试 journal 和同body/次数/副作用边界保持。
- `inspect_attempt_ledger.py`：只读检查有序摘要链及有界有效前缀，重建已记录用量与未结算预约。损坏或部分尾行明确报告，计数显式只覆盖有效前缀，枚举未完成不视作空集。`may_resume=false`；重建不能授权重放、修改旧 current/final、成为 TaskId 真相或替代 Core/Checkpoint 恢复审批。

账本只记录摘要、预约/用量整数、时间及允许列表中的失败分类，不保存凭证、nonce、请求/响应正文、工具实参或上游异常文本。有效结算仍指本地 relay 观测到的 usage，不代表已核对供应商内部重试或实际账单。其他历史 runner 默认未启用此新账本，不能倒推其旧未知调用。

## 已执行验证

| 定向模块 | Windows | WSL/Linux |
| --- | --- | --- |
| attempt ledger | 7通过 | 7通过；另在实际 `/mnt/d` 临时目录执行7通过 |
| independent host | 3通过、2平台跳过 | 5通过 |
| Windows真实托管/提交者强制退出 | 1通过 | 经实际 systemd worker 验证 |
| 原 relay | 32通过 | 此次未重跑该完整模块 |
| 原流终态 | 7通过 | 此次未重跑该完整模块 |
| 原有界推理重试 | 9通过 | 此次未重跑该完整模块 |
| 原 autonomous e2e 接线 | 11通过 | 此次未重跑该完整模块 |
| 原 pilot | 29通过、1平台跳过 | 此次未重跑该完整模块 |

上述 Windows 定向用例共99通过、3平台跳过；真实托管测试使用显式 `TB_TEST_WINDOWS_HOST=1`。这不是全 workspace CI、实际模型质量或数小时实跑验收。账本行为覆盖真实进程在 SSE 传输中强制退出、无最终receipt仍保留预约、持久失败先于转发拒绝、结算失败不释放预约、合格重试保留旧未知成本、损坏/部分尾行和记录路径丢失；Host行为覆盖实际提交者退出、WSL持有和身份重复拒绝。

真实命令为 `python -B -m unittest discover -s scripts/tests -p test_terminal_bench_<模块>.py`，模块为 `attempt_ledger`、`independent_host`、`windows_host`、`relay`、`stream_completion`、`inference_retry`、`autonomous_e2e`、`pilot`。Linux使用 `wsl.exe -d Ubuntu --cd /mnt/d/Users/Ye_Luo/APP/context-agent-prototype --exec python3 -B -m unittest ...`；实际DriveFS检查显式指定本仓库target临时目录为 TMPDIR。Python AST、PowerShell解析、`git diff --check`、`python -B scripts/doc_consistency.py`通过。未更改 Rust 或重跑付费实验。

初轮回归暴露旧 request-shape 期望缺少已经实现的两个 strict 计数字段，以及接线单测需隔离新 host gate；仅修正相应测试期待/边界，另有真实 gate 反例。强制退出测试的 urllib 客户端曾报 socket ResourceWarning，定位到测试客户端；改为显式持有/关闭 HTTPConnection 后，Linux强制退出用例及 Windows整个账本模块重新通过且无此警告，没有修改生产流协议来屏蔽告警。

完整读取两层宿主入口和 E2E runner；relay以本次改动、准入、SSE收尾/结算、重试及关闭边界为局部读取，相关调用方/定向测试已核对。不存在全仓源码完整审查的声明。

## 留存及下一质量窗口

TB66 的40份原题文件、grant、冻结ELF和5份controller摘要实际核验一致，末条仍为99/unknown，无 `provider-receipt.json` 或 `run-result.json`。没有恢复旧TaskId、清账、重放工具效果或启动应用 probe。新测试创建的计划任务定义已精确清理，旧业务容器/取证卷没有操作；共享工作树原有改动和不相关文件保留，未暂存或提交。

本切片完成后不扩张。后续真实质量窗口仍须独立构建包含之前schema反馈切片的新ELF、固定新二进制/原题/grant/预算身份，再使用新入口运行原完整题；当前默认冻结ELF不会因为源码已修改而自动包含新修复。没有伪造TB66最终费用或成绩。强制主机关机、WSL shutdown、用户注销和供应商内部重试结算不在本次保证范围；此类失联留下账本有效前缀与恢复围栏，不自动恢复。
