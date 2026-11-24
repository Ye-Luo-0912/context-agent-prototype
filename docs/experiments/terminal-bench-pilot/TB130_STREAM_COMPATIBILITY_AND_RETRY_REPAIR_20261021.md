# TB130 流式兼容与有界重试修复

用户要求增加兼容性与重试、修复后再次完整复测。本轮生产接线与免费验证完成，真实模型0；供应商/代理内部的物理断流原因仍缺原始读错误，不能声称根治远端断流。

只在response.done明确携带status=completed时规范化成功终态；failed/incomplete保留失败，歧义和冲突拒绝。标准SSE event字段可为缺少JSON type的事件提供受限类型，已有payload类型不会被覆盖。完整帧、原usage校验、函数调用/参数和Core权限保持；未见完成终态的半截输出不交付。

原8317→7890、gpt-6-luna/Responses/max、priority、提示/权限/400决策/460转发/16M输入/3276800输出/8小时保持。单请求额外重试5→10、连续unknown上限6→11；全局仍60，退避2/4/8/16/32/60秒封顶。每次未知用量继续预留并持久记账，exact-body授权、下一请求headroom和原deadline限制保持。idle180/total1800/Native1860保持。

诊断新增固定边界分类、耗时/尾部空闲、受限CPA版本/commit和兼容处理计数；不保存错误正文或任意头。没有替换用户安装的定制CPA二进制、改变共享配置或重启服务，内部EOF/TLS/HTTP2读错误仍可能不可见。

验证：Windows 217通过+15跳过/232；Linux 232/232。新增7项兼容/持久扣账/止损回归两端通过。实际冻结Native+当前生产relay在回环合成服务上七次失败后第八次completed，真实退避2/4/8/16/32/60/60秒、同body、7份unknown均保留；另核等待中取消与回合前checkpoint。这是定向免费验证，非全仓CI，也不是供应商真实quota恢复或业务成功。Rust未改，复用精确TB126 ELF。

706份原源中4份修改、702份保持，新增测试后707源ZIP封存；旧TB127/TB128/TB129冻结逐SHA保持。旧unknown不退款/不重放。原题/原裁判业务结果和OperatorClosureOnly持久Task状态由后续独立新身份付费窗记录，普通final/exit0不是任务完成。全部证据在target外。
