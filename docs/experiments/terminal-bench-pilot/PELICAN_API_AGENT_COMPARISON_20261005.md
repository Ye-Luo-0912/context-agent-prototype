# 鹈鹕骑车：直接API与仓库agent对照（2026-10-05）

用户要求清理缓存，并使用同一模型和思考强度比较直接API与仓库agent完成鹈鹕骑车任务。两路均使用gpt-6-luna、Responses、reasoning=max、标准/default模式、请求输出上限16384与相同用户提示词；该模型支持max设置，见[官方模型文档](https://developers.openai.com/api/docs/models/gpt-6-luna)。实际上游为同一`http://127.0.0.1:8317/v1`本地网关，直接API指绕过仓库Runtime，不能冒称直接连接api.openai.com。

| 本组成功产物 | 直接API | 仓库agent |
| --- | ---: | ---: |
| 墙钟时间 | 265.348秒（4分25秒） | 560.707秒（9分21秒） |
| 实际模型请求 | 1 | 4 |
| reported input | 502 | 19560 |
| reported output | 14676 | 13373 |
| reported reasoning | 9790 | 7950 |
| cached input | 0 | 0 |
| SVG文件字节 | 14347 | 11005 |
| XML/viewBox/无外部资源检查 | 通过 | 通过 |

本组agent墙钟为直接API的2.113倍，增加295.359秒，累计输入为38.964倍。它没有产生更多reported output或reasoning。单组样本不能把延迟差全部归因框架，也不能声称固定2.11倍减速；模型隐藏思考工作、输出内容、网关路由与负载未控制。

## 真实生产过程

使用当前生产debug agent-tui.exe，binary SHA固定于initial-plan与结构化记录，清理尝试后仍一致。agent新独立工作区、state和仅SVG写入的Core standing grant；没有AGENT_DEMO、修改产物、人工失败反馈、原Task恢复或新验收成绩伪造。

| agent模型轮次 | 模型等待 | 下一事实 |
| --- | ---: | --- |
| 1 | 91.720秒 | artifact.read发了path/limit，缺required reference；Core schema_mismatch，executed=false |
| 2 | 442.889秒 | fs.write成功写入11005字节SVG |
| 3 | 9.786秒 | capability.manage加载shell.exec；这不授予执行权限，未实际执行shell |
| 4 | 13.433秒 | 普通final/turn_completed后结束 |

4个relay区间累计557.725秒，host wall中剩余约2.982秒，包含启动/收尾/工具/记账；不是纯CPU利用率剖分。本地Rust调度不是这次主要耗时，额外模型轮次和模型生成阶段值得优先分析。agent4/4 model_started/model_used、3/3 tool_started/tool_finished闭合。session_end保存checkpoint，同Task7580553f-40f2-42b3-aab7-36cc7b9cfd0a，task_completed=false，awaiting_operator_review；作品交付不等于持久任务完成。

Root实际查看两张未经人工改图的渲染。两张均能辨认鹈鹕、车轮/辐条、车架、长喙与喉囊、长脖子、翅膀和橙色足。直接版主体较瘦、车座与斜向脚蹬位置更明显；agent版主体更大、背景装饰更多、轮廓更重。没有目测出明显agent质量优势；这是主观观察，不是模型裁判或正式质量分数。

## 首次400与账本保留

初始直接请求明确带background:false，本地网关返回400。只读已有网关usage事件证明错误指向unsupported background parameter。该字段在仓库生产wire本来就省略；因此随后独立、有限的一次兼容请求省略background并明确tools=[]，用户提示词/模型/max/输出上限保持相同。未在原未知relay上重放相同body或清账。

成功产物实际生成顺序为agent后direct-compatible，不能宣称随机或交叉重复试验。首次400单独保留并排除成功耗时，原未知预约input4950/output24576保持；本地网关0-token失败记录不替代供应商结算。全实验6次转发中5次成功报告，1次400未获得原relay reported usage，整体费用完整性未知。不能把首次1.2秒拒绝当API性能。

## 磁盘处理仍受阻

两个此前迁出的C编译缓存重新核验为7308和64341文件、reparse0，用户已明确要求直接删除。新literal Remove-Item仍被自动审批审查拒绝：blocked by policy，无进一步理由，未删除、未换工具绕过，且本片没有再迁移缓存。

D release独立盘点1664文件、reparse0、无活动编译进程；Cargo原生clean --profile release因为混合target根缺少有效CACHEDIR.TAG而保护性退出101，观测释放0字节。没有补写标记或删除冻结实验来强行清理。剩余缓存清理未完成，当前C/D空闲见结构化记录，不能把其他进程/延迟释放引起的卷变化归功本片。

清理尝试前后原TB71 29文件SHA保持、当前agent二进制SHA保持。源码、原裁判/reward0、冻结ELF/grants/ledger/checkpoints/private capture、旧unknown、用户文件与WSL虚盘不进入删除范围。

## 交付与原始证据

- [并排预览](../pelican-api-agent-20261005/comparison.html)
- [API原SVG](../pelican-api-agent-20261005/direct.svg)、[agent原SVG](../pelican-api-agent-20261005/agent.svg)
- [共同提示词](../pelican-api-agent-20261005/prompt.txt)、[结构化完整对照](../pelican-api-agent-20261005/comparison.json)
- 原始请求/响应、typed events、逐attempt/ledger、独立state与收尾：[本次证据目录](../../../target/pelican-api-agent-20261005)

![并排原始产物](../pelican-api-agent-20261005/comparison.png)
