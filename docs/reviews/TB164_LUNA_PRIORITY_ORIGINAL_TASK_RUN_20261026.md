# TB164：Luna/high/priority 单次原题原裁判完整窗

日期：2026-10-26，Asia/Shanghai。用户在已审阅的完整窗规格后明确回复“改用GPT6-Luna试试 开倍速，继续”，因此授权这一窗并修改模型及服务档位。本轮保留 high 思考，倍速按原完整长窗已有的 priority 请求方式接线，不再重复询问启动授权。

当前终态：**GRADED_FAILED，reward 0.0，2/18通过、16/18失败**。本窗实际运行约306.37秒、21次模型决策、33次工具调用后，模型以普通final明确承认迁移未完成。未耗尽400决策/8小时上限，未由权限拒绝、取消、宿主超时或上下文预算强制收尾。持久Task仍active/OperatorClosureOnly、可信验证来源与coverage均为0；exit0不当持久完成。运行期没有人工修改候选、源码、配置或原题，没有反馈或应用探针，没有自动付费后继。

## 固定窗口与身份

| 项目 | 已冻结事实 |
| --- | --- |
| identity | `tb164-autonomous-e2e-luna-high-priority-20261026` |
| 原题/裁判 | 原 live-database-cutover、原 original verifier、新鲜环境 |
| trial | `live-database-cutover__zeBwovm` |
| TaskId | `2d82ae44-ee39-47ac-a799-35226c9d4433` |
| RunId | `7a686d75-f642-445b-bf83-c85c2883250a` |
| 模型/请求档位 | `gpt-6-luna / high / service_tier=priority`，Responses，原8317 |
| profile | `next-long-luna-high-priority-v1` |
| 决策/转发 | 400 Runtime decisions / 460 gateway forwards |
| Token 上限 | 16000000 input（含 unknown 预留）/3276800 output |
| 时间上限 | Agent8h / host9h，Restart=no |
| 重试 | 全局60 reissues、单请求10、连续unknown11、headroom1，先持久记账、不退unknown |
| Context | 默认 dynamic/SimpleContext，原维护额度0，不启用缓存实验布局 |
| ELF SHA | `38496c4e3c2f6e509d06f95536b1604a933ae3431d01842880dfc80cca35d174` |
| plan SHA | `bcd4cfa173a8b4e3911b9651ee1f401927408503476d4063878dffa430bb543e` |

原题 commit `452bf305c6daa62fc59061d22133a7cbc7c1572e` 的40文件、原镜像、原 Core 写入/进程 grant 模板、token/time/retry边界保持。实际 plan 与 TB162 已批准规格的 policy 逐字段比较，仅 model、service_tier 改变；思考保持 high。真实 grant 在本次准备时生成、冻结，未续用或冲销旧窗口。

## 本轮接线与免费检查

新增独立 `luna_long_profile.py`，runner/host/Windows launcher 使用固定名称到固定文件的白名单。Luna 绑定共同10个控制器加所选 Luna 模块，严格11项；Sol/high/default仍可用，原Sol profile字节不变。未知名称、任意路径、混入另一profile、缺少selector、当前/冻结哈希漂移均在执行工厂前拒绝。两处 `-B -X pycache_prefix` 及 Harbor 字节码隔离保持。

本轮完整读取新增/修改配置、registry、宿主准入和新增测试；对遗留 runner 其余调用方按本切片局部核对，没有全仓审查或新 Rust 生产改动。

- TB162封存340项逐字节通过；581项Rust/Cargo输入零漂移，原ELF直接复用。原题40文件、task/verifier与五个缓存服务的镜像引用均精确匹配。
- 本地只读模型目录返回200，报告包含 `gpt-6-luna`；没有产生推理请求。
- 最终受影响 suites：Windows138项运行、126通过/12跳过；Linux138项运行、132通过/6跳过；均0失败、执行期间源码零漂移。
- 定向Luna/Sol/原runner回归60项、宿主Windows/Linux25项分别完成；独立配置审计42项全部通过。
- 实际 Native→新建 loopback fixture 的最终HTTP为 Luna/high/priority；错误模型、default/fast/auto和超额output都被真实relay拒绝。fixture只有合成用量，不作供应商质量或计费证据。
- 本次具体 plan、40文件、实际grant、schema、镜像ABI、宿主profile绑定全部免费准入核验通过。初轮批量测试 helper 缺少仓库 package import root，补齐调用环境后通过；未改生产以迎合失败。

## 实际启动与早期观察

首次 Windows PowerShell 启动检查因当前命令环境缺少 Get-FileHash 而退出，发生在任何 Windows/Linux/model准入记录之前。逐一确认预留目录及准入记录不存在后，以可用 PowerShell7调用同一冻结launcher成功。没有重放任何已收费模型请求，也没有改变计划或另开窗口。

Windows Task Scheduler 和 WSL systemd 已接管，普通 uid1000、Restart=no；正式host及model准入记录存在。新原环境独立启动，未导入旧候选、Task、checkpoint或数据库。准备输入768项源码记录、11个controller、原ELF、原题与grant分别锁定，见准备目录的 source-candidate-paid.json 与 prepared-window-audit.json。

冻结的初段启动见证记录20次转发、19个logical request、一个未知后受控重试，known input354476；当时未知预留 input22733/output24576。它只是该时点快照，不能当终态总量。所有20条请求的requested tier为priority，但19条已知响应的reported tier均为default。因此目前只能确认请求已携带priority，不能声称上游实际提供了倍速或某个收费倍数；后续以实际响应和时序分别报告。

## 原裁判、交付与直接失败链

原独立verifier正常结束，trial exception为空，声明的四件artifact均收集。StageA原MySQL服务继续成功处理write15477/read77380/readback12706，fail_count0；StageB十六项全部失败。这不能表明迁移成功，也没有新的人为评分或候选修补。

直接链路已按typed事件及原始工具输出核验：

1. seq194初次缺少psycopg2，安装后已经能连接PG。
2. seq321第一次DDL+copy大事务缺少`psycopg2.extras`导入，脚本异常分支明确rollback。
3. seq333–335补导入后再次整表fetchall、逐行execute、末尾commit；达到显式120000ms期限，输出停在读取orders1004157处。
4. seq349模型自己查询PG public表，结果`[]`；seq355工具面仍有12项ready、omitted0/blocked0，包含process.session。
5. seq357末次输入30204、输出476，未达到34406输入预算或16384输出上限；seq361发普通final，承认尚需CDC/dual-write及完整验证。

实际交付patch4437B，只修改API的config/db/main/requirements四文件。`pg.dump`1275B，独立只读TOC确认没有TABLE或TABLE DATA，只有schema权限元数据。原裁判缺少六张public正式表、`/users`写入500；latency项无法建立成功探针样本，不能说成独立测得p95超标。现有证据支持复制失败/超时后停止推进，不能把唯一原因归给Context、priority或供应商延迟。

## 实际重复、输入、缓存与账本

33次工具的canonical参数摘要全部对齐Core。精确参数重复3/33＝9.09%，没有显式poll；三组都发生在对应文件编辑之后，属于新revision读取。同版本main.py分页1–200与201–467没有覆盖重叠，不能将其叫重复浪费。

22份Native捕获中原User2667B每次恰有一份、完整message精确重复为0。最后四份捕获各有一处705B `git.diff`失败回执同时进入Context和Tool历史，额外可见2820B；没有验证可安全移除或等量节省计费token。本窗没有匹配的旧版本付费对照，不能用较短、未完成的轨迹宣称重复率或成本已改善。

最终22次转发＝21个成功logical model操作＋首请求一次未知后受控重试；未知边界为上游HTTP500/internal_server_error，约2秒后按原机制重试恢复，同logical request body SHA保持。已知输入414739、输出8116、cached input48640，均逐项对齐Native与durable ledger；unknown input22733/output24576仍预留，不退款、不复用作新额度。46条durable记录有效且closed、active0，最终账本审计320项通过。初次审计误把账本扁平计数字段当nested usage，失败与原审计源码均保留；按实际schema逐字段核对后通过，并非生产账本不一致。

全部22请求均为priority；21条已知响应全部reported default，另1条未知。因此本窗不能证明priority调度或倍速兑现。19次各报告2560缓存token，合计占已知输入11.73%，归因记录均落在工具schema；没有独立KV/cache或实际账单降费结论。

## 跟进与终态收口

同聊天只读 heartbeat `tb164-luna` 曾启用，本窗提前终态后由当前回合直接完成审计并已暂停。Windows/Linux宿主退出0、中转closed/active0；只移除了本轮自有且已结束的ScheduledTask，候选、artifact和按原配置保留的容器未动。监督不拥有Runtime/Core权限，也没有启动后继或恢复已评分窗口。

原grade、18项trace、交付、自动checkpoint、持久Task、精确重复、实际输入/缓存/档位、known/unknown和冻结哈希均分别审计；原证据审计前后SHA保持。旧TB161及更早unknown、TB162封存保持。本窗的后续重点候选是长复制操作超时后的安全恢复、批量/异步执行选择，以及未完成目标下的持续执行策略；不能靠盲目重放、强行把普通final当完成或绕过OperatorClosureOnly来处理，也不由本报告自动产生新付费任务。

证据：[正式窗口](../../experiment-evidence/tb164-autonomous-e2e-luna-high-priority-20261026/)、[业务审计](../../experiment-evidence/tb164-luna-fast-long-launch-20261026/terminal-business-audit.json)、[重复审计](../../experiment-evidence/tb164-luna-fast-long-launch-20261026/terminal-repeat-audit.json)、[账本审计](../../experiment-evidence/tb164-luna-fast-long-launch-20261026/terminal-accounting-audit-v2.json)、[本轮准备](../../experiment-evidence/tb164-luna-fast-long-launch-20261026/)、[实际启动见证](../../experiment-evidence/tb164-luna-fast-long-launch-20261026/run-started.json)。
