# TB87 审计后的传输与环境验证机制修复（2026-10-13）

用户要求查因并修仓库agent。本次直接修生产接线与必要回归，原TB87四份FINAL_AUDITED/解释/停止回执7文件逐SHA保持，不修bench候选、不重放未知、不自动新付费窗。审查范围是相关代码/调用方/契约与必要测试，373份私有逻辑请求仅本地核对安全metadata；不打印正文/密文、不解密。原task正文950字符在373请求中一直存在，缺失首行是canary，不能称需求被GC丢失。

传输问题：旧8MiB累计wire把重复完整快照和序列化开销与模型输出混用；原回归要求同一4MiB reasoning done+terminal两份相同快照失败，已独立复现。新fully-buffered Responses保持8MiB单事件/未结束行，独立32MiB累计wire、64MiB raw硬界；token/尝试/未知权限不变。仅在同index/id、完整item精确相同、该index恰有一份done时，把早期重复reasoning done留给完整terminal表示；变化/多版本/未知字段/重连头保留。只对已定义delta的字符串obfuscation去传输填充，upstream仍启用；非delta、非字符串及未知metadata不删。原373大行的known-field诊断为空，未保留完整HTTP响应，不能冒认具体大字段或重复内容；现有修复解决被确认的通用机制和旧8MiB累计障碍，不伪造原字段归因。

冷启动问题：原独立裁判确实在MYSQL_USER KeyError之后90秒健康失败，pytest/CTRF未执行。工具默认继承当前环境、env只覆盖，Live检查无法证明独立配置。现process.run与session start有inherit_env=false/有界env_remove；先清除/移除、再显式设置、最后永远去provider凭据。可执行文件仍由host解析并完整Core绑定，原raw参数/JCS不归一化，launch去重身份含环境模式。环境移除在session预约前校验，poll/stop不能改启动环境。受信typed environment_inherited可见，旧checkpoint缺字段unknown，伪造producer被清洗；Session保留immutable启动context并在原native事实通道测量start/poll/stop观察时间窗，不从任意producer字段重建权限。

Windows可执行验证：SSE25、关联账本/终态/重试85、Contracts210/Core163/Conformance16、Runtime506通过/1忽略、真子进程环境8、原生schema2、投影6、Responses映射31、真实Native7、Core+broker伪造事实4全部通过；Clippy workspace all-targets -D warnings、fmt/diff通过。4MiB续接经真本地HTTP relay后在下一实际HTTP请求逐SHA不变；大于9MiB未知wire metadata完整保留而硬界仍有限。真子进程显示父MYSQL_USER会掩盖依赖、clean启动使故障暴露、standalone fixture通过；真实Native验证默认继承、替换环境、nullable clean session/poll与后继scope。这些是本地supplier0证明，非真实模型自修/原题全业务PASS。

重要范围：只替换启动变量，不自动建立新文件系统/数据库/部署用户或证明导出版本。原冻结候选仍失败，不冒称已改应用MYSQL分支；后续agent需在独立交付情景验证/修复它。当前WSL /bin/true为Wsl/Service/E_ACCESSDENIED，Linux/原镜像新ELF与修后完整付费成绩未运行，不能用旧ELF/较早Linux证据代替。初始fixture边界、padding断言、缩进、body cap和新session观察时间窗断言失败均如实保留，修复后才记通过。所有旧未知费用保持，不追加budget/Task/Run/自动恢复。

[OpenAI typed streaming events](https://developers.openai.com/api/reference/resources/responses/streaming-events#response.output_item.done)与[streaming guide](https://developers.openai.com/api/docs/guides/streaming-responses)用于核对快照/终态边界；账户、路由与收费不由这些文档或本地日志证明。详细SHA、日志和测试范围见同名JSON。
