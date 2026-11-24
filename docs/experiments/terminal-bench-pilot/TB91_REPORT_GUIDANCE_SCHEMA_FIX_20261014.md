# TB91 报告格式接线补修（2026-10-14）

**用户选择的提前收尾、schema接线与本地实际请求验收已完成。没有自动新付费窗。** TB91已按用户选择取消、保存原始早停审计和具体解释，app已删除监督并记录STOPPED；该窗39次实际转发，原pytest/CTRF未执行、reward缺失，不是完成完整测试。Harbor取消期间仍有6次转发进入账本；Native最终session_end/checkpoint缺失，私有capture保持FAILED，不能声称Runtime取消ACK、可恢复完整快照或业务通过。

## 已确认的接线原因

原工具的用途description被ToolSpec.compact_for_model_surface按既有规则裁为96字符。新增agent.validation.v1报告格式只放在用途尾部，没有放入保留的schema根description；早停窗39份实际逻辑请求JSON/SHA/同Task同Run已核，格式说明实际呈现0份。本地脚本化Native先知道格式，原9项通过并不能证明自主模型得到了格式。这是生产接线与测试断言的缺口，不能全归因于历史上下文被GC，也不能声称整套业务修复失败。

## 本次代码切片

- process.run在input_schema.description提供完整既有报告规则与compact JSON示例。
- process.session在既有start/poll/stop句柄规则后保留同一格式、正向/负向计数定义，以及报告不等于宿主验收的边界。
- Native回归从真实HTTP工具parameters根说明断言协议、字段、失败/未观察必须非零退出和非验收语义；检查初始、长上下文及同Task恢复后的每份实际请求。保持用途96字符，未放宽Core权限、参数类型/长度、完成或恢复权威。

## 已执行验证

先加入真实请求断言：旧接线在schema根说明缺失处失败，原红灯日志保存。补修后Windows/Linux真实Native各9项通过；相关工具库Windows355/Linux357通过，各1项既有忽略；双方conformance16/11/5/3、两个受影响包all-targets Clippy及fmt通过。所有新增验收仅临时fixture、loopback或networknone，supplier0。原始失败文本、artifact、部分输出与旧范围标记、失败计数、定义改写后未解决观察和恢复检查仍通过，不把进程exit0当业务PASS。真实命令、每日志/回执SHA和本次3文件差异见同名JSON与target/tb91-report-guidance-schema-fix-20261014。

## 冻结事实与剩余范围

本次仅在TB91最终审计、删除监督及STOPPED之后改3个源码/测试文件。374份旧报告证据、524份TB91源码副本、旧ELF和plan保持逐SHA；旧unknown不冲销、重放。旧TB91付费运行使用补修前版本，其FINAL_AUDITED报告不覆写。

当前已证明格式进入实际Native HTTP请求以及必要原始证据的本地保留；未证明自主模型会按此完成原题业务验证、连续部署或因果降本。后续完整付费原题原裁判复测需要新的明确授权，本次不自动启动。早停取消暴露的Native外部取消ACK/最终一致捕获缺口如实保留，本次未新增控制接口。
