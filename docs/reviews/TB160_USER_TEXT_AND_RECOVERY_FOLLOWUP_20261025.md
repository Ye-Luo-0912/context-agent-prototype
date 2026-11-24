# TB160：重复正文与恢复边界续查

本轮实际复现并修复四类问题：失败的管理 checkpoint 被普通继续绕过、热完成目录淘汰后旧 CAS 视图复用、恢复正文被覆盖窗口重复占槽，以及必需 UserMessage 与准确 User 来源重复输入。共享工作树没有重置、暂存或提交。

## 已复现故障和实现

1. **普通控制对话必须遵守恢复栅栏。** 默认 durable admission 关闭时，forget 的维护或实际 atomic 写入失败后，typed continue 拒绝，但普通 `go on` 曾继续 ingest 并启动模型（2→3 次）。[修复](../../crates/agent-runtime/src/actor/turn.rs) 在 Context prepare/ingest 前复用既有 durability gate。普通 Dialogue 原文和空白继续保留；实质新修订策略未扩大。只读 capture 不是 durable ACK；故障修复后通过真实写入、verified load 和新 Runtime restore 恢复。检查等待 future 堆分配，避免扩大 Actor command future 导致 Windows 测试栈溢出。
2. **完成任务热淘汰不能让旧管理视图恢复有效。** 原 TaskId 高水位只在 restore 时采集，Task 在首次 restore 前完成并被 64 条热目录淘汰，其版本可丢。实际完成 66 个 Task 后恢复旧 active snapshot，旧 r2 的 forget 被接受。现在以进程内 `Option<u64>` 最大已见管理版本替代历史 TaskId Map；成功 input/forget 都观察版本，恢复对不高于恢复前 floor 的版本做 checked 重基。冷 Actor 保留已存版本，不改 execution revision、审批或债务，不保留无限 TaskId 历史。
3. **恢复窗口保持准确覆盖并节约原预算。** 高频 L1–100 先入选、同版完整 L1–200 后到时，旧选择器既恢复两份覆盖正文，又可因重复字节占预算而错误拒绝完整窗口。现在新完整窗口先计算可释放的旧窗口字节/槽位，再检查原限制；四槽满后仍可做支配替换。候选失败、裁剪、stale、别版本、不可比较或释放后仍超限时保留原数据。原 turn/journal、Fresh 和范围契约未改，四槽/单 16 KiB/总 32 KiB 未扩大。
4. **准确 User 文本在同请求内共享。** SimpleContext 有意保留 Pinned/PromptRequired UserMessage；完整原文已在本次 User 来源或 Turn User 中时，原先仍发送两份。[渲染器](../../crates/agent-runtime/src/prompt.rs) 现在用 digest、字节数和实际 User witness 的 `user_text_reference` 表示准确相同文本，保留 Context item ID、kind/scope/semantic。它不是两个用户事件身份相同的证明。Partial、file-stamped、Summary/Error、变更或缺失见证保留字面正文；原 Context 存储不变，不增加文件覆盖或授权。

最后一项只改变最终表示；Context 选材仍保守按原文成本，不宣称已返还全部选材配额。免费真实 SimpleContext Required 根用例中，4,531 字节原文副本 2→1、Context 消息 4,636→349 字节；原审计 ID 和必需根仍可追踪。

## 免费验证与范围

完整读取修改函数、直接调用链和新增回归；对大型 Actor、Prompt、TaskManager、恢复与相关旧测试做定向读取和差异审查，不是全仓逐行审计或远端全量 CI。

| 已执行范围 | 结果 |
| --- | --- |
| 控制栅栏 | 2 项通过，各覆盖 admission off/on × 维护/真实 atomic 失败；只读 capture 仍 fence，真实恢复后可继续 |
| 热淘汰 CAS | 新 4 项及原 3 项通过：input/forget 版本越过热淘汰、MAX 预检不改事实、fresh cold 版本保持 |
| 恢复窗口 | 6 项通过；原实际 3 红覆盖重复、32 KiB 误拒、四槽截断；负例保护不同版本、失败、clipped、oversize、stale 和互不覆盖区间 |
| User 文本 | 3 项通过：真实 SimpleContext required 源、current User witness、partial/file/Summary/变更/缺 witness 负例 |
| Runtime | 分阶段 Windows 库 673 / Linux 库 675 通过，各 1 项既有忽略；Actor 102、Instance 31、最终 Turn 202 / 1 忽略；CAS 3、链 2、新热淘汰 4 通过 |
| 缓存/契约/静态 | Compose 57、缓存与恢复 12、Conformance 35；Clippy、workspace all-targets check、fmt、文档检查通过 |

原行为红、两次全矩阵中间失败、源阶段清单与退出码均保留。完整 Windows 测试发现新增等待 future 的栈压力，堆分配后原失败及全库通过；旧 Context fixture 在 host anchor patch 后以纯继续越过未落盘债务的假设不再合法，改为明确的新实质 review 输入，退休后直接继续和失败 fence 断言没有放宽。修订后的同一 fixture、最终完整 Turn 矩阵均通过。

## 有界真实任务

两新 Task 各十二阶段，沿用 `http://127.0.0.1:8317/v1`、`gpt-6.1-sol/high/default`，无倍速、warmup、人工修文件或裁判反馈。场景与 TB158 相同，包含复合修订、局部例外及撤销、条件到期、精确同文重申、拒绝草稿与真正 `--resume --continue`，两组均 12/12 文件及身份校验通过。

本次显式选用受支持的 **Rolling** 引擎，让替代引擎返回历史 UserMessage，再验证 Runtime 的同文引用；Rolling 选择/压缩策略没有修改。默认 SimpleContext 的必要审计根路径由免费真实引擎回归覆盖。不能把本次 Rolling 输入结果说成默认 SimpleContext 整体降费。

| 指标 | 原版 | 候选 |
| --- | ---: | ---: |
| 正确业务阶段 | 12/12 | 12/12 |
| 已知模型响应 | 24 | 24 |
| HTTP 转发 | 25 | 24 |
| 已知输入 token | 164,981 | 153,698 |
| 已知输出 token | 2,518 | 1,897 |
| cached input | 0 | 2,304 |
| unknown 请求 | 1 | 0 |
| unknown 输入/输出预留 | 20,599 / 24,576 | 0 / 0 |

已知输入减少 11,283（约 6.84%），但原版未知用量没有返回，不能将已知样本差异当稳定总费用/缓存因果。每个准确引用的真实正文、User 角色、原 Context 身份和实际见证需要以独立审计原件为准，不由正文相同推断事件身份相同。选择的引擎、随机模型输出和重试也限制总体成本归因。

上限保持 56 转发 / 1M 输入 / 262,144 输出，单请求重试 10 / 总 20；实际 49 转发、一次有界恢复重试，48 次已知结算，输入 318,679 / 输出 4,415 / cached 2,304。一个 unknown 保留输入 20,599、输出 24,576；窗口已关闭、active=0，没有重放未知用量或自动付费后继。

独立 [审计报告](../../experiment-evidence/tb160-repeat-and-recovery-20261025/paid-audit-final-v5.json) 最终 8,087 项检查通过，82/82 个引用各自核对：原 Context ID/typed record、当轮 ContextPrepared、最终成功操作消费事实、哈希 logical capture、实际 HTTP 和唯一完整 User witness。原事件 ID 与新 input ID 分别记录。引用对应正文累计 88,178→19,904 字节；候选仍有 48 份、47,230 字节短 User 文本重复，符合保守阈值，没有宣称所有重复已经消除。同阶段/同轮的已知成功请求中，旧版为 130 份、135,408 字节；若再计一次 unknown 则是 131 份、136,560 字节，两种统计分开，不将未知消费冒充已知样本。

原版 unknown 后同一逻辑操作恢复成功时，debug capture 可有两份同 SHA；最终操作的消费 ACK 不证明首次 unknown 的供应商消费。审计分别处理逻辑操作和尝试。原离线审计 Path/bytes、ContextSelected 数量和重试 capture 身份错误及日志保留，不修改原始数据。

详见 [冻结计划](../../experiment-evidence/tb160-repeat-and-recovery-20261025/paid-live/plan.json)、[账本审计](../../experiment-evidence/tb160-repeat-and-recovery-20261025/paid-live/ledger-audit.json) 和本轮独立审计文件。预检后的测试 fixture 适配发生在任何供应商准入前，旧未执行计划、源锁和二进制仍保留，最终按重新固定的计划执行。

## 交付及限制

主源锁由 749→753 文件，8 个已有文件改变、4 个新增测试、741 个原字节保持。付费源与最终功能源一致；没有改 Core 权限、effect 身份、artifact 读取授权或任务编排权威。

本轮没有新增 NLP 退休器，也没有把 Summary 直接当作有效要求；普通同文重申后的旧摘要解释仍应按实际失败扩展。慢 atomic 磁盘 I/O 占据既有等待边界是静态候选，未有可门控真实 I/O 复现，不列为已修故障。保留容量、模型最终窗口、恢复引用数量和工具读取授权仍是不同界限；进程管理 floor 不构成跨进程全局撤销墓碑。
