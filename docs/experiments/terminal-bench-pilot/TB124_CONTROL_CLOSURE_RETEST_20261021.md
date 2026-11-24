# TB124：启用暂停/恢复的新身份原题原裁判付费复测

2026-10-21。用户明确授权一次新身份完整付费复测。当前已观察真实Runtime、模型返回及工具执行，尚未评分，不声称任务完成。

- identity：`tb124-autonomous-e2e-control-closure-20261021`；Task：`659d78bf-82e5-426d-963b-786457d841ce`；run：`e546976c-0ca1-40be-a35a-681f4dceef9a`。
- 原模型`gpt-6-luna`、Responses/max、8317→7890、原Harbor提示与权限配置保持。400决策、460转发、输入16,000,000、输出3,276,800、执行8小时；v6全局60重试、每请求额外5、连续unknown6、2/4/8/16/32秒等待下限及headroom1保持。
- 唯一授权机制差异：启用TB123暂停/恢复，固定只读额度来源与账号指纹、max_resumes8、私有host控制路径。等待计入原期限，不延长grant，不换账号、清额度或修改代理。
- 锁定官方原题40文件、commit`452bf305c6daa62fc59061d22133a7cbc7c1572e`、tree`5821e6e3b25686e6460eaa46faa350ae7ec9dd19`及原裁判/缓存镜像。新鲜原环境不使用旧Task、补丁、数据库或裁判反馈。
- 703源码与TB123最终免费验收版本逐字节一致；10控制器副本一致。精确复用ELF SHA256`13d115f72bd4439eda865f59662efcbda1711b627d010f872f8d258e747508c9`，没有借旧二进制冒充新源码。全部本轮账本、ELF、源码ZIP、捕获与冻结证据位于experiment-evidence，target只允许作可变构建cache。

运行根：[本次运行目录](../../../experiment-evidence/tb124-autonomous-e2e-control-closure-20261021)。准备根：[准入锁](../../../experiment-evidence/tb124-control-closure-retest-20261021/preparation.json)、[封存输入](../../../experiment-evidence/tb124-control-closure-retest-20261021/sealed-inputs.json)、[实际启动观察](../../../experiment-evidence/tb124-control-closure-retest-20261021/started-observation.json)。Windows托管根`experiment-evidence/windows-host-a19ba0eedf92b385c37286f8`，systemd和Windows计划任务仅承载一次执行，禁止自动重启/重放。

## 免费准入与实际验证范围

本轮新跑23/23项暂停/恢复定向回归、真实Harbor agent/verifier构造（不start）、Docker元数据/网络选择dry-run（create已抑制）、原镜像ELF帮助/协议标记校验及只读账号额度查询。复用同源TB123的Windows Python205通过+15平台跳过/220、Linux220/220、headless双平台34/34、Clippy/格式及7个真实ELF network=none场景。这不是全仓CI，也不是付费业务完成证据。

Harbor原提示、权限、模型/预算与TB120配置经路径/identity规范化后精确比对；差异只允许新私有quota_control_dir。原grant scope、id、次数限制相同，本新鲜窗口按原规则给出新到期时间；不是延长旧TB120授权。运行期只读观察，不给模型注入反馈，不执行额外应用探针。

## 终态验收口径

终态分别核原裁判reward/18项、实际业务交付与失败、OperatorClosureOnly下持久Task及checkpoint。普通final、exit0、budget finalization均不当持久完成。若本窗没有遇到quota，只记录机制已启用且未触发；若触发，核同一Native/Runtime/Task、后台负载与五原服务连续、等待期间零推理、ready后新鲜环境核验、exact-body/逻辑请求/持久重试准入链及原预算/unknown扣账。

采用本次analyze_comparison.py计算完整TB124并对照可得TB120/TB118/TB116/TB113/TB111/TB108原轨迹，以及TB103保留的更旧终态聚合。精确额外重复为tool+canonical JSON参数的sum(count-1)；只排除process.session action=poll；成功读取按path/revision/start_line/end_line。渲染命中仍计模型工具调用。模型决策、relay转发重试、中转内部尝试和供应商发票分开；不以早期计数、短窗或单次结果证明因果。

历史unknown、旧target清理造成的缺口及.NET意外live实际调用/token/账单unknown全部独立保留，不冲销重放。旧TB120仍reward0、12/18；旧TB122无成绩、Task未完成、3unknown输入605275/输出73728保留。本次是新授权新身份，不称恢复旧已finalize负载。原冻结文件已核SHA；TB121清单里的可变CURRENT/NEXT使用原TB122事先副本核SHA；本轮更新前也另存当前入口，其余冻结条目保持只读。

tb124监督仅跟踪本身份；最终冻结审计后删除并停止，不创建付费后继。宿主失败且用量或副作用不明时仅报告证据缺口，不自动恢复。
