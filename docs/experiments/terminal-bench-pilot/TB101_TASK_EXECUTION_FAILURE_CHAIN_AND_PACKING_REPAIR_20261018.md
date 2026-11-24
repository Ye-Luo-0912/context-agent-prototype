# TB101 任务失败链核查与进度信息分配修复

状态：FAILURE_CHAIN_REVIEWED_PACKING_DEFECT_LOCALLY_REPAIRED。当前生产修复已本地验证，尚无新的付费成绩。

TB100的业务失败发生在裁判启动之前。已确认的失败链是候选方案在权限、行结构和SQL绑定上接连出错，随后服务恢复没有闭环，余下预算大量用于重复读取和诊断。同时发现一个真实Runtime缺陷：当前交付停滞/修复记录会被历史终态会话清单挤出。此次修复解决这个有复现的分配缺陷，不能据此宣布全部业务根因消失或下一轮必然通过。

## 为什么此前能完成，这轮没有

TB95 runtime-delivery窗确实为reward1、18/18；TB96为12/18，TB97为16/18。因此成功能力存在，稳定性并未建立。新identity从原始环境重新生成候选，不是把上一轮已通过的应用原样执行。原题、模型、配置和预算相同，不保证模型选同一种实现路径。

| 关键阶段 | TB95 | TB100 |
|---|---|---|
| 首次直接数据迁移执行 | 第35轮bootstrap，39轮replicate | 第128轮启动，129轮因trigger权限失败 |
| 后续执行 | 继续rebuild/replicate/cutover并最终得到18/18 | 重写为应用层脏记录；216轮再启动，217轮在snapshot前KeyError |
| 最后阶段 | 完成数据路径后修复与验收 | 修代码、诊断API和reload，未再启动迁移 |

第129轮MySQL明确拒绝CREATE TRIGGER，缺SUPER权限。第217轮`DictCursor`返回字典，候选却用`fetchone()[0]`读水位，报KeyError:0。第221轮模型已把水位和SQLAlchemy expanding-bind两个问题写入接受的任务计划，说明它见到了故障。第223轮修好水位，同时对POSTCOMPILE占位符作了不完整替换：`IN (__[POSTCOMPILE_pids])`→`IN (:pids)`，又产生双括号展开错误。第244轮修了括号；286轮改为在MySQL路径保留原TextClause及绑定。397轮才调整连接池，仍未验证实时服务恢复。

无网络、只读原任务镜像中的SQLAlchemy2.0.36复现了三种表达式：原重建报缺失pids参数，223轮补丁报SQLite row value misused，244轮括号修正返回[1,2]。字典水位访问也复现了KeyError及命名键修正。此复现仅用内存SQLite和桩函数，没有执行原候选服务/数据库。

223轮以后177次模型决策共产生594次工具调用：294次fs.read、226次process.run、3次edit.patch；两次session调用只是读取旧终态。实际没有再启动迁移。原轨迹可见SQL绑定错误、worker timeout、后续PostgreSQL连接超时和reload未收敛。缺少同时段线程栈和DB等待历史，不能进一步把全部超时断言为连接池、CPU、preload或某一Rust改动造成；原Gunicorn配置preload_app=false，排除了“开启preload导致reload不读新代码”的猜测。

供应商在关键修复决策还发生一段超时/500，延长了坏状态持续时间；但本轮仍完成400个模型决策，不能说10次转发重试吃掉了400个模型轮次。相同模型配置下每版本单次样本也不足以证明某一源码改动导致全部业务质量回退。

## 重复为什么仍多，之前修复漏了什么

TB99主要修同一个managed session反复观察的失败记账和等价执行闭环；本轮只有14次poll、2次同参额外poll。重复主量却在fs.read：347次同版本/范围额外读取，其中checkpoint-body-missing仅4次，checked-fresh206、needs-revalidation107、body-visible-current30。只改善正文checkpoint缓存无法覆盖这个主群体；checked-fresh说明版本事实已知，不独立证明当前完整正文可见，也不能把所有347次都直接判为浪费。

正文恢复机制实际在工作：TB100累计恢复1,495行、约2,158,937估算token；TB97为1,470行、约1,893,425估算token。不是恢复逻辑没接入。399/400个逻辑请求携带response_state，初始请求没有前序状态；不能把问题归为每轮都丢reasoning。当前Context对API成功但子进程失败已有独立分类，native失败原件和任务计划也能到达模型。

更直接的Runtime缺口在`prompt.rs`的固定2048字符进度区：先为会话清单和搜索统计分配空间，再处理当前停滞和修复记录。已结束、输出排空的历史会话也按活跃句柄的优先级占位，导致当前修复信号饥饿。

真实400份逻辑请求逐份检查表明：224–400轮的177份请求，当前进度区没有一份含可执行的unresolved_conditions修复记录；其中只有37份还看得到交付停滞提示。290–396连续107轮均有会话清单，却均无交付停滞提示和修复记录，尽管原执行轨迹交付无进展计数最高407。原始错误仍可能在其他证据块出现，这不是所有失败信息都被丢失，但用于引导下一步的当前控制状态确实被挤掉。

这也解释了为何“失败记账正确、缓存回归通过”仍不足以阻止循环：这些只证明局部机制，主循环仍可能一边积累失败/停滞事实，一边给模型展示历史句柄、重复文件和泛化诊断。此前把这些局部修补概括为全部根因修复，范围过大。

## 此次已实施的修复及验收

仅修改`crates/agent-runtime/src/prompt.rs`：完整枚举且全部结束、输出已排空的会话清单，改在当前失败/修复记录之后按剩余空间装配；搜索统计也使用剩余空间。仍在运行、输出未排空或枚举不完整的会话保留原句柄优先级。固定2048字符上限、生产提示语、Core权限、持久完成策略和重试权威均未增加或放宽；只改变已有信息的分类及分配顺序，不修改存储事实。

新增回归在修前失败：历史会话清单挤掉了当前artifact修复引用，只剩空unresolved_conditions。修后同一回归通过，保住当前失败引用、决策预算，且验证活跃/未排空和不完整清单的句柄路径及输入事实不被渲染修改。

405条原ToolOutput离线装配复现：修前状态中有停滞事实，但带历史会话时提示不可见；去掉历史会话可见。修后相同预算、相同派生状态下提示可见。该局部重放未重演Actor/BeforeModel，派生债务为408而原轨迹峰值407，不能称完整Runtime重放。另按真实第395轮已确认修复的状态去除两个过期显示诊断后，当前artifact失败引用和修复记录均可见；该对照只验证显示分配，不产生执行或恢复授权。

实际验证：Windows GNU Runtime库572 passed/0 failed/1既有ignored；fs_read_feedback_budget与input_budget_repacking共11 passed；Runtime全目标Clippy -D warnings和全仓库格式检查通过。原新回归红灯日志、前后复现、命令/exit code/log SHA均保存在本次目录。隔离SQL边界复现exit0；最初临时Rust复现程序误用了ModelInput.messages字段，改用公共into_messages后通过，这属于审计程序编译修正。

## 裁判环境与边界

原裁判创建网络时报地址池耗尽，发生在模型阶段结束后，单独解释无成绩。事后只读Docker清单有32个网络，其中29个benchmark网络；当时无运行容器。该清单不是运行期资源测量，不能据此宣称历史CPU/内存压垮了候选。preflight当前检查文件/配置/CLI/Harbor等，未预留裁判所需网络容量；这属于独立的付费准入可靠性缺口。本轮未删除网络、重启旧任务、补跑裁判或追加付费。

范围：完整解析TB95/TB97/TB100事件以作索引、计数和阶段对照，检查TB100全部逻辑请求的相关控制字段；全文读取重建的候选db.py、局部核对原始故障和相关生产函数，不是全仓库源码/全部模型思考的全文审查。生产仅1个文件变化，其余521份Rust/Cargo源保持；TB100冻结源码副本522份、四窗4275份捕获及旧关键账本/清单/ELF/最终报告逐SHA保持，所有unknown预留不变。本轮供应商调用0。

尚未验证修复后的真实重复率或18项业务成绩，也未彻底定位每次连接超时的底层等待点。当前可确认的是具体业务失败链和已修复的进度信息分配缺陷；后续真实验收需先处理独立的裁判环境准入条件，再依据用户授权执行新的测试。

证据目录：`target/tb101-task-execution-root-review-20261018/`。重点文件：trace-summary.json、tb100-tool-index.json、repair-projection-coverage.json、packing-before/、packing-after/、packing-after-aligned/、candidate-boundary-reproduction.json、critical-provider-delay.json、source-delta.patch、frozen-integrity.json及验证日志。
