# Core 原生执行事实通路修复

选定切片已完成实现、生产接线和本地实际 Native 验收；修后没有新完整付费业务成绩。TB82原窗reward0/冷启动缺MYSQL_HOST/CTRF未生成不改写，不把局部通过改称业务通过。

故障发生于 `OutputAuthority::bound` 调用 `take_runtime_diagnosis`：reserved `_execution_facts` 随producer键被剥离，实际TB82全部1325输出的native事实与typed封套均缺失，401逻辑请求无VALIDATION OBSERVATIONS。修复在Core已批准dispatch返回后、broker归一化前，先用dispatcher.execution_facts获取受信类型值。仅call_id/tool_name匹配该已接受调用时取事实；producer原始键仍无条件清洗。类型值独立跨越broker裁剪/metadata replacement，恢复时使用Core归一化失败诊断；默认空事实不会恢复外国伪造键。

保留原RuntimeActor/Core/permission/effect/recovery权威；普通final/opaque exit0仍不能持久完成或验收PASS，时间窗只描述宿主一次调用。旧checkpoint缺字段保持unknown；source basis不被提升为实际部署版本或连续覆盖。未修改共享公共契约、付费controller/配置/授权/预算或候选。

本次完整读取相关bound函数、dispatcher事实选择/动态cap净化、broker裁剪和Actor观察/事件路径；Core dispatch调用段局部读取，未全仓审读。与本段before快照比较只5源码文件变化（2生产文件、既有Core测试、2新增集成测试），既有共享未提交改动保留。

|已执行验证|结果与边界|
|---|---|
|Windows Core库|163通过，含accepted call/tool身份三种分支|
|Windows Runtime库|500通过/1 ignored|
|Windows compose库|55通过|
|既有Runtime集成|read feedback3、verification visibility6、source affinity3通过|
|Windows/Linux新compose回归|各3通过：真进程成功/失败与spill/metadata replacement、受信recipe和完整旧checkpoint恢复、真实动态能力伪造清洗|
|Windows/Linux实际agent-tui headless二进制|各1通过；各3个仅loopback Responses请求，真实时间窗进入HTTP请求、私有逻辑日志、typed事件与最终封套；opaque成功不升级PASS|
|workspace/Clippy/fmt/docs/diff|all-targets offline检查、3包all-targets -Dwarnings、格式、13 live doc一致性、git diff检查通过|

真实命令与完整日志在 `target/tb82-native-fact-channel-repair-20261011`。新测试入口为 `crates/agent-compose/tests/native_fact_channel.rs` / `crates/agent-tui/tests/native_fact_channel.rs`；库命令为 `cargo test -p agent-core --lib --offline`、`cargo test -p agent-runtime -p agent-compose --lib --offline`，新增链路命令为 `cargo test -p agent-compose -p agent-tui --test native_fact_channel --offline`。Linux使用固定Debian12镜像、read-only源码挂载、network none、offline/locked，实际Native只连容器本地loopback，不调用供应商。

初次编译不存在的accessor/事件字段、fixture字符串断言、Clippy和Windows非阻塞accepted socket失败均保留原log。后者首跑曾通过，复跑出现WouldBlock；已明确设blocking并保留10秒read deadline，最终双平台4项均通过。不把这些夹具失败说成生产权限放宽，也不隐藏初跑。

修后独立ELF：`target/tb82-native-fact-channel-repair-20261011/bin/agent-tui`，74589712bytes，SHA256 `61f4df91358f91bbceb27d641bf3bcd26c904f3bd2ac61b7bcc7631270ee4a54`。build receipt和5源码SHA、独立implementation.diff均保存；原TB82 ELF仍cf76be...f3191。197旧报告/证据和已保存TB82最终MD/JSON逐SHA确认不变。

TB82监督已由app删除并停止，七个旧项PAUSED，旧触发不复活；完整prompt日志保持原显式本地opt-in、默认关闭，不打印/上传。无需为这次代码接线修复重放未知请求。本次剩余证据是修后版本在原题/原裁判完整自主任务中的业务质量；既定TB82单窗已结束，不自动创建新收费窗/预算/身份或恢复旧Task。业务重复37.51%和冷启动依赖问题仍是TB82实际失败事实，不能因接线验收通过称整体优化完成。
