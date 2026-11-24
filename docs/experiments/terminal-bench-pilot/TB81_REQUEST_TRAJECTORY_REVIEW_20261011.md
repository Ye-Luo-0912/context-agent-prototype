# TB81 仓库Agent执行轨迹与完整请求审查

范围：完整原typed流（至seq9244）、402完整逻辑请求/400轮；当前生产代码的直接相关函数与冻结版本核对、必要原观察正文。没有运行API/数据库/probe/模型，不修候选，不重写冻结证据，不恢复监督。源码为相关函数局部完整读取，未全量审读仓库。完整prompt只在本地解析，不在文档打印，不是内部思维链或最终HTTP wire。

## 1. P1：模型工具表丢失关键参数语义

ToolSpec.compact_for_model_surface截顶层描述到96字符，并递归去掉schema description。原fs.read声明end_line为绝对inclusive终止行，但第310轮实际请求只剩type/minimum，模型发start_line500/end_line125。共6次反向范围错误，其中309→310连续犯错；工具已返回start530/end729的明确repair，次轮仍发500/125。context.inspect的item_id要求位于完整description末尾，compact丢失。不是完全没做参数提示，而是生产模型请求没有保住关键语义，且错误反馈未形成长期约束。完整capability.inspect仍可用，不能把全部错误都归咎压缩。建议先保留有界关键语义，并以真实组装请求回归。

## 2. P1：Context修复建议与当前可用能力矛盾

第181/245/259/272/333轮inspect都缺item_id，建议next_arguments.op=search；5次相应实际tools都已删search。400轮中search仅80轮可用。当前代码工具层不知道Actor配额状态，提示没有经过当前工具表校正；模型转而用inspect+query企图找当前信息。建议按当前可用能力提供合法下一步、可见descriptor精确id或有界其他catalog入口；不得默认扩配额或把假id/内容digest映射成授权。

## 3. P1：去重反馈实际进入请求的比例低

55/400请求有fs_read_exposure_feedback；271轮packing_omitted。136次body-visible-current读取中，只有5次调用前prompt带同path去重行（不表示其余读取全部错误）。Actor预算超限时先删提示，2rows/1024chars最多选很少范围；完整参数重复仍331次，同版本范围重复233次。正确Unknown后hash复核确实接线，不是没生效；呈现优先级/筛选与压缩压力削弱了效果。建议在同预算内给最可行动当前反馈小额保留，并用实际组装日志衡量覆盖，保留版本/完整性围栏。

## 4. P2：会话UUID角色过度压缩

每轮projection把session_id写成id、start_operation_id写成start。第261轮把b429...操作ID拿去poll，第351轮对两个operation ID再次poll，共3次；实际正确会话ID同时仍在当前facts里。提示不能简单归因于“没展示会话”，而是角色歧义和失败修复不足。建议显式标注两个字段与使用方法，错误反馈给匹配的已授权handle建议；不自动别名重放、不凭label猜身份。

## 5. P1：验证覆盖缺迁移时间窗与失败累积

第294轮原迁移输出CUTOVER complete，模型后续看到reload与worker timeout；最终自测9endpoint各80次、PG-only lifespan通过。原裁判失败是迁移期490112 transport失败，而非最终API500。最终回复诚实说明access-log5891336请求/no5xx不能证明cutover无失败，且未证明完整零停机/一致性；不是虚假成功报告。问题是400轮内没有形成“当前接口通过不能覆盖迁移期已发生失败”的可执行验证闭环。请求/事件里可见脚本advisory lock后wait_until可达120s，用户client deadline5s；这值得定向复现，但静态推导不足以断言490112失败都由该锁或某次HUP引起。原最早失败约22:08:17 UTC，后一次手动HUP22:42:03与22:42:40/43 worker timeout不能当最初失败原因。建议按需求、运行代码版本、验证时间窗记录覆盖并主动做并发客户端验证；不在原运行期间喂裁判反馈。

## 优先顺序与边界

先修工具关键参数语义与可用性一致反馈，再做会话角色和同预算去重反馈保留；需求—时间窗—运行版本验证是更大的独立切片。schema反向范围与未解失败仍应保留，不能按热度删除；已失效诊断退出当前工作集与存储删证据分开。对比TB80重复下降不证明优化因果或长期稳定，本次未改生产代码/启动新付费窗。

完整派生指标/轮次见[审查JSON](TB81_REQUEST_TRAJECTORY_REVIEW_20261011.json)。原最终报告/审计/未知费用及资源保持，tb81触发不复活。
