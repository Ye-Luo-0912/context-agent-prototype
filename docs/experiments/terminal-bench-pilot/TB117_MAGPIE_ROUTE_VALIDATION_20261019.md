# TB117 Magpie路由验证及完整复测准备

2026-10-19，用户要求尝试已运行的Magpie API路由工具，并在单次验证后明确授权用Magpie新开一次原题原裁判完整付费复测。Magpie当前0.1.1293，本地入口http://127.0.0.1:3425/v1，公开模型列表含codex/gpt-6-luna；Windows与WSL只读GET均HTTP200、42模型，未调用推理。Magpie设置仍用7890，属于更换API中转实现，不是更换代理节点。[官方参考](https://github.com/yetone/magpie/blob/main/docs/reference.md)。

## 实际单次流验证

新identity tb117-magpie-one-forward-20261019，仅1次网关转发、禁止本地自动重试；synthetic probe_result工具未实际执行，不触及旧候选、数据库或Runtime。固定codex/gpt-6-luna / Responses / effort=max，请求输出512，输入总cap24000，输出预留cap2048，90秒绝对时限。实际HTTP200、response.completed及合法value=ok工具调用；response.model为gpt-6-luna。输入3694（cache0）、输出28，未知预留0，relay关闭且active0。4条本地ledger opened/admitted/finished/closed hash有效，完整已知usage与receipt一致。

Magpie路由日志按时间、模型和usage总3722关联到唯一一条：codex/gpt-6-luna、effort=max、status200、done=true、tries1，try内model=gpt-6-luna；该次未依赖其他模型或记录到的重试。初始基于prompt-marker的相关行计数0，后用时间/模型/usage关联并单独保存，未改写原probe-result快照。gateway1与Magpie记录try1不是供应商发票真实调用数证明。settings/providers SHA未变，未修改其他Agent配置、登录账号、代理或路由组。

两次本地包装器构造在任何HTTP/ledger创建前被安全校验拒绝，均0转发；失败记录和新identity独立保留，没有重放已产生usage的请求。真实成功调用及完整账本在experiment-evidence/tb117-magpie-one-forward-20261019；早期0调用和免费回归在tb117-magpie-route-validation-20261019及tb117-magpie-stream-check-20261019。没有输出/复制上游凭据或模型正文。

## 宿主接线与边界

生产宿主新增显式gateway_profile=magpie，锁定upstream3425和upstream_model=codex/gpt-6-luna；native模型仍gpt-6-luna，只有上游model字段由可信宿主加provider前缀。模型请求仍须匹配native model门，不能用请求内容改变上游；带路由前缀的最终wire bytes进入原预留和hash/重试身份记账，ledger/receipt明确区分logical_model和upstream_model。legacy默认路由行为不变；未知profile、混用continuation、路由字段漂移都在准入前拒绝。此切片不修改Rust、提示词、工具、权限或外层预算，不能把换中转当Agent算法改善。

完整复测将用新identity tb118-autonomous-e2e-magpie-route-20261019，仍400决策460转发16M输入3276800输出8小时及v5 60/2/unknown3/headroom1，原题/原裁判不变。准备源/副本/ELF/配置/hash锁和免费回归后只启动这一窗；原ELF可精确复用，因为Rust源未变。Magpie内部tries与本地gateway账本分别审计，不隐藏其账号/内部尝试可观测性限制。所有新证据target外，旧unknown保留，无自动付费后继。

这次小验证不证明长上下文/大工具面/完整业务可通过，也没有隔离此前EOF的全部根因。完整复测源变更和最终免费验证结果另存validation/source manifest；不将本地fixture检查当付费原题成功。

## 最终免费验证与授权窗结果

免费定向Python10模块Windows161运行、160通过1跳过，Linux161全部通过；4Python文件变更、696保持、Rust0，ELF精确复用。真实Harbor构造/原镜像ABI/源与预算锁通过。本地初始pending summary原样留存route-validation-summary-initial.json，付费probe原件未覆盖。

授权的新TB118已真实启动并收尾：原reward0，任务未完成。第5逻辑请求三次response.failed，Magpie内部诊断connection lost mid-reply / unexpected EOF；换路由未解决本次完整任务。详见[TB118最终审计](TB118_MAGPIE_RETEST_FINAL_20261019.md)，不能把本单次小验证通过当完整业务通过。TB117三目录证据单独冻结，未增加付费调用。
