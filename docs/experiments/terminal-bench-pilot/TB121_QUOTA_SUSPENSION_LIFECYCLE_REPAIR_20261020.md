# TB121：额度耗尽时的同进程暂停与恢复修复

2026-10-20。本轮用户选定“继续修复暂停/恢复机制，先做免费验证”。修复及受影响模块验证完成；真实模型调用0、付费复测0。原TB120任务仍未完成，原裁判reward0、12/18保持。本报告不将机制验证当作业务完成、重复率改善或全仓CI。

## 根因和最终实现

旧流程把额度耗尽作为Native终态返回。Harbor随后执行collect/finalize、原裁判和服务停止；keep_containers只保留容器资源，不能保留customer内存统计及Native持有的后台进程。已finalize的原题负载没有无损冷恢复统计接口，因此事后恢复同Task checkpoint不能恢复整个已结束的trial。

本次把暂停放在原请求的传输等待边界。可信relay识别结构化HTTP429 `usage_limit_reached`及整数`resets_at`后，先持久记录该失败尝试及unknown预留，再给同一个Native返回受认证、nonce和截止时间约束的423等待描述。Native不退出，RuntimeActor/Core与已授权的后台服务继续存活，Harbor保持等待原执行，不进入collect/finalize，也不另起Runtime、任务或新授权。

等待期间Native仅GET本地relay状态。宿主使用固定8317管理入口、固定账号指纹和既有token占位替换，读取额度元数据；不发推理试额度，不切账号、重置额度或修改代理。元数据ready后再核原五服务的容器ID、StartedAt、镜像和网络ID，以及同一Native仍活跃且持有有效nonce；核验时间必须晚于ready元数据。随后持久授权一个与原请求SHA相同的纯function推理重试，沿用已有重试包装与Core执行权威。

只有明确配置`--quota-management-config`和`--quota-account-fingerprint`的新鲜原环境可启用，默认关闭。冻结plan只保留配置路径/SHA和账号指纹，凭据留宿主；管理GET不继承代理并拒绝重定向。Native只接收实际配置端点返回的协议，限制私有literal/loopback地址、认证、nonce、deadline与响应大小，拒绝重定向。

## 预算、证据和结束边界

- 不增加提示词，不改模型、原目标、Task、权限范围或工具计划。RuntimeActor仍唯一编排者，Core仍负责授权、effect与恢复；宿主状态只观察传输和环境连续性。
- 同一Native保存已用轮次及进程授权次数；relay保留同一账本。等待后重试继续消耗每请求5、全局60、连续unknown6、headroom1及整窗460转发等原限制。unknown输入/输出预留不退回、不冲销。
- 同一logical_request_index、重试链接与exact-body hash单独核对；额度GET不当模型轮次或供应商转发。durable retry记录缺失、替换、长度变化或写入失败均拒绝后续准入，不重建丢失的日志。
- 原grant和执行deadline不延长；等待计入原墙钟。取消、到期、账号歧义、服务重启/替换或证据失效均停止，不自动重放不确定effect。只支持当前已复现的结构化额度错误；不将EOF或任意429改成无限等待。
- 默认OperatorClosureOnly保持：普通final/exit0/预算结束不等于持久完成。超时只保留可验证的回合前checkpoint，不能伪称最终checkpoint；正常settled失败则核真实最终引用。

## 实际验证

| 范围 | 最终结果 | 限制 |
| --- | --- | --- |
| Windows Python受影响12模块 | 213项，200通过、13平台跳过，0失败/错误 | Harbor/POSIX/符号链接类跳过由Linux补跑 |
| Linux Python同12模块 | 213/213通过 | Harbor0.23.0及本地替身；真实供应商0 |
| provider-openai库 | Windows199/199、Linux199/199；新增quota4项 | 本地HTTP/metadata，不是供应商集成 |
| Clippy | provider-openai、agent-tui全部targets，`-D warnings`通过 | Linux offline，非全仓CI |
| 格式 | `cargo fmt --all -- --check`通过 | 结构检查 |
| 真实Native | 下列四个network=none隔离场景通过 | 本地合成额度/模型、合成后台服务；无原题应用/数据库/原裁判 |

| 场景 | 结果 | 合成转发 | 模型轮 | 实际重试 | checkpoint事实 |
| --- | --- | --- | --- | --- | --- |
| normal | PASSED | 4 | 3 | 1 | final_retained |
| exhausted | PASSED | 4 | 3 | 1 | pre_turn_only_not_final_completion |
| cancel | PASSED | 2 | 2 | 0 | pre_turn_only_not_final_completion |
| deadline | PASSED | 2 | 2 | 0 | final_retained |

四个场景使用同一最终ELF，均只执行一次Native命令，未重建Runtime。恢复场景在额度不可用期间没有新增推理，同一个后台服务PID持续tick；ready后准确重试原body一次。授权耗尽场景证实已用进程cap没有重新发放。取消和等待到期场景均无后续推理。四份账本链完整并closed，各自保留一笔unknown输入25281/输出16384，所有可用checkpoint的checksum、Task身份及terminal_commit=false均核对。

取消/到期采样显式排除结束前最后一秒的正常清理边界，原始采样全部保留；该证明不声称任务结束后服务仍应存活。早期“退出再restore”原型不能保住Native拥有的进程，未作为交付方案；无效wait_ms、fixture漏项、并发时钟以及心跳短暂读取误判等免费失败记录均保留。最终重定向回归初版直接调用urllib handler错误地预期抛异常，现改为真实回环302并验证没有第二跳请求。上述脚本失败不当作候选业务失败。

最终Python日志：`windows-python-final-051451.log`、`linux-python-final-051458.log`。Rust日志：`windows-rust-provider-final.log`、`linux-provider-032701.log`；Clippy：`host-clippy-032556.log`。真实Native逐案目录及账本见[最终源/二进制/历史审计](../../../experiment-evidence/tb121-quota-suspension-repair-20261020/final-delivery-audit-v3.json)。确切命令保存在`python_checks.py`、`linux_checks.py`、`host_clippy.py`、`run_persistent_native_proof.py`；均位于本次证据根，可按定向场景运行，未执行.NET或全仓测试。

## 源码与冻结审计

交付8个生产文件（6现有修改、2新增）和1个新增Python测试；相对开工snapshot的范围见`repair-scope-v3.diff`，未覆盖共享工作树的其他改动。当前703份源文件保存为`final-source-manifest-v3.json`和`frozen-source-v3.zip`，ZIP SHA256 `d5494b4a0f231924eda2812d1eabcec79d2d831eefa79fcdbb8cd92e22f0a0be`。

最终ELF SHA256 `eebc324fa917328df85e47e43664d99b21efea12a7ed6dbcd7f094c6662c505e`，78822120字节。533项Rust/Cargo构建输入与构建前snapshot一致；后续只有Python metadata重定向防护和测试变化。四个最终Native场景冻结的Python副本均与交付源一致。可变编译cache允许在target；全部实验账本、日志、ELF、源ZIP与冻结原件均在experiment-evidence，未写回target。

原TB120的855份运行/Windows、71份准备、28份supplier0准备、21份重置后审计逐项核SHA/长度保持（975条清单记录）。原5容器仍exited且FinishedAt不变，未启动原服务；四个最终proof容器也已退出，原件保留。旧tb120监督已删除，没有付费collector、自动后继或新预算。

## 保留限制

本修复面向以后显式启用的活窗口，不具备宿主崩溃/Native已退出后的负载内存冷恢复能力。已finalize的TB120仍不能无损续跑，原grant到期未延长。原209轮/437工具与重复统计、原reward0/12项通过和22笔unknown输入3942745/输出540672完整保留；更早unknown、旧target被清理的轨迹缺口及.NET意外live调用/token/账单unknown均未冲销、重放或补造。

本轮没有连接真实管理额度接口或真实供应商，也未运行原题负载/原裁判，因此不能据此认定真实额度等待数小时的可靠性、上游提前EOF根因、实际工具重复率或业务质量已改善。当前交付事实是暂停/恢复路径已生产接线并通过上述免费验证。
