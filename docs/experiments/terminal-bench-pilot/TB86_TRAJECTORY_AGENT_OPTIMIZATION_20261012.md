# TB86 轨迹审查与仓库 agent 优化（2026-10-12）

当前用户要求从执行轨迹继续优化仓库agent。本次全读typed流160次工具与67份逻辑请求，在本地定向核对参数形状、反馈呈现、会话状态和预算，不打印私有正文；生产源码局部读取对应函数/调用方/契约，不是全仓审查。原FINAL_AUDITED结果18项12通过/6失败、reward0保持，不人工修benchmark候选、不增加付费窗。

时间线：第18轮首次编辑源码，第36轮出现migration脚本操作，第52轮首次长session尝试，第53轮真正启动，第54/59/63轮三次迁移session分别非零退出；67份请求全部呈现原决策预算。大部分决策已花在检查/编写后才开始集成，剩余试错少，但这只是轨迹事实，不能证明单一机制或模型能力的因果。当前unknown mutation已正确归为失效而非交付，未将旧代码提案误判成新缺陷。

具体契约问题：第52轮/cwd=null被Core string-only schema拒绝，而native handler Option<String>把null当省略；修复编译器仅支持精确[string,null]，对齐process.run cwd与session cwd/label/session_id。enum可继续排除null，string的长度/pattern约束不变，required仍检查存在，其他类型union/combinator仍拒绝。验证不改写原参数，null/省略/"."的JCS仍各自不同，Core审批绑定原始参数。poll的null句柄仍由handler拒绝，action/env/wait_ms/布尔参数不放宽。已补执行器原有但schema未公布的argv单参数16384字符上限，属于契约对齐而非新工具次数限制。

第66轮task.manage正确角色和字段下，plan_progress/3为208字符，超过原公布200。Core已有精确指针、期望与repair_shape，未发换角色建议；先前中间猜测已纠正，未放宽该边界或杜撰角色路由缺陷。

失败反馈问题已经在实际请求确认：第63和第67轮句柄摘要漏掉最近已观察到的非零退出；第67轮只显示新启动任务与客户读监测exit0。registry按活动优先，旧渲染固定前两行，会把失败挤掉。现在原两行预算内选一个活动句柄及最新已观察非零退出，保留省略计数及原registry；明确process_success=false或unknown，API poll success不等于进程/requirement成功。仍需检查历史副作用再另启，不生成自动重放、验证PASS或任务完成权威。

可执行检查：Contracts209、Core163、Conformance16、process/session投影5、两个原生schema定向检查通过；workspace all-targets Clippy -D warnings、fmt和diff检查通过。初始Clippy嵌套if已修；一次宽schema筛选中的无关search测试因artifact封存NTSTATUS0xc0000022失败，具体失败保留而更窄改动检查通过。

新增真实Native回归已经编译并两次尝试，仍被当前受限Windows沙箱挡在user-input artifact封存阶段，未产生任何HTTP模型请求。将TEMP移到workspace重试也报NTSTATUS0xc0000008；WSL返回Wsl/E_ACCESSDENIED。因此不能宣称本次Core+broker+Native完整执行或Linux验证通过，不绕过权限、不扩大文件授权，也不改生产artifact封存来迁就当前沙箱。原较早scope修复的Native通过证据不是本次新修改的验证。

原业务数据迁移/PG写入失败仍需agent自己的真实工作结果证明；本次仅仓库机制修复、供应商0、没有新付费运行/自动监督，原历史未知与冻结报告保持。详细本地安全metadata、代码SHA、真实命令范围和限制见同名JSON。
