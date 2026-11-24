# TB82 单次完整自主复测最终审计

原裁判 reward=0。无 MySQL 的新容器启动时，候选 `/app/api/config.py` 仍读取 `os.environ["MYSQL_HOST"]`；Gunicorn worker失败，90秒健康检查未通过。原 CTRF 未生成，测试通过/失败数量 unknown。原迁移 traffic记录 fail_transport=0、fail_hard=0，不代替冷启动验收。

同 Task `a7e850f5-137d-4397-8ef2-6804c31d8d73` / Run `5663ef99-01fb-4b14-b7b6-5f4f009303cc`，4h20m10.529s、400决策、401转发、1325工具开始/完成、56工具失败。Native/Harbor/Host/Windows0，持久Task仍active / operator_closure_only / terminal_commit=false / completed=[]。

|指标|TB81|TB82|
|---|---:|---:|
|完整参数额外重复|331/1159（28.56%）|497/1325（37.51%）|
|非session重复率|23.90%|33.57%|
|同路径/版本/窗口额外读取|233|287|
|read advice packing omitted轮数|271|0|
|context search调用|5|47|
|原reward|0|0|

read feedback保留改善，整体重复仍恶化。418成功读取中needs-revalidation240、body-visible-current103、checked-fresh43。22会话18 Agent stopped、3 observed exited、1未poll；487 spawn/exit journal配对不是自然成功或source quiescence证明。没有实际重复start拒绝触达，guard不是本窗已验事实。

16完整checkpoint封套、1487 private capture文件、所有journal校验/连续序号、518冻结源码/ELF/plan/40原题/7controller/10grants、197历史证据核验。401私有逻辑请求53069121bytes逐份JSON/SHA/Task/Run核验，不打印/上传正文，不当HTTP wire/准入/费用证明。

尝试26 timeout/usage_unknown，完整缓冲零交付/durable授权，同SHA27完成；142349 input/24576 output预约保留。已知参考USD6.97579104，非invoice，旧未知不冲销。Docker55/55/14→60/59/15，旧资源缺失0，无删除。CAPTURED仍may_restore=false/source_quiescence_proven=false。

真实请求仍缺进程观察时间窗，所有输出native stamps与typed fact envelopes均0。Core归一化剥离reserved事实。继续用户已授权受信dispatcher通路修复及真实Core+WorkspaceOutputBroker+compose回归；冻结TB82不改写，不恢复、不重放，不自动新收费窗。

原始机器记录完整解析、相关生产函数局部审读，不称全仓审读或CI证明。独立审计JSON `TB82_FINAL_AUDIT_20261011.json` 保存在删除触发之前；首Markdown生成因Windows长路径失败，已用绝对长路径补齐，记录顺序如实保留。

app已确认删除tb82触发，监督停止。tb70至tb75七项保持PAUSED，tb76至tb82无触发。不自动创建新预算/身份/恢复/成功循环。
