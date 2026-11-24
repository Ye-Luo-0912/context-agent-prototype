# TB174：Terra medium 接线及新窗口准备

**状态：medium已接线并通过实际Native离线验证，新的原题窗口已准备、尚未启动供应商。** 用户反馈额度刷新并要求降低思考强度，后续按Terra `high -> medium`落实。已结束的TB173 Native/Harbor不能接回；旧reward0、无18项CTRF和1笔unknown预留不改写。

## 实现和真实验证

新增`terra_medium_profile.py`及runner、Linux host、Windows launcher明确allowlist，固定`gpt-6.1-terra / medium / requested priority`。模型、强度、额度、关闭运行状态导入及答复绑定都有免费回归。Windows85项（6跳过）、Linux85项（5跳过），其余通过。

第一版只做配置测试时，真实Native拒绝medium，stderr明确可用枚举缺该值；该次没有events或HTTP请求。保留未准入身份`tb174-autonomous-e2e-terra-medium-20261027`及失败证据，不重写其plan。补齐provider的`ResponsesReasoningEffort::Medium`解析和JSON编码后，旧解析回归先红再绿；Win/Linux provider套件各212通过，严格provider Clippy、全workspace all-targets编译及fmt检查通过。没有放宽协议、默认值、权限、重试或预算。

新ELF在原任务镜像、network=none下经过真实CLI和本地假SSE：11请求精确发送Terra、medium、priority，4阶段显式continue后交回审阅，Task仍未持久完成。新ELF SHA256为`8bf6e4fde640f47af9adc51fa45455b8997ba2095519191e8fad1436b9e9f001`，来源及构建回执保留。真实供应商推理0；未声称实际Terra质量、费用或速度已经验证。

## 具体新窗口

| 项目 | 固定值 |
| --- | --- |
| 身份 | `tb174-autonomous-e2e-terra-medium-r2-20261027` |
| profile | `bounded-long-terra-medium-priority-v1` |
| 模型 / 强度 / 请求档位 | `gpt-6.1-terra` / medium / priority |
| 题目 / 裁判 | 原live-database-cutover / 原独立裁判 |
| 决策 / 转发 | 400 / 460 |
| 输入 / 输出cap | 16M（含本窗unknown预留）/ 3,276,800 |
| Agent / host | 8h / 9h |
| grants / 答复 | 原10 grants、1条原委托答复，SHA/数量及只读挂载绑定 |
| plan SHA256 | `1bef5e4fb2d100b9588aaa0d93ac47afee591851c5c08b801c61a2312686d782` |

新身份使用重建ELF，原40文件、6固定镜像、Harbor schema、ABI、宿主绑定及生产relay配置通过；没有host/admission/jobs/provider账本。旧候选、数据库、checkpoint和裁判反馈不导入。首次准备的旧ELF不支持medium已由真实检查拦下，本次r2重新准备新鲜grants，不修改旧plan。

当前grants北京时间到期`2026-10-28T03:06:26.704000+08:00`；实际启动前仍须覆盖完整8h，否则在同一已明确范围下生成新鲜身份，不静默续旧grant。当前只是可审阅的新窗口，**不是TB173剩余进度或预算的同Native续行**。用户“额度刷新”的信息按用户反馈记录，没有额外供应商smoke验证额度。

[具体启动方案](../../experiment-evidence/tb174-terra-medium-preparation-20261027/launch-proposal.json)包含模型/cap/有效期/哈希/命令。新运行会产生新用量，当前尚未启动。旧窗口已经完成原裁判和收集，无法通过保留容器或旧checkpoint重新获得自治预算所有权；不能以quota刷新退款或重放旧unknown。

证据目录`experiment-evidence/tb174-terra-medium-preparation-20261027/`含首版失败、解析红绿、双平台测试/真实Native wire、重建ELF和r2准入。未重跑冻结付费实验、未人工修复旧候选、未提交/推送或运行远端CI。新增供应商推理0。
