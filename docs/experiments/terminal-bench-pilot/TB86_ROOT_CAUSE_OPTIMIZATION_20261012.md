# TB86 完整安装链修复与同 Task 接续（2026-10-12）

用户要求优化后直接继续同 Task，原总额度不扩。大 SSE 事件统一有限存储、受信进程启动 scope 和原 agent API 源码桥接已完成，详细代码/双平台与窗口证据继承 [TB85修复阶段报告](TB85_ROOT_CAUSE_OPTIMIZATION_20261012.md)。完整业务质量仍由原裁判给出。

TB85实际安装发现遗漏：完整Runtime清单176350字节被编码进一个docker exec参数，越过Linux单参数限制。供应商请求、Native启动与实际工具均0；原裁判未执行、原reward未知；已经独立最终审计并由app删除监督，冻结失败证据不覆写、已准入身份不重启。见 [TB85审计](TB85_FINAL_AUDIT_20261012.md) 与 [停止回执](TB85_SUPERVISION_STOPPED_20261012.json)。

新修复上传原已验证manifest文件，远端先核manifest SHA再加载期望记录，逐文件验证字节数与SHA。命令长度不随历史文件数量增长；新回归使用超过131072字节的1200文件清单。真正通过Harbor adapter.install、Docker cp/exec和最终Native的原镜像network-none验证：4次实际exec、最大1087字节命令；7个原agent API文件、完整公共Core同Task恢复；2130380字节SSE行通过有限8MiB envelope，2129947字节续接项进入下一实际HTTP请求同SHA。2 loopback、0供应商、0工具、0人工应用修复。局部Native证明与完整adapter安装证明分别记录，不能互换。

新增安装与既有接续/e2e受影响检查35运行/1既有opt-in跳过、OK；同最终ELF的Windows/Linux Contracts205、Runtime502/504各1忽略、各4compose与各4真实Native，以及Clippy/fmt通过证据保持。此次未改Rust/ELF，无需重复编译，未宣称远端CI。首次误写测试模块名称的ImportError已改为存在模块并通过，保留其初始记录。

TB86仍恢复原Task `21d32b0e-9afc-43ea-a0e3-9af4d1412299`，源Run `0529207c-1912-4d4a-accd-c38afc17ff22`，使用原TB84完整checkpoint与原agent.patch，非TB85的新Run（TB85未产生新Runtime）。物理DB/进程/负载重新建立；历史公开PermissionError/health失败数据887字节显式作为DATA供agent自修，有反馈接续不当fresh/no-feedback基线。原40题、7controller、10grants、5collect、原裁判固定，293历史报告逐SHA保护，所有旧未知保留不冲销/重放。

仅原剩余67决策/127转发/5086300 input/2597085 output/15812 active秒；400/460/16M/3276800/8小时总窗保持。gpt-6-luna Responses max、maintenance0，新ELF75122400字节/SHA `dd09294aec899f8ca2d9ecba28d62a3e906abb7dab96b9f6feab9a24ca2c89b9`；520Rust/锁文件源码manifest f024732e8bac62fa828e1df36dd420f85476cc79d08d75edd71b4ecb5bcf3805。原2MiB在完整缓冲路径为诊断，8MiB有限存储和缺terminal/usage、坏JSON、未知/账本/权限围栏保持；不禁用正常工具、不以低token或少工具当成功。

运行窗 `tb86-autonomous-e2e-envelope-source-resume-v2-20261012` 的正式原typed身份与私有请求metadata/SHA验收记录在 [接续结果](TB86_ENVELOPE_SOURCE_CONTINUATION_20261012.md)。Root正式运行后只读，独立原裁判收尾审计后删除tb86监督，不自动新总预算/任务身份或成功循环。
