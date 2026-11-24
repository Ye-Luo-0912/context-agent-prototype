# TB81 工具语义、工具使用与上下文收敛：后续优化设计

状态：DESIGN_REVIEW_ONLY_NOT_IMPLEMENTED。按用户要求继续审查如何合理优化，本次不修改生产代码、不新增预算或付费窗、不恢复监督。读取相关生产函数与直接接线，并结合此前全部402逻辑请求/400轮分析；不是全仓逐文件审读或供应商HTTP wire复现。

## 结论与统一原则

应该压缩冗余，保住正确调用和当前决策需要的语义。对于已注册且获准的工具，不应按长用户回合的固定次数把正常能力永久关掉。总input/output/forward/time预算、Core权限/effect/recovery围栏、单次结果大小/timeout仍是不同且必要的边界；工具可发现、可加载、可调用与所有schema每轮全量展开也不是同一事实。下一步重点应是上下文当前工作集和最终请求收敛，不能只继续增加去重警告。

## 进一步核实的当前行为

1. compact_for_model_surface截顶层description到96字符并递归删除所有schema description。关键单位、绝对范围、操作条件与身份角色因此不能稳定到达模型；完整capability.inspect仍存在，不能假定每次先inspect才会正确调用。
2. 两种search共享每user-turn8次、同fingerprint2次；只在Actor start_turn重置。TB81共有8次search调用（3工具目录+5Context）；第91轮role=inspect被schema拒绝，也占其中一份计数，不能写成8次成功查询。第179轮后配额耗尽，5次inspect缺item_id的建议却仍要求search。
3. fingerprint只有lowercase query与资源kind，原调用scope/task_id/kind/role/continuation等语义不全；这是静态等价判断风险，没有证据声称TB81正因filter碰撞失败。
4. Context已有同item_id/body去重，Prompt已有可见窗口descriptor、Fresh检查与checkpoint body回注。不能说上下文完全没有去重。当前body cache按path覆盖上一窗口，4项/32KiB有界；同文件多个范围长期使用容易丢掉此前片段。这个机制与TB81反复读相符，但需行为验证才能确认优化幅度。
5. final packing先丢read advice；真实请求只55轮有提示、271轮packing omitted。正文、工具协议尾部、selected/foreground/cache等共同竞争一个预算，必须在同一最终候选视图协调。foreground的强制证据与选中正文重复也须按完整性/required条件区分，不能直接去掉。

## A：工具调用语义必须完整，详情再按需压缩

注册端提供短用途、参数单位/角色、操作条件、可选详情。保留可执行schema的type/required/enum/bounds，不把外部description当system政策或授权。例：fs.read必须保留start_line为1-based、end_line为absolute inclusive；context.inspect/fetch必须带item_id；session_id只用于poll/stop，start_operation_id只用于归因。

同一份生产定义应生成执行校验和模型调用说明，避免手写两份漂移。关键部分不按96字符截断；schema属性说明只压缩非必要冗余。关键语义装不下时裁减可选详情/无关schema或历史正文，不能静默删操作条件；硬窗口仍不能扩。跨字段验证若超出当前SchemaProfile子集，应在明确单独接口切片中实现，不能添加不支持keyword再假装已经校验。

验收：实际组装ModelRequest包含必要单位和身份关系；fs.read反向范围返回一次可执行修正；process.session start/poll条件可见；不支持schema/审批/recovery仍fail closed。供应商适配器若继续改写工具字段，需验证最终序列化边界。

## B：移除长回合固定search封禁，用实际资源成本控制

不把8改成更大的常数，也不靠新Task/turn身份续命。已注册的合法只读发现应能在任务后期继续使用，受现有总运行预算、provider/backend可用性、分页/单次响应与timeout控制；工具表需与真实状态一致。当前找不到资源应返回准确空结果，而不是关掉查询入口。

防无效循环优先使用等价结果复用与明确观察：key包含完整筛选、provider/任务/权限范围及可信catalog版本；无可信版本就真实查询，不能凭TTL判当前。相同结果可提示“无新信息”，模型仍可显式复查。并发/成本限流若真触发，给出可恢复条件与当前合法下一步，不把临时资源不足变成整个长turn禁用。无效参数应在后端执行前准确拒绝，统计不得冒充真实search。

验收：一个长turn超过8个不同有效搜索仍可工作；新增资源能被发现；同query不同scope/task/filter不合并；结果复用有元数据且目录/权限变更立即失效；修复next_arguments对应工具及op必须在当轮合法。不自动扩400/460/16M等既定实验预算，不放松Core授权或未知副作用重放边界。

## C：统一实际请求的正文覆盖，再处理重复调用

扩展现有Context materialization hints、Runtime cache与PromptAssembler，不能另建记忆或任务权威。用可信资源身份、revision、实际行范围、完整性与来源建立当轮覆盖计划：同版本重复正文尽量只放一次，各次观察/调用的身份、时间、effect归因继续保留；相同文件不同版本不合并，重叠窗口不得推断未见间隙或全文件覆盖。ToolCall/ToolResult协议配对保持合法。

body cache在同一总字节界限内保留多个有用窗口，按当前task所需范围选择与淘汰，不只是同path最新一段覆盖旧段。Known mutation失效实际触及目标；Unknown需要原hash复核，缓存存在不等于本轮可见或当前有效。缺正文时通过公共fs/artifact/context接口补必要窗口，不让工具私读Context存储。

读取仍允许，特别是显式recheck或版本变化；不以相同参数硬拒绝只读调用。先消除请求里重复内容与错误时效，再让有界当前事实说明哪段确实可用。失败观察按当前版本和typed解除依据退场；失效可以退出工作集，但未解决义务留有界摘要，原证据与引用不删除。任务需求、未解失败、活动session和实际验证覆盖优先于旧成功输出。

验收：同SHA多个窗口在既定cap内保持可用；changed/unknown/partial/trim后不虚构覆盖；不同权限/来源语义不折叠；GC/semantic terminal不被热度或复用复活；最终缺必需证据明确RequiredMiss。

## D：预算是统一分配，不是先删最短行动提示

正文覆盖去重后，对required证据、调用契约、当前阻塞/参数修复、可选历史统一计价。给最可行动当前反馈一个小而有界的位置，超过预算先缩冗余和无关信息；required证据仍不可被提示挤掉。不能只在原请求前追加更多文字。反馈省略、正文省略、工具schema省略、实际曝光的范围全部可观测，数值必须来自最终组装。

验收：高压力mock fixture保护所需证据及关键参数，feedback覆盖改善而总窗口不涨；若全部必要层仍装不下，明确拒绝或给缺失状态，不能伪称模型已看到。用TB81 request日志检查实际hint覆盖及bytes，不用“字段已接线”当真实质量提升。

## E：验证与收敛作为后续独立切片

需求证据关联当前运行代码版本与时间窗；迁移期间的可用性、迁移后的功能/性能、冷启动分别覆盖。进程exit0不自动成为需求PASS，后来的接口通过不清除过去的失败。围绕高影响切换操作，Agent自主设计并发验证并保存样本/计数/失败时间。不能导入原隐藏裁判反馈或给特定原题手工修复。持久Task完成仍由Core，普通final可以诚实报告未达成。

## 实施顺序与评估

先A+B（正确调用且工具可用）→C+D（当前工作集与同预算组装收敛）→E（需求覆盖）。每段需生产接线、实际组装请求回归及对应行为测试；不能只改常数、只加prompt提醒、或只出报告。先离线重建问题/请求回放与定向库检查，达到切片验收后再在授权的新原题原裁判窗做真实质量验证，不重跑旧窗/复活监督。

主要指标：参数反复错误、不可执行建议、同版本无新增范围读取、同请求重复正文、当前反馈实际呈现、搜索后期可用性、当前版本需求覆盖与原业务结果；少工具/低token单独不等于成功。此设计不会承诺“彻底没有重复”或任意时长稳定运行。

派生设计与源位置见[JSON](TB81_CONTEXT_TOOL_OPTIMIZATION_DESIGN_20261011.json)，详细实际请求审查见[上一审查](TB81_REQUEST_TRAJECTORY_REVIEW_20261011.md)。所有旧证据/费用/资源保持。
