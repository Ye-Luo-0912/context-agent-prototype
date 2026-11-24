# TB125：原8317单次小流式请求复查

2026-10-21。用户在TB124上游错误止损原因说明后要求“再试一下”。本轮执行范围为一次新的小流式请求，不是重新启动原题八小时付费测试，不重放任何旧unknown请求。

结果PASSED：HTTP200、完整response.completed、预期probe_result(value=ok)函数调用返回，工具执行数0。耗时4.525秒，gateway转发1，探测脚本/relay重试0；上报input388/output28、cached0，新增unknown0，账本opened/admitted/finished/closed闭合且无active call。该小请求的output上限512、input cap24000、output预留cap2048、总upstream90秒，与原题16384 output请求/大上下文不等价。

沿用gpt-6-luna、Responses/max、原8317→7890及固定原账号指纹；只读额度预检allowed=true。EXE/配置SHA、代理、内部request-retry3均与TB124锁一致，没有修改或重启中转/代理、切账号或创建新key。中转内部尝试数及发票实际调用数仍未独立核实，不能把1gateway称作1次供应商真实计费调用。

这次只证明该时间点这一个小请求完整成功，不能证明原题约34k上下文的长流可靠、远端EOF根因已修复、重复减少或业务完成。没有执行返回的工具、原题应用、数据库或原裁判，没有恢复TB124环境、旧Task或追加整窗。

TB124354运行/Windows、62准备和5监督收口清单逐项核SHA不变；其reward0、Task未完成及19unknown输入3665800/output466944保留，不冲销重放。生产源0变更。本次所有账本、请求和锁在experiment-evidence/tb125-original-route-one-forward-20261021，target外。

[单次结果](../../../experiment-evidence/tb125-original-route-one-forward-20261021/probe-result.json)、[账本审计](../../../experiment-evidence/tb125-original-route-one-forward-20261021/provider-ledger-audit.json)、[最终复查审计](../../../experiment-evidence/tb125-original-route-one-forward-20261021/final-probe-audit.json)。
