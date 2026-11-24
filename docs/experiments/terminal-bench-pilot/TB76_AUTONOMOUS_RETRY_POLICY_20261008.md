# TB76：自主运行的可恢复传输重试策略

用户要求减少提前停止的限制，让可恢复故障由代理继续等待、重试。TB75原始窗口已经结束；本片修改当前生产代码及未来新窗策略，没有修改TB75或更早的冻结源、ELF、题包、成绩、预约或资源，也没有重启或恢复旧Task。

## 已实现及生产接线

TB75提前停止有两层小上限：agent-compose固定每个模型调用3次尝试，relay固定同body2次/全窗8次额外重试。现在自主runner用整窗460次转发预算派生native每调用最多460次、同body和额外重试最多459次；这些上限与整窗一致，不再独立提前停止。任何初始调用和重试都消费同一个460次总额，token预算包括全部未知预约。16M input、3276800 output和8小时预算保持，不扩大Core grants。

公开Harbor kwarg transport_attempt_limit把数值交给启动环境OPENAI_RETRY_ATTEMPT_LIMIT，agent-compose读取并传入真实RetryingTransport。配置不进入SDK secret env，避免数值被当秘密而从日志中擦除；Linux真实SDK roundtrip已验证。普通未配置调用沿用原默认。relay新增可配置的同body次数，与runner总预算派生值一起接入实际资格检查和receipt。

暂时断流、HTTP503、可恢复限流及传输超时在已有资格判断后继续退避重试，HTTP Retry-After仍受尊重。完整缓冲、串行、纯function/storefalse/backgroundfalse默认/无previous_response_id及durable失败证据和终态ledger后许可保持。未交付的推理请求可再次发出；工具写入、进程操作或其他不确定副作用不会被自动重放。显式鉴权、额度、请求配置错误即使被包装在HTTP503里也不发重试许可。预算、取消、账本损坏和无法安全继续的事实仍能停止。

## 已执行本地验证

- 真实本地HTTP/SSE故障注入：连续9次失败后第10次成功，超过原同body2次和全窗8次；全部同body、未知用量预约保留。总output预约满后不再转发，没有重试授权头。
- retry gate17通过、inference retry11通过、HTTP retry6通过、adapter29通过1跳过、Windows runner21通过1跳过；Linux runner22通过，包含真实Harbor SDK配置序列化。
- Rust agent-compose新增配置回归1通过，受影响crate严格Clippy所有target通过，workspace格式检查及相关diff检查通过。
- 第一次预算回归失败为测试预期423，而实际预算拒绝为429；首轮retry-gate-tests.log保留，修正断言后通过。没有掩盖初次失败。

以上是本地确定性恢复/边界验证，不是托管全CI，也不证明真实任务的准确率、完成率或成本改善。新策略需要新的ELF部署；不能拿TB75冻结ELF搭配新策略假称native接线已改变。

## 付费运行状态

尚未启动新的付费窗，验证方式的问题待用户选择。TB75与此前监控保持PAUSED，旧费用未知和付费资源均保留。没有后继收费循环。若选新独立测试，须用新源码/ELF/plan冻结的完整生产接线，所有尝试共用既定总预算，监督只读观察，不注入旧裁判反馈或人工候选。

本地命令、日志及本片增量patch位于target/tb76-retry-policy-20261008/；[验证清单](../../../target/tb76-retry-policy-20261008/local-validation.json)。
