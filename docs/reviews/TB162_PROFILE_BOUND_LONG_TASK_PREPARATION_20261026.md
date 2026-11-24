# TB162：完整长任务启动接线与免费准入准备

日期：2026-10-26，Asia/Shanghai。当前范围来自 TB161 后的“继续”：完成完整复杂题的免费启动准备。本轮供应商调用 0，未创建正式长任务的付费身份、Task 或准入记录；已形成可审阅的一次完整窗方案，等待明确启动指令。

共享工作树为 `main`，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`。没有暂存、提交、重置或清理他人的工作。TB161 的 761 项入口源码在开工时全部匹配；其封存清单 `766222dea50a0e32bdcfdb79743f7cd99a0c49e791e71cd151c6f498769e1ce3` 的 2812 个成员逐字节通过。

## 修复的实际启动问题

原 runner 的 policy、Harbor env/config 和 relay 分别绑定旧 luna/max；仅修改计划标签不能获得用户要求的模型。新增准备阶段专用 `--execution-profile=next-long-6.1-sol-high-default-v1`，执行阶段从冻结计划选择，不能临时切换。新路径的 policy、expected_policy、Harbor config、relay、Linux 宿主和 Windows launcher 共同绑定 `gpt-6.1-sol / high / default / 8317`；legacy 默认路径保留原行为。

新计划记录 profile 名称及 SHA，当前与冻结 profile 必须相同。Windows 在创建启动预留或调用 Task Scheduler 前检查；Linux 在宿主准入、worker 和调用 runner 前检查。`host-admission.json` 绑定 runner/profile/plan，普通用户、systemd cgroup、Restart=no、独占准入和未知启动结果不自动重放仍然保持。

独立 fresh-process 红复现确认：先从工作区导入 Python package 后，向 `sys.path` 插入冻结 controller 目录不会改变已缓存的 package 路径，六个控制器仍来自工作区。这不是“冻结副本存在”就能解决的问题。新 profile 因此固定 11 个控制器文件，要求计划、当前文件、冻结文件逐 SHA 一致；实际模块和 package 路径也必须来自明确的当前仓库目录。先验证磁盘字节及已有模块来源，再 import；网络、relay 和 Harbor 工厂前重复核验。当前进程运行经过核验且与冻结副本字节相同的仓库代码，Harbor 子进程使用冻结副本，不伪称 `sys.path` 已切换所有现存模块。

真实 poisoned-pyc 对照还证实：`-B` 禁止写缓存但仍可读取旧 `.pyc`。新 profile 的 systemd worker 和 runner 都使用 `-B -X pycache_prefix=<out>/private-source-pycache`，执行前拒绝已有文件、目录或悬空符号链接；Harbor 子进程继承相同缓存前缀及 `PYTHONDONTWRITEBYTECODE=1`。目录保持未创建。legacy 和 LocalFixture 参数不变。

本轮完整读取新增/修改函数、profile/host/launcher 直接执行路径和新增测试；遗留 runner 的其余 continuation 逻辑按直接调用局部读取。没有全仓审查，也没有修改 Runtime/Core/Context 的 Rust 生产实现。

## 已执行的免费验证

| 范围 | 实际结果 |
| --- | --- |
| 最终受影响 Python suites，Windows | 128 项运行，116 通过，12 平台/依赖跳过，0 失败 |
| 最终受影响 Python suites，Linux Harbor venv | 128 项运行，124 通过，4 平台跳过，0 失败 |
| 新 profile 与缓存控制器定向回归 | 14 项通过，含真实 foreign-module、package-path 和 poisoned-pyc 对照 |
| 最终宿主隔离定向回归 | Windows 16 通过/4 跳过；Linux 17 通过/3 跳过 |
| 当前 Native ELF 离线构建 | Debian12 builder，network=none，offline/locked，通过 |
| 原任务镜像实际 ELF 启动 | 原镜像 ID、network=none、read-only、pull=never，ABI/CLI markers 通过 |
| 实际 Harbor JobConfig schema | 原 task/verifier/env/agent 配置验证通过 |

最终双平台 suites、宿主定向回归和 Native 捕获的源码清单相同，执行期间源码漂移为空。测试覆盖 profile 剥离/未知值、当前/冻结/runner/controller 哈希漂移、外来模块、已有缓存前缀、原路由/模型/档位/预算、宿主准入与执行参数、原 continuation/quota/网络资源边界。

保留未通过的开发阶段证据：旧 host fixture 漏列既有 `quota_suspension.py`，只补齐一行；最初以 package module 名批量执行 quota 测试，未设置既有 discovery import root，导致 sibling fixture import 失败，最终采用仓库 discovery root 后通过。它们不被描述为生产行为红回归。Native 演练初次因 CLI 拒绝空 grant 文件而停止，随后仅给 unused fixture-local 文件 1 字节写入权限，实际没有工具执行；未扩正式 grant 模板。

## 真实 Native 最终 HTTP

当前冻结 Linux ELF 为 `38496c4e3c2f6e509d06f95536b1604a933ae3431d01842880dfc80cca35d174`，81272536 字节。其 Rust/Cargo 构建输入独立保存，构建期间及收口时核对一致。

最终捕获运行真实 Harbor adapter.run、原 prompt builder、Native CLI、provider serializer 和生产 CredentialRelay；仅将容器 exec 换成本地 subprocess，将上游换成新建 loopback fixture。正式配置仍锁原 8317，没有访问真实 8317。

最终 HTTP 为 `gpt-6.1-sol / reasoning high / service_tier default / max_output_tokens 16384`。Native argv 保留 dynamic、400 rounds、28800 秒和原 required tools；原任务 instruction 精确进入 adapter stdin。既有 CLI 会 trim 最外层末尾 LF，wire 内部原指令保持，因此未声称逐字节包含外层 LF。实际有 12 个工具 schema、0 次工具执行；普通 final 后 Task 仍 awaiting_operator_review，不当持久完成。

旧模型、Fast/priority/auto 和超额 output 均在真实 relay 转发前 400 拒绝。最终捕获只有一次合成转发；raw wire SHA、durable admitted SHA 和 receipt SHA 相同，账本 closed、active0、无 unknown。最终只读审计 60 项全部通过。fixture 5 input/1 output 是合成用量，不是供应商或账单证据；unused 1B grant 也不替代正式进程权限验收。

## 原环境与实际宿主

原题 source-lock：commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`，40 文件/99461720 字节，逐 bytes/SHA 通过，无额外文件。当前真实源位置是 `experiment-evidence/original-source-452bf305`；旧 runner 默认 source/binary 路径已经不存在，所以方案明确提供路径，不回退旧默认。

原任务、裁判及五个缓存服务引用均验证精确镜像 ID/linux-amd64。本机实际 Docker29.1.3、Compose2.40.3、Harbor0.23.0；以现有 Linux venv 验证，未下载或升级依赖。

新建独立 Compose project、私有网络及全新数据库状态，使用原 Compose 和生产缓存镜像 overlay，不 build/pull、不导入旧候选或运行状态。在启动客户写负载前，四表精确为 users50000、products25000、orders1000000、reviews50000；随后原 WRITE_RPS50/READ_RPS250/4 workers 下五服务全部 healthy，main/customer 健康。首轮在负载启动后误用精确种子断言，记录数已增长；修正观察时点后的完整演练通过，两轮 own fixture 资源均安全清理，旧容器 ID 和原源文件保持。

另实际运行 Windows Task Scheduler→WSL systemd 的 LocalFixture：普通 uid1000、Restart=no、40 次心跳、Windows/Linux 退出0。完成后只移除本轮自有 ScheduledTask，保留证据。它验证真实宿主生命周期；新 profile 的选择与拒绝由生产路径测试覆盖，未声称实际跑了新 profile 的完整付费宿主。

本轮没有执行 migration、原裁判或正式 Harbor trial，不产生新业务 grade、实际长程重复率、供应商输入或缓存经济结论。

## 可启动的具体下一窗

[launch-proposal.json](../../experiment-evidence/tb162-long-launch-preparation-20261026/launch-proposal.json) 已固定当前 ELF、13 个启动/控制器文件快照、原源锁、模型/路由、grant 模板、预算以及实际准备/启动 argv。建议 identity `tb163-autonomous-e2e-simple-long-20261026` 目前仅作为未预留的方案字符串，没有创建对应目录或付费身份。

| 项目 | 一次完整窗范围 |
| --- | --- |
| 任务/裁判 | 新鲜环境的原 live-database-cutover、原 original verifier |
| 模型/路由 | gpt-6.1-sol / high / default，Responses，原 8317，不开倍速 |
| Context | 当前默认 dynamic/SimpleContext，保留原完整窗 maintenance=0，不启用缓存实验布局 |
| 决策/转发 | 400 Runtime decisions / 460 gateway forwards |
| Token 上限 | 16000000 input（含 unknown 预留）/3276800 output |
| 时间上限 | Agent 8 小时/宿主 9 小时，Restart=no |
| 重试 | 总 reissues60/单请求10/连续 unknown11/headroom1；先记账、不退 unknown |
| 权限 | 原 Core 五个写入范围及五个 argv prefix、原次数/大小约束；真实准备时生成9小时 grant 并冻结，不静默续期 |
| 运行方式 | 只读监督，不注入 oracle、不人工修候选、不导入旧 Task/候选/数据库、无自动付费后继 |

技术上的本轮免费准备已完成，不需要再等另一轮 Context 微优化。取得这一次完整窗的明确启动指令后，先核对冻结 bundle 和未使用 identity，再生成当时的具体 plan/grants、立即重验 source/ELF/schema/expiry，交给已接线宿主启动。此时的身份和 grant 时间字段才生效，不能复用已过期窗口。

本次仅“继续”承接免费准备；此前用户明确选择的是有界真实对照，所以没有把这次准备自动扩大成 8 小时付费额度。原长窗使用 luna/max，下一窗模型变化必须作为比较混杂因素；最终分别报告原 grade、持久 Task、重复/输入/缓存和 known/unknown 账本。

证据入口：[TB162](../../experiment-evidence/tb162-long-launch-preparation-20261026/)、[最终 Native 审计](../../experiment-evidence/tb162-long-launch-preparation-20261026/native-wire-closed-audit.json)、[新环境](../../experiment-evidence/tb162-long-launch-preparation-20261026/fresh-environment-v2/result.json)、[真实宿主生命周期](../../experiment-evidence/tb162-long-launch-preparation-20261026/managed-host-lifecycle-audit.json)。
