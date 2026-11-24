# TB173：Terra 原题长流程免费准入准备

**状态：准备通过，尚未启动新付费窗口。** 接续用户“继续”，将TB172修复后的Native与用户指定的`gpt-6.1-terra`准备成一个新的、具体可启动窗口。本轮只做免费准入准备，未执行独立宿主、Native任务或供应商推理，也未创建监督自动任务。

## 已固定的窗口

| 项目 | 具体值 |
| --- | --- |
| 身份 | `tb173-autonomous-e2e-terra-20261027` |
| 模型 / 推理 / 请求档位 | `gpt-6.1-terra` / `high` / `priority` |
| profile | `bounded-long-terra-high-priority-v1` |
| 题目 / 裁判 | 原 `live-database-cutover` / 原独立裁判 |
| 决策 / 转发 | 400 / 460，含原重试约束 |
| 输入 / 输出cap | 16,000,000（含本窗unknown预留）/ 3,276,800 tokens |
| Agent / host | 28,800秒（8h）/ 32,400秒（9h） |
| Core权限 | 原10 grants：5写入范围、5执行前缀 |
| 用户输入模拟 | 原明确委托的1条冻结答复，普通用户输入；不扩Core权限 |
| ELF | TB172新ELF，SHA256 `1ce4c796e15363dd95af754a9d3d0475e83b6d0066372f15108897f12d0bd218` |
| plan SHA256 | `0ed5b41a0a2b410eab4796cc2973a0cbdf3b34abc804be5714b2492f52553178` |

答复文件SHA256 `f7b0ff1e0ba0fd7eb9c51a86ffbcd25388df0e03742d29a259179dc26e7dfcf0`，与TB170冻结来源逐字节相同，按SHA/数量绑定并只读挂载。使用新Task/Native和原始任务包，不导入旧checkpoint、候选、数据库、裁判反馈或旧执行状态。当前身份仅是窗口名称，尚无实际TaskId/RunId。

## 本轮实际检查

- 核对当前`main` / `50bccd2086bb7a6cce6adb7638635bb74440f027`及TB172的790项源码/文档基线，开工漂移0；新ELF和TB172封存SHA一致。
- 在Linux使用真实`--prepare`生成新身份，保持原Compose字节；preflight核对原40文件、profile/runner/host/Windows launcher/controller哈希及Native能力，blockers为空、supplier calls为0。
- 只读`/v1/models`中存在Terra，6个固定镜像ID和`linux/amd64`平台正确；Harbor为0.23.0，WSL PID1为systemd。
- 真实Harbor `JobConfig` schema及序列化通过：模型/环境字段为Terra/high/priority，自治和只读答复挂载、400轮、8h、原裁判启用均保持。
- 新ELF在原任务镜像、`network=none`、只读挂载下`--help`退出0，具备`--autonomous`、`--user-replies`、外置state和service-tier能力。
- 原10 grants的范围/前缀没有扩大，audit时覆盖完整8h。独立宿主`execution_binding`核对当前和冻结实现；Windows身份目录未保留，无host/admission/jobs/network-reservation/run-result。
- 只读盘点65个旧题目容器，running为0，全部exited；未删除、重启或修改它们。

这是静态输入、配置、ABI、源和宿主准入检查。新环境服务负载、真实Terra行为、持续迁移质量和原裁判成绩尚未执行。TB172的双平台定向/Native假供应商验证已封存且生产源码未变，本轮没有重复运行广泛套件。请求priority不证明实际优先调度或提速，token/time cap不等于已核实的货币费用。

## 可启动命令与有效期

`pwsh.exe -NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -File scripts/terminal_bench_pilot/launch_independent_e2e.ps1 -Identity tb173-autonomous-e2e-terra-20261027 -EvidenceRelative experiment-evidence`

该命令将启动一个新的真实用量窗口，**本轮未执行**。上一次明确“开始”对应已结束的TB171，原授权带`no_automatic_successor=true`；当前任务入口也要求下一原题窗明确启动，所以本次先形成完整可审阅方案。

当前grants北京时间到期：**2026-10-28T01:14:46.623000+08:00**。要在启动时覆盖完整8h，需早于约**2026-10-27T17:14:46.623000+08:00**，还须预留宿主启动耗时。获本窗口启动指令后应立即重核源/ELF/plan/答复及无admission，确认grant覆盖完整窗，再交既有独立宿主。若等待导致准备失效，按同一已批准模型/范围/cap准备新鲜身份，不静默改原grants、不追加预算或再次询问已明确的范围。

真实运行期间只读监督，不改源码/配置/候选、不探测应用或提供裁判反馈，不重启/重放未知效果、不增加预算或自动后继。最后用原裁判、最终receipt/ledger、Task/checkpoint及两宿主退出审计；不以普通final或宿主exit0替代业务和持久完成。

## 证据和边界

准备证据：`experiment-evidence/tb173-terra-long-window-preparation-20261027/`；未启动运行目录：`experiment-evidence/tb173-autonomous-e2e-terra-20261027/`。

[具体启动方案](../../experiment-evidence/tb173-terra-long-window-preparation-20261027/launch-proposal.json)记录完整模型、cap、plan/ELF/答复SHA、有效期和启动命令。`terra-prepare-command.json`、`route-image-readiness-command.json`、`prepared-window-audit-command.json`含实际命令/exit及源manifest；Harbor配置、ABI stdout、宿主绑定和容器盘点分别保留。

本次生产代码改动0，只更新本报告和两个任务入口。没有提交/推送、远端CI、实际模型推理或真实业务验收。TB172封存、新旧ELF及TB171旧16/18/reward0、5笔unknown及预留保持；本轮证据独立封存于`FINAL_AUDIT.json`。
