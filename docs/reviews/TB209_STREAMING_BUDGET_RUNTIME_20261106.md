# TB209 流式预算准备与真实供应商Runtime执行验证

2026-11-06，本轮减少预算估算和历史投影中的重复复制，并用既有DeepSeek Flash驱动实际Runtime/Core/SimpleContext工具循环。双平台各98项定向检查通过；真实窗口只用4次模型请求完成6次只读工具调用，两个来源版本的回答都正确，公开checkpoint恢复后继续同一Task。窗口已关闭，unknown0。

## 生产优化

原预算路径先复制ModelMessage及opaque载体，随后复制或序列化内容进行计数。历史保留选择会为多个候选窗口重复走这条路径。现在公共contracts提供流式JSON计数器与借用预算视图，Runtime沿原入口使用它们。

计数仍采用每四个ASCII字符一个token、每个非ASCII非空白字符一个token的共享约定。跨写入的UTF-8字符、转义、嵌套值和字段可选性均核对原序列化结果。已知opaque规划估计保留公开字段与参数下限，未知估计继续按完整载体计价；原消息和实际供应商请求不被预算视图改写。序列化失败不再返回0，而以饱和估计排除虚假的空闲容量。

`TurnFrame::checkpointed_messages`从原帧借用保留片段再渲染，省去先克隆完整ToolOutput、facts和metadata的中间帧。工具调用/结果配对、收据顺序、正文共享及完整审计帧保持。生产位置见[共享计数](../../crates/agent-contracts/src/tokens.rs)、[借用预算视图](../../crates/agent-contracts/src/model_budget.rs)、[协议投影](../../crates/agent-contracts/src/model.rs)与[Runtime预算入口](../../crates/agent-runtime/src/budget.rs)。

## 本地性能与一致性

Windows release基准在其它验证进程结束后执行，每组先检查新旧结果一致，预热后交替测量7组。消息估算每组100次，历史选择每组10次。比较基线保留原复制/序列化实现；新路径调用正式生产函数。

| 消息预算场景 | 原路径中位数 | 新路径中位数 |
| --- | --- | --- |
| 64KiB ASCII正文 | 106.424µs | 27.557µs |
| 64KiB已知opaque载体 | 26.587µs | 0.262µs |
| 64KiB未知opaque载体 | 73.845µs | 28.324µs |
| 256KiB混合Unicode/转义正文 | 432.705µs | 429.411µs |

| 完整历史保留选择 | 原路径中位数 | 新路径中位数 |
| --- | --- | --- |
| 12组 | 0.216ms | 0.077ms |
| 48组 | 4.051ms | 1.532ms |
| 96组 | 23.058ms | 9.865ms |

96组场景本地准备时间减少57.22%，保留数量与预算估计一致。较大的混合Unicode场景基本持平；不把局部结果概括成所有输入都同幅度加速。完整15组数据见[基准结果](../../experiment-evidence/tb209-streaming-budget-runtime-20261106/benchmark.json)，[可重复基准](../../crates/agent-runtime/examples/budget_preparation_cost.rs)保留新旧代码及交替测量顺序。历史选择仍逐候选扫描，长历史的算法复杂度尚未改变。

## 实际供应商与执行链路

沿用DeepSeek Flash / Chat / 非思考模式、现有凭据和512单次输出上限。预先限制最多12次转发、500000输入含unknown预留、6144输出、900秒宿主，无传输重试。付费前通过loopback完整演练及旧值错误答案的负向质量检查，并冻结源码和可执行文件。

实际由模型选择`fixture.read`，经过Runtime工具面、Core只读权限和执行链路读取受控源记录。第一轮读取revision1的alpha/beta/gamma；随后公开checkpoint恢复到同一Runtime实例的同一Task，外部来源切换到revision2，第二轮用户指令要求beta/delta/epsilon的新值。新值由未提供给模型的随机作用域派生，正确答案同时要求观察到本轮实际读取，不能以旧回答或一次工具成功代替核验。

| 实际结果 | 值 |
| --- | --- |
| 模型请求 / 工具调用 | 4 / 6 |
| 正确阶段 | 2/2 |
| 重复版本化读取 / 失败工具读取 | 0 / 0 |
| 同Task、同Runtime恢复并继续 | 通过，模型generation 3→5 |
| 两阶段耗时 | 2069ms / 2345ms |
| provider调用p50 | 1090.5ms |
| 输入 / cached输入 / 输出token | 5672 / 1920 / 378 |
| 本窗token加权缓存命中率 | 33.85% |
| 未知尝试 / 剩余预留 | 0 / 0 |

所有实际请求的新旧预算估计一致。4个完整请求摘要与relay一致，4条Core持久ModelUsed事件与客户端和账本用量逐项一致。relay没有额外工具名重写；每条请求已由生产provider编码。宿主4.797秒退出，账本closed、active0，Runtime有序shutdown成功。持久Task保留active/awaiting_operator_review，普通final没有冒充任务关闭。

按2026-11-06核对的统一公开峰时费率估算，本窗输入费用0.00113712美元，含输出0.00159072美元；未查询账户账单。来源：[DeepSeek官方价格](https://api-docs.deepseek.com/quick_start/pricing/)。该窗口验证实际工具循环的正确性和成本边界，没有用旧版本再开一个供应商A/B，因此不声称本轮进一步降低了供应商token费用或稳定改善网络延迟。

## 验证、审阅与封存

Windows/Linux各98项去重检查：共享计数3、模型合同与投影23、Runtime预算15、输入重打包10、自治40、审计失败3、正式Native累计预算2、真实Runtime loopback/负向质量2。Windows严格Clippy覆盖相关库、contracts测试、实测fixture与基准。初次测试模块路径错误和一处测试Clippy错误保留在原始日志中，修正后通过。

本轮完整审阅新增差异，局部读取直接调用方、正文共享、预算、公开恢复和Core用量路径；未做全仓库审计或全量CI。文档、选定文件格式/空白、相对共享工作树基线的补丁逐字节重放及文件摘要均通过，TB208旧封存未改。原始命令、源码冻结、Core日志、两个checkpoint、供应商账本与终态核对见[本轮证据](../../experiment-evidence/tb209-streaming-budget-runtime-20261106/)和[真实执行审计](../../experiment-evidence/tb209-streaming-budget-runtime-20261106/live-audit.json)。

后续优先检查长历史选择的扫描复杂度、协议段/动态尾部诊断，以及更长的真实编程工具循环。任务质量、权限、版本和unknown结算继续独立于缓存命中与局部CPU收益。
