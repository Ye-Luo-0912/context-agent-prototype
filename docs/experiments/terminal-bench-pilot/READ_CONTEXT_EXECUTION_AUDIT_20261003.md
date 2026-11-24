# 读取行数、Context 与执行过程审查

用户要求检查 `fs.read` 的合理行数及实际执行中的 Context/GC/决策问题。本片为只读审查和零供应商离线探针；没有修改生产代码、运行新 benchmark、恢复旧任务或改写冻结证据。分支 main，HEAD `50bccd2086bb7a6cce6adb7638635bb74440f027`，共享工作树已有未提交实现，包括上一片的范围纠正反馈。

## 行数建议与测量

**保留默认 200 行，常规显式页上限 400 行；不要先通过放大行数解决重复。** 原 TB68 的正向请求跨度中位数 140、p95 300、最大 638；成功实际交付中位数 95、p95 246、最大 346。默认 200 对这一轨迹合理。若后续专门选择“大范围自然请求”切片，800 可以作为允许输入的候选上限，容纳已观察到的 638；仍须保持输出字符上限和准确续读，不能称其任务质量收益已验收。

当前完整工具输出限制是 16,000 字符，[fs.read spec](../../../crates/tool-runtime/src/tools/fs.rs)、[共享分页](../../../crates/tool-runtime/src/tools/page.rs)与输出 broker 同源。字符数不等于实际 token 数；[共享估算](../../../crates/agent-contracts/src/tokens.rs)按 ASCII 每4字符、非ASCII非空白每字符估计，不能把16k字符一律当4k供应商token。

真实 `BuiltinToolDispatcher → WorkspaceOutputBroker` 合成620行文件，仅按工具返回的续读操作，14组配置均覆盖1..620、无重复行。摘录：

| 每行正文字符数 | 请求200实际首页 | 请求400实际首页 | 全文件页数200/400 |
| ---: | ---: | ---: | ---: |
| 20 | 200 | 400 | 4 / 3 |
| 40 | 200 | 313 | 4 / 4 |
| 80 | 174 | 174 | 7 / 6 |
| 150 | 97 | 97 | 10 / 9 |
| 400 | 38 | 38 | 19 / 18 |

较长代码行先撞字符预算，增加行数不能增加首页交付。原请求尾界完成前仍要读小尾页、之后又回默认200，因此提高上限也未完全改善整文件分页效率。后续应明确区分“读指定片段剩余范围”与“继续遍历整文件”，不能为填满页擅自越过显式请求尾界。

## 当前代码中实际复现的问题

### P1：近预算单行可产生零进展续读

[fs.rs](../../../crates/tool-runtime/src/tools/fs.rs)629–638先以裸行字符判断不可交付，再加行号/分隔符判断页面是否装满。两判断存在约10字符间隙。离线新构造首行15,696字符、正文预留15,697字符时，连续两次 `fs.read 1..2` 都 `ok=true`，交付零行、start/end为null、next_start_line=1，正文和建议参数完全相同。

这是确定的局部生产缺陷。应按完整渲染宽度判定单行是否可交付，并明确无法交付的原因/替代方式，不能继续推荐没有进展的同一请求。**TB68的416次成功读取都至少交付1行；没有本窗触发这个极端边界的证据，不能把它当那次reward0的已证原因。**

### P2：成功续读仍是裸路径表达，缺少明确的不可交付事实

成功续读仍给出 `path=with space;file.txt start_line=201 end_line=201`；真实合法带空格/分号路径的探针已观察到该表达。拒绝反馈已经有有界JSON建议，成功结果也应提供结构化 `next_arguments`，避免解析歧义。这里只证明接口歧义，没有观察真实模型因该路径失败。

单个40,000字符末行实际返回 `has_more=true,next_start_line=null`，正文明确说明该行未展示，未冒称完整覆盖。后续应把“有可继续交付的页”和“有当前方式不可交付的内容”分开，给出未交付范围与原因。

### P2：Context重读归因缺少范围身份

[engine.rs::classify_fs_read](../../../crates/context-simple/src/engine.rs)912–945按路径集合判定上一帧正文、descriptor或resident状态，未比较当前读取区间。[Runtime motive](../../../crates/agent-runtime/src/execution/classify.rs)另有digest变化优先判断，不能说整个Runtime缺少版本校验；该motive仍不接收行窗口。

通过公共 `SimpleContextEngine` API的离线探针：rev-1/L1已在协议窗口可见，Context身份卡省略同一正文；ack后归为previously-selected符合完整请求已经有正文的前提。随后首次读取同path/rev-1的L2，仍使reread_previously_selected增加1。**真正局限是该统计无法区分同范围冗余和新范围探索，并非身份卡造成正文丢失。**

建议把可见性/重读归因绑定到path、revision、已交付区间/完整性和最终正文曝光来源，先补观测与回归。当前标签只写metadata，未发现它直接授权跳读、拒绝调用或触发GC；不要以该统计做全工具自动重复阻断。

## TB68真实过程的受限派生核对

原 events SHA `a75dbf25d6b3ce402a4a3d661b254bc757018ab9332427d2826e42eb6287d70a`，15,842,540 bytes。9359行中9358原JSON无法解析。沿[既有TB68取证回执](TB68_RETRY_GATE_E2E_20261003.json)已核验的“其他秘密不可能出现在无引号数值语法”前提，仅在内存还原JSON数值token的公开1 marker；字符串保持tainted、原件不写入、不推导完整任务身份或恢复权威。新派生文件和脚本都在 `target/read-context-audit-20261003`，原SHA在读取后保持。

| 过程事实 | 受限派生结果 |
| --- | --- |
| 模型决策 / 工具启动 | 400 / 1164 |
| fs.read | 459，416成功、43失败；138次相同参数复发 |
| 范围与路径失败 | 17次请求超过400；7次反向范围；fs.read InvalidRequest26、PathNotFound16、SchemaMismatch1 |
| Git | status18次全失败/17参数复发；diff8次全失败/6参数复发 |
| 实际输入tokens | 中位37,674，p95 40,014，最大42,838 |
| 本地估计输入tokens | 中位34,299，输入估算预算34,406 |
| actual/estimated配对比值 | 中位1.1085，p95 1.1818，最大1.2462 |
| 无可证明交付推进动作 | 最大212；不等于全部动作无信息价值 |

输入估算和供应商报告值存在差异；这是校准样本，不是超额账单或模型绝对窗口违规证明。已有30%余量和后置reported cap保持；估算差异不能完全归因某种tokenizer，未重做最终wire和上游注入因果验证。

Runtime400轮工具均正常选择12–15个，**只有预留第400报告轮没有工具**，15条omission原因都是`decision_budget_finalization`。[model.rs](../../../crates/agent-runtime/src/actor/model.rs)818–824与[surface.rs](../../../crates/agent-runtime/src/surface.rs)的显式预算收尾一致。没有工具预算饥饿的证据，ordinary final/exit0也不能证明任务自然收敛或持久关闭。

### Context与GC的边界

400次BeforeModel、29次Checkpoint维护；最后模型准备前resident1156项/2,860,696 bytes，active117项约58,183估算tokens，cooling574/archived465，warm/pending/cold/external0。回合末完整GC才退出1132项/外置64项，IO错误0、删除0。

[maintain](../../../crates/context-simple/src/engine.rs)3239–3266主要执行minor维护，完整GC在既有Runtime边界执行；[评分](../../../crates/context-simple/src/policy/simple.rs)recency和tool-hot TTL以用户turn计时。这次400决策仍在同一用户turn，不能由模型轮数推断旧项已经失热。可以确认长回合积累和选择预算压力；没有RAM耗尽、延迟根因或GC删除正文的实证。

既有报告required miss0、optional budget excluded4643不等于全部任务相关事实完整，也不等于4643份独立证据丢失：可选miss会跨轮重复，部分属于foreground计划或Runtime最终drop，初始候选跳过不逐项记miss。末模型前reread分类162 previously-selected/80 descriptor/173 resident-unselected/15 first-read只有路径级语义，不能直接划成浪费和必要召回。

后续Context方向应先改善最终帧可见性、区间和排除原因观测，再依据真实压力选择有界可逆GC/热度政策实验。沿RuntimeActor已有operation lane维护、保留required/root/checkpoint证据、取消需abort/join，不能只把GC变频繁或降低阈值就宣称提升质量。

### 决策执行的优先改进

1. Git非仓库条件的结构化恢复反馈：当前[git.rs](../../../crates/tool-runtime/src/tools/git.rs)discover错误经Core泛化为InvalidRequest。明确仓库可用性和本次未执行事实、可选下一检查，不自动git init；权限/timeout/unsupported layout不能误报非仓库。当前missing-path negative fact没有适用条件，不能把这26次Git失败说成该机制失效。
2. 让重复失败和停滞反馈指向具体未解义务/改变策略，并由同一检查的复验解除。当前[ExecutionState](../../../crates/agent-runtime/src/execution/state.rs)已有软advisory和默认prompt接线，最多212动作无可证明交付推进说明提示不足以使策略改变，不是完全未接入。
3. 原Stage A失败及认证检查未明确恢复是质量问题，但详细CTRF和正文受损，不能从损坏记录猜出具体业务补丁、把任意exit0当复验通过或人工修题。completion-repair只处理已有修复episode，不应扩成所有普通开发动作的强制终态。

## 已执行检查与交付边界

- `python -B target/read-context-audit-20261003/inspect_trace.py`：exit0，受限数值派生，原SHA保持；不是完整权威日志修复。
- `cargo run --offline --manifest-path target/read-context-audit-20261003/read-windows/Cargo.toml --target-dir target/read-context-audit-20261003/read-windows/build`：exit0，真实工具/broker的14组覆盖和边界反例，供应商0。
- 公共ContextEngine API探针在 `target/read-context-audit-20261003/context-shape`：exit0，真实引擎区间归因反例，供应商0；不是完整Runtime真实模型质量验证。

读源范围：fs.read/共享分页及关键broker路径完整读取；Context materializer/maintain/评分/消费ack、Runtime model/negative facts/ExecutionState与直接调用方围绕本次问题读取。Git生产发现路径完整读取。没有全仓逐文件审查或全workspace CI，也没有修改算法/预算来实现上述建议。上一片Windows taskkill Access denied限制仍单独保留。

推荐先选“分页有界进展与结构化续读”生产切片，再做Git恢复反馈和范围级Context观测。GC性能/策略和真实模型质量另需有界验证；本报告不自动授权新付费窗口、旧恢复或全仓改造。机器回执：[READ_CONTEXT_EXECUTION_AUDIT_20261003.json](READ_CONTEXT_EXECUTION_AUDIT_20261003.json)。
