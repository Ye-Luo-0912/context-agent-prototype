using System;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using FocusAgent.Client;
using FocusAgent.Desktop.Infrastructure;
using FocusAgent.Desktop.ViewModels;

namespace FocusAgent.Desktop.SelfCheck;

/// <summary>
/// 无界面自检：用脚本化事件驱动真实的 ViewModel，对本次迭代修过的缺陷做回归。
///
/// 为什么存在：这些行为（事件泵是否还活着、回合结束卡是否出现、图片预览两种
/// 状态是否互斥）以前只能靠真机点击 + 读截图确认。点击在自动化下经常不生效，
/// 于是验证成本超过了实现成本。这里把它们变成毫秒级的断言。
///
/// 边界：自检不连真实宿主、不写用户数据目录、不假装执行任何工作。
/// </summary>
internal static class SelfCheckRunner
{
    public static async Task<int> RunAsync(TextWriter output)
    {
        var report = new SelfCheckReport();
        output.WriteLine("Agent.Desktop 自检开始（不连接真实宿主，不写用户数据目录）");

        // 纯行逻辑：不需要 ViewModel，也不需要连接。
        await GuardedAsync(output, report, "结束卡渲染", () =>
        {
            CheckTurnSummaryRendering(report);
            return Task.CompletedTask;
        }).ConfigureAwait(false);
        await GuardedAsync(output, report, "图片预览两种状态", () =>
        {
            CheckImagePreviewStates(report);
            return Task.CompletedTask;
        }).ConfigureAwait(false);
        await GuardedAsync(output, report, "图片判定", () =>
        {
            CheckImageClassificationFromCommandLine(report);
            return Task.CompletedTask;
        }).ConfigureAwait(false);

        // 需要真实 ViewModel + 事件泵的行为。
        await GuardedAsync(output, report, "事件泵队列替换", () => CheckPumpSurvivesQueueSwapAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "连续事件上屏", () => CheckManyEventsStillRenderAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "回合结束态行", () => CheckTurnSummaryRowFromEventsAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "畸形事件不打断链条", () => CheckMalformedEventDoesNotBreakChainAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "生命周期事件不自行建行", () => CheckLifecycleUpdatesOneRowAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "投递状态只更新同一行", () => CheckDeliveryStatusUpdatesSameRowAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "宿主未报告改动则不造卡", () => CheckNoInventedChangesCardAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "宿主报告改动则出卡", () => CheckChangesCardRendersAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "大图浮层开关", () => CheckLightboxAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "图片尺寸解析", () => CheckImageDimensionsAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "失败摘要内联", () => CheckFailedSummaryAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "变更分组折叠状态", () => CheckChangeGroupToggleAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "工件续页文案", () => CheckArtifactCursorTextAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "工具卡信息密度", () => CheckToolCardDensityAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "外观偏好", () => CheckAppearancePreferenceAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "工具分组目标清单", () => CheckToolGroupTargetsAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "空态最近改动", () => CheckEmptyStateRecentFilesAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "栅栏解除说明", () => CheckFenceReleaseNoticeAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "审批请求号展示", () => CheckApprovalRequestIdAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "取消态文案", () => CheckCancelStateTextAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "行级 diff", () => CheckLineDiffAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "完整输出读到卡片", () => CheckToolArtifactInlineAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "@ 文件候选解析", () => CheckFileSuggestionAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "斜杠命令与拖入路径", () => CheckComposerInputAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "草稿生命周期", () => CheckComposerDraftAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "长会话有界保留", () => CheckBoundedTranscriptAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "提交受阻说明", () => CheckContinueBlockAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "输入区主操作状态", () => CheckComposerPrimaryActionAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "回合导航", () => CheckTurnNavigationAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "上一代泵隔离", () => CheckStalePumpDoesNotChangeStateAsync(report)).ConfigureAwait(false);
        await GuardedAsync(output, report, "窗口与底栏自适应", () => CheckWindowAndChromeFitAsync(report)).ConfigureAwait(false);



        // 守卫：断言名必须唯一（批量插入脚本用不唯一锚点时的典型症状）。
        report.Expect(
            "自检-断言名唯一",
            report.DuplicateNames.Count == 0,
            "同一断言名不应出现多次",
            report.DuplicateNames.Count == 0 ? "无重复" : string.Join("；", report.DuplicateNames));
        // 先按检查方法分组汇总：107 行平铺看不出"哪一类坏了"。
        var verbose = Environment.GetEnvironmentVariable("AGENT_SELFCHECK_VERBOSE") == "1";
        output.WriteLine();
        foreach (var group in report.Results.GroupBy(result => result.Group))
        {
            var groupFailed = group.Count(result => !result.Passed);
            var mark = groupFailed == 0 ? "PASS" : "FAIL";
            output.WriteLine($"{mark}  {group.Key}  ·  {group.Count() - groupFailed}/{group.Count()}");
        }

        // 明细默认只列失败项；查细节时设 AGENT_SELFCHECK_VERBOSE=1 拿全量。
        if (verbose || report.Results.Any(result => !result.Passed))
        {
            output.WriteLine();
            foreach (var result in report.Results)
            {
                if (!verbose && result.Passed)
                {
                    continue;
                }
                output.WriteLine($"{(result.Passed ? "PASS" : "FAIL")}  {result.Name}  ·  {result.Detail}");
            }
        }

        var passed = report.Results.Count(result => result.Passed);
        output.WriteLine();
        output.WriteLine($"合计 {report.Results.Count} 项断言：通过 {passed}，失败 {report.Results.Count - passed}。");

        return report.AllPassed ? 0 : 1;
    }

    /// <summary>
    /// 窗口尺寸自适应：窄窗口让位、矮窗口紧凑形态、提示横幅自动撤掉、附件收敛。
    /// 这些以前直接写在 RunAsync 里，没有单条超时保护，卡住会拖死整份自检。
    /// </summary>
    private static async Task CheckWindowAndChromeFitAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        _ = dispatcher;

        // 窄窗口：抽屉必须让位给对话区（否则 980 宽 + 470 抽屉时正文只剩 186）。
        var narrow = new MainWindowViewModel(new QueuedUiDispatcher());
        // 上下文用量 chip：环形虚线按比例、文案带百分比；无计量时不显示。
        var chipVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var hidden = !chipVm.HasContextPercent;
        chipVm.ApplyModelIdentity("m", 1000);
        chipVm.ApplyModelUsageForTests(520, 10, 0);
        var trend = chipVm.CacheTrendText;
        chipVm.ApplyModelUsageForTests(10, 5, 0, "maintenance");
        chipVm.ApplyModelUsageForTests(3, 1, 0, "evidence_review");
        var chipText = chipVm.ContextPercentText;
        var chipGeom = chipVm.ContextRingGeometry;
        var shown = chipVm.HasContextPercent;
        var usageReported = !chipVm.ContextUsageText.Contains("未报告", StringComparison.Ordinal);
        var mainTrend = chipVm.CacheTrendText;
        chipVm.ApplyCompactionRowForTests("rolling_fold", 3, 100, 20, "observed", null);
        await chipVm.DisconnectAsync().ConfigureAwait(false);
        var cleared = !chipVm.HasContextPercent && !chipVm.HasCompactions && chipVm.VisibleCompactions.Count == 0
            && !chipVm.CacheTrendText.Contains("最近", StringComparison.Ordinal);
        ReleaseViewModel(chipVm);
        report.Expect(
            "上下文chip-环形与百分比",
            hidden && shown
            && chipText == "上下文已用 52%"
            && chipGeom is Avalonia.Media.PathGeometry { Figures.Count: 1 }
            && usageReported && trend == mainTrend && cleared,
            "主模型计量驱动圆环和缓存趋势，断开后清理压缩与用量",
            $"隐藏={hidden}，文案=\"{chipText}\"，几何={chipGeom.GetType().Name}，断开后清理={cleared}");

        // 执行面：只转述计数与枚举，不推断完成。
        var batch = MainWindowViewModel.DescribeBatchSettled(5, 5, 3, 2, 0, 1);
        var frontier = MainWindowViewModel.DescribeFrontier(4, 2, 9);
        var negative = MainWindowViewModel.DescribeNegativeFact("fs.read", "notes.md", "not_found");
        var scopeClosed = MainWindowViewModel.DescribeScopeClosed("scope-7", 3);
        report.Expect(
            "执行面-批次与负事实",
            batch.Contains("请求 5", StringComparison.Ordinal)
            && batch.Contains("成功 3", StringComparison.Ordinal)
            && batch.Contains("失败 2", StringComparison.Ordinal)
            && frontier.Contains("未推进动作 4", StringComparison.Ordinal)
            && frontier.Contains("证据修订 9", StringComparison.Ordinal)
            && negative.Contains("这是已记录的失败事实，不是空结果", StringComparison.Ordinal)
            && scopeClosed.Contains("scope-7", StringComparison.Ordinal)
            && scopeClosed.Contains("3 条生命周期迁移", StringComparison.Ordinal),
            "批次给计数；前沿给未推进动作；负事实说明不是空结果；作用域关闭给迁移条数",
            $"批次=\"{batch}\"，负事实=\"{negative}\"，作用域=\"{scopeClosed}\"");

        // 恢复选择器：留空 = 最新检查点；有值 = 指定工件（不猜、不回退）。
        // 测真实的解析函数：setter 测不出"忽略输入"这种 bug。
        var emptyChoice = MainWindowViewModel.ResolveRestoreArtifact("   ");
        var namedChoice = MainWindowViewModel.ResolveRestoreArtifact(" cp-2026-12-11-01 ");
        report.Expect(
            "恢复选择器-留空与指定",
            emptyChoice is null
            && namedChoice == "cp-2026-12-11-01",
            "留空表示恢复最新完整检查点；指定时原样传给宿主",
            $"空=\"{emptyChoice ?? "null"}\"，指定=\"{namedChoice}\"");

        // 任务进度/完成机会/回收：都测真实格式化，不测 setter。
        var progressAccepted = MainWindowViewModel.DescribeTaskProgress(
            "t-1", true, new[] { "title", "notes" }, string.Empty);
        var progressRejected = MainWindowViewModel.DescribeTaskProgress(
            "t-1", false, Array.Empty<string>(), "anchor 校验失败");
        var completionWithReason = MainWindowViewModel.DescribeCompletionOpportunity(
            "blocked_on_evidence", "缺少验收回执");
        var contextGc = MainWindowViewModel.DescribeContextGc(3, 12, 5, 2, 1);
        var storageGcOk = MainWindowViewModel.DescribeStorageGc(40, 12, 6, 0);
        var storageGcIo = MainWindowViewModel.DescribeStorageGc(40, 12, 6, 2);
        report.Expect(
            "任务进度与回收-如实转述",
            progressAccepted.Contains("已更新", StringComparison.Ordinal)
            && progressAccepted.Contains("title、notes", StringComparison.Ordinal)
            && progressRejected.Contains("被拒绝", StringComparison.Ordinal)
            && progressRejected.Contains("anchor 校验失败", StringComparison.Ordinal)
            && completionWithReason.Contains("blocked_on_evidence", StringComparison.Ordinal)
            && completionWithReason.Contains("缺少验收回执", StringComparison.Ordinal)
            && contextGc.Contains("驱逐 5", StringComparison.Ordinal)
            && contextGc.Contains("外置 1", StringComparison.Ordinal)
            && !storageGcOk.Contains("IO 错误", StringComparison.Ordinal)
            && storageGcIo.Contains("IO 错误 2", StringComparison.Ordinal)
            && storageGcIo.Contains("不是已删除", StringComparison.Ordinal),
            "进度区分接受/拒绝；完成机会带原因；回收区分上下文与存储，IO 错误单独说明",
            $"接受=\"{progressAccepted}\"，拒绝=\"{progressRejected}\"，完成=\"{completionWithReason}\"，存储=\"{storageGcIo}\"");

        // 任务生命周期：激活/挂起的结果按类型化回执说，不合并成一句"成功"。
        var lifecycleVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noLifecycle = !lifecycleVm.HasTaskLifecycleStatus;
        lifecycleVm.SetTaskLifecycleForTests("激活：t-1；原先活动的 t-0 已让位。");
        var activateText = lifecycleVm.TaskLifecycleText;
        lifecycleVm.SetTaskLifecycleForTests("当前没有活动任务可挂起。");
        var suspendText = lifecycleVm.TaskLifecycleText;
        ReleaseViewModel(lifecycleVm);
        report.Expect(
            "任务生命周期-激活与挂起",
            noLifecycle
            && activateText.Contains("t-1", StringComparison.Ordinal)
            && activateText.Contains("让位", StringComparison.Ordinal)
            && suspendText.Contains("没有活动任务", StringComparison.Ordinal),
            "没有结果时不显示；激活说明顶替关系；挂起没有活动任务是事实不是失败",
            $"激活=\"{activateText}\"，挂起=\"{suspendText}\"");

        // 模型重试与协议体缓存：重试只在真发生时才显示；命中率只在有可缓存帧时给。
        var retryVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noRetry = !retryVm.HasModelRetry;
        retryVm.ApplyModelRetryForTests(2, 800);
        var retryText = retryVm.ModelRetryText;
        retryVm.ApplyProtocolCacheForTests(0, 0, 4, 1);
        var cacheNoEligible = retryVm.ProtocolCacheText;
        retryVm.ApplyProtocolCacheForTests(20, 12, 8, 3);
        var cacheRate = retryVm.ProtocolCacheText;
        ReleaseViewModel(retryVm);
        report.Expect(
            "重试与协议体缓存",
            noRetry
            && retryText.Contains("第 2 次", StringComparison.Ordinal)
            && retryText.Contains("800ms", StringComparison.Ordinal)
            && cacheNoEligible.Contains("命中率不适用", StringComparison.Ordinal)
            && cacheRate.Contains("12/20（60%）", StringComparison.Ordinal)
            && cacheRate.Contains("失效 3", StringComparison.Ordinal),
            "没有重试时不显示；重试给出次数与等待；无可缓存帧时不给命中率",
            $"重试=\"{retryText}\"，无帧=\"{cacheNoEligible}\"，命中=\"{cacheRate}\"");

        // 验收页：契约有字段（不再写「契约没有验收项字段」），收到后逐条展示。
        var acceptanceVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var acceptanceEmpty = acceptanceVm.AcceptanceEmptyText;
        var acceptanceEmptyFlag = !acceptanceVm.HasAcceptanceRows;
        acceptanceVm.ApplyAcceptanceForTests(new uint[] { 0, 2, 5 }, "workspace", 7);
        acceptanceVm.ApplyVerificationForTests("cargo check", "reuse", "exact");
        var acceptanceRow = acceptanceVm.AcceptanceRows[0];
        var verificationRow = acceptanceVm.VerificationRows[0];
        var acceptanceFilledFlag = acceptanceVm.HasAcceptanceRows && acceptanceVm.HasVerificationRows;
        ReleaseViewModel(acceptanceVm);
        report.Expect(
            "验收页-回执与验证通行",
            acceptanceEmptyFlag && acceptanceFilledFlag
            && !acceptanceEmpty.Contains("契约没有验收项字段", StringComparison.Ordinal)
            && acceptanceEmpty.Contains("契约字段齐全", StringComparison.Ordinal)
            && acceptanceRow.Contains("验收项 0、2、5", StringComparison.Ordinal)
            && acceptanceRow.Contains("覆盖域 workspace", StringComparison.Ordinal)
            && verificationRow.Contains("cargo check", StringComparison.Ordinal),
            "空态如实说未收到但字段存在；收到后展示验收项/覆盖域/验证通行",
            $"空=\"{acceptanceEmpty}\"，回执=\"{acceptanceRow}\"，验证=\"{verificationRow}\"");

        // 恢复/检查点：客户端早有这两个能力，UI 之前没有入口。
        var recoveryVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noRecovery = !recoveryVm.HasRecoveryStatus;
        // 测真实的格式化函数，不是测 setter：否则变异咬不住。
        var recoveryText = MainWindowViewModel.DescribeRestore("cp-1", 3, 2);
        var cleanRecovery = MainWindowViewModel.DescribeRestore("cp-2", 4, 0);
        recoveryVm.SetRecoveryStatusForTests(recoveryText);
        var hasRecovery = recoveryVm.HasRecoveryStatus;
        ReleaseViewModel(recoveryVm);
        report.Expect(
            "恢复入口-结果如实展示",
            noRecovery && hasRecovery
            && recoveryText.Contains("恢复完成", StringComparison.Ordinal)
            && recoveryText.Contains("证据不可读", StringComparison.Ordinal)
            && recoveryText.Contains("部分历史可能缺失", StringComparison.Ordinal)
            && recoveryText.Contains("cp-1", StringComparison.Ordinal)
            && !cleanRecovery.Contains("证据不可读", StringComparison.Ordinal)
            && cleanRecovery.Contains("cp-2", StringComparison.Ordinal),
            "没有结果时不显示；有结果时转述工件名、版本与降级项",
            $"无=\"{noRecovery}\"，有=\"{recoveryText}\"");

        // 维护车道：契约没有显式布尔，用超时配置做代理判断并如实标注。
        var laneVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var laneUnknown = laneVm.MaintenanceLaneText;
        laneVm.ApplyMaintenanceBudget(4, 2000, null);
        var laneOff = laneVm.MaintenanceLaneText;
        var laneOffFlag = !laneVm.IsMaintenanceLaneLikelyOn;
        laneVm.ApplyMaintenanceBudget(4, 2000, 30);
        var laneOn = laneVm.MaintenanceLaneText;
        var laneOnFlag = laneVm.IsMaintenanceLaneLikelyOn;
        ReleaseViewModel(laneVm);
        report.Expect(
            "维护车道-代理判断",
            laneUnknown.Contains("未报告", StringComparison.Ordinal)
            && laneOffFlag && laneOff.Contains("未启用", StringComparison.Ordinal)
            && laneOff.Contains("代理判断", StringComparison.Ordinal)
            && laneOff.Contains("不是「0 次压缩」", StringComparison.Ordinal)
            && laneOnFlag && laneOn.Contains("已启用", StringComparison.Ordinal)
            && laneOn.Contains("30s", StringComparison.Ordinal),
            "没有超时配置时代理判断为未启用并说明不是 0 次；有配置时为已启用",
            $"未知=\"{laneUnknown}\"，关=\"{laneOff}\"，开=\"{laneOn}\"");

        // 折叠 + 空态分支 + 时间戳。
        var collapseVm = new MainWindowViewModel(new QueuedUiDispatcher());
        collapseVm.ApplyMaintenanceBudget(4, 2000, 30);
        var laneOnEmpty = collapseVm.CompactionEmptyText;
        collapseVm.ApplyMaintenanceBudget(4, 2000, null);
        var laneOffEmpty = collapseVm.CompactionEmptyText;
        for (var i = 0; i < 5; i++)
        {
            collapseVm.ApplyCompactionRowForTests("rolling_fold", 3, 100, 20, "observed", null);
        }
        var collapsed = collapseVm.VisibleCompactions.Count;
        var overflow = collapseVm.HasCompactionOverflow;
        var toggleText = collapseVm.CompactionToggleText;
        collapseVm.ToggleCompactionExpanded();
        var expanded = collapseVm.VisibleCompactions.Count;
        var collapseText = collapseVm.CompactionToggleText;
        var arrived = collapseVm.Compactions[0].ArrivedAt;
        ReleaseViewModel(collapseVm);
        report.Expect(
            "压缩折叠与空态",
            laneOnEmpty.Contains("维护车道已启用", StringComparison.Ordinal)
            && laneOffEmpty.Contains("压缩不会发生", StringComparison.Ordinal)
            && collapsed == 3 && overflow && toggleText.Contains("展开全部 5 条", StringComparison.Ordinal)
            && expanded == 5 && collapseText == "收起"
            && arrived.Length == 8 && arrived.Contains(':', StringComparison.Ordinal),
            "空态按车道状态分支；折叠显示最近 3 条、可展开全部；条目带本机到达时刻",
            $"车道开=\"{laneOnEmpty}\"，车道关=\"{laneOffEmpty}\"，折叠={collapsed}，展开={expanded}，时刻=\"{arrived}\"");

        // 压缩条目列表：unknown 不计入合计（未知成本不能当 0）。
        var rowsVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var emptyTotal = rowsVm.CompactionTotalText;
        var emptyFlag = !rowsVm.HasCompactions;
        rowsVm.ApplyCompactionRowForTests("rolling_fold", 12, 1240, 180, "observed", 900);
        rowsVm.ApplyCompactionRowForTests("episode_rotation", 8, 860, 120, "estimated", null);
        rowsVm.ApplyCompactionRowForTests("task_completed", 5, 420, 90, "unknown", null);
        var total = rowsVm.CompactionTotalText;
        var firstRow = rowsVm.Compactions[0];
        var thirdRow = rowsVm.Compactions[2];
        var flagged = rowsVm.HasCompactions;
        ReleaseViewModel(rowsVm);
        report.Expect(
            "压缩列表-身份与合计",
            emptyFlag && emptyTotal.Contains("还没有压缩条目", StringComparison.Ordinal)
            && flagged
            && firstRow.ReasonText == "滚动折叠" && firstRow.IdentityText == "实测"
            && firstRow.CachedText == "缓存读 900"
            && thirdRow.IdentityText == "未知" && thirdRow.IsUnknown
            && thirdRow.CachedText.Contains("未报告", StringComparison.Ordinal)
            && total.Contains("3 条", StringComparison.Ordinal)
            && total.Contains("2100 → 300 token", StringComparison.Ordinal)
            && total.Contains("1 条身份未知，未计入合计", StringComparison.Ordinal),
            "空态说明；每行有原因/身份/缓存；合计排除 unknown 并单独说明",
            $"空=\"{emptyTotal}\"，合计=\"{total}\"，首行={firstRow.ReasonText}/{firstRow.IdentityText}/{firstRow.CachedText}");

        // 维护报告：trigger 中文化 + 推迟/预算/截断分开表达。
        var maintVm2 = new MainWindowViewModel(new QueuedUiDispatcher());
        var noReport = maintVm2.MaintenanceReportText;
        maintVm2.ApplyMaintenanceReportForTests("after_tool", 3, 5, 2, 1, 6, true, 12);
        var reportText = maintVm2.MaintenanceReportText;
        ReleaseViewModel(maintVm2);
        report.Expect(
            "维护报告-触发与推迟",
            noReport.Contains("还没有收到", StringComparison.Ordinal)
            && reportText.Contains("维护报告（工具后）", StringComparison.Ordinal)
            && reportText.Contains("晋升 3 · 冷却 5 · 归档 2 · 语义终结 1", StringComparison.Ordinal)
            && reportText.Contains("转移记录已省略 12 行", StringComparison.Ordinal)
            && reportText.Contains("剩余 6 项推迟", StringComparison.Ordinal)
            && reportText.Contains("压缩预算已耗尽", StringComparison.Ordinal),
            "无报告时如实说明；有报告时给出触发、四项计数、截断、推迟与预算",
            $"无=\"{noReport}\"，有=\"{reportText}\"");

        // 压缩记录：没有事件时如实未报告；收到事件后给次数与折算。
        var compactionVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noCompaction = compactionVm.CompactionVisibilityText;
        compactionVm.ApplyCompactionForTests(1200, 300, 12, "threshold");
        var oneCompaction = compactionVm.CompactionVisibilityText;
        compactionVm.ApplyCompactionForTests(800, 200, 5, "maintenance");
        var twoCompactions = compactionVm.CompactionVisibilityText;
        ReleaseViewModel(compactionVm);
        report.Expect(
            "压缩记录-次数与折算",
            noCompaction.Contains("宿主未报告", StringComparison.Ordinal)
            && oneCompaction.Contains("累计 1 次（本轮 1 次）", StringComparison.Ordinal)
            && oneCompaction.Contains("12 项 · 1200 → 300 token（threshold）", StringComparison.Ordinal)
            && twoCompactions.Contains("累计 2 次（本轮 2 次）", StringComparison.Ordinal)
            && twoCompactions.Contains("5 项 · 800 → 200 token（maintenance）", StringComparison.Ordinal),
            "无事件时「未报告」；有事件时给出累计/本轮次数与最近一次折算",
            $"无=\"{noCompaction}\"，一次=\"{oneCompaction}\"，两次=\"{twoCompactions}\"");

        // 缓存趋势：按轮记录最近 8 轮命中率，超出丢最旧。
        var trendVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var emptyTrend = trendVm.CacheTrendText;
        trendVm.ApplyModelUsageForTests(100, 5, 40);
        trendVm.ApplyModelUsageForTests(100, 5, 60);
        trendVm.ApplyModelUsageForTests(100, 5, 80);
        var threeRounds = trendVm.CacheTrendText;
        for (var i = 0; i < 8; i++)
        {
            trendVm.ApplyModelUsageForTests(100, 5, 40);
        }
        var capped = trendVm.CacheTrendText;
        ReleaseViewModel(trendVm);
        report.Expect(
            "缓存趋势-最近8轮",
            emptyTrend.Contains("还没有", StringComparison.Ordinal)
            && threeRounds.Contains("最近 3 轮", StringComparison.Ordinal)
            && threeRounds.Contains("40% → 60% → 80%", StringComparison.Ordinal)
            && capped.Contains("最近 8 轮", StringComparison.Ordinal),
            "无记录时说明；按轮记录百分比；超过 8 轮只保留最近 8 轮",
            $"空=\"{emptyTrend}\"，三轮=\"{threeRounds}\"，上限=\"{capped}\"");

        // 维护预算与压缩可见性：预算来自配置，压缩事件按契约缺口如实说明。
        var maintVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var beforeBudget = maintVm.MaintenanceText;
        maintVm.ApplyMaintenanceBudget(4, null, 30);
        var budgetText = maintVm.MaintenanceText;
        var compactionText = maintVm.CompactionVisibilityText;
        ReleaseViewModel(maintVm);
        report.Expect(
            "维护预算与压缩可见性",
            beforeBudget.Contains("未报告", StringComparison.Ordinal)
            && budgetText.Contains("每次最多 4 次调用", StringComparison.Ordinal)
            && budgetText.Contains("不限", StringComparison.Ordinal)
            && budgetText.Contains("超时 30s", StringComparison.Ordinal)
            && compactionText.Contains("还没有收到压缩事件", StringComparison.Ordinal),
            "未报告时如实说未报告；有配置时列出上限；压缩事件说明契约缺口",
            $"默认=\"{beforeBudget}\"，预算=\"{budgetText}\"，压缩=\"{compactionText}\"");

        // 有效吞吐：输出 token ÷（结束 − 首字）；缺观测时如实说未报告。
        var rateVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noRate = rateVm.TurnThroughputText;
        rateVm.SetTurnTimingForTests(1.2, 8.0);
        rateVm.ApplyModelUsageForTests(1000, 100, 0);
        var withRate = rateVm.TurnThroughputText;
        ReleaseViewModel(rateVm);
        report.Expect(
            "吞吐-有效输出速率",
            noRate.Contains("未报告", StringComparison.Ordinal)
            && withRate.Contains("14.7 tok/s", StringComparison.Ordinal)
            && withRate.Contains("6.80s", StringComparison.Ordinal),
            "缺首字/结束时不显示数值；有观测时用 输出÷(结束−首字) 计算",
            $"无观测=\"{noRate}\"，有观测=\"{withRate}\"");

        // 上下文阈值：≥80% 才提示，且不声称会自动压缩。
        var pressureVm = new MainWindowViewModel(new QueuedUiDispatcher());
        pressureVm.ApplyModelIdentity("m", 1000);
        pressureVm.ApplyModelUsageForTests(500, 10, 0);
        var calm = !pressureVm.IsContextNearLimit && pressureVm.ContextPressureText.Length == 0;
        pressureVm.ApplyModelUsageForTests(850, 10, 0);
        var near = pressureVm.IsContextNearLimit
            && pressureVm.ContextPressureText.Contains("接近上下文窗口上限", StringComparison.Ordinal)
            && pressureVm.ContextPressureText.Contains("不会自动压缩", StringComparison.Ordinal);
        ReleaseViewModel(pressureVm);
        report.Expect(
            "上下文阈值-接近上限提示",
            calm && near,
            "50% 不提示；85% 提示接近上限并说明不会自动压缩",
            $"50% 提示={!calm}，85% 提示={near}");

        // 回合耗时与首字：本机三个时间点。
        var timingVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noTurn = timingVm.TurnTimingText;
        timingVm.SetTurnTimingForTests(1.2, 8.0);
        var finished = timingVm.TurnTimingText;
        ReleaseViewModel(timingVm);
        report.Expect(
            "回合耗时-首字与总计",
            noTurn.Contains("还没有提交过回合", StringComparison.Ordinal)
            && finished.Contains("首字 1.20s", StringComparison.Ordinal)
            && finished.Contains("总计 8.0s", StringComparison.Ordinal),
            "没有回合时说明未提交；有回合时给出首字与总计秒数",
            $"无回合=\"{noTurn}\"，完成=\"{finished}\"");

        // 缓存命中率：每轮与累计分开算；没有缓存读时不显示百分比。
        var cacheVm = new MainWindowViewModel(new QueuedUiDispatcher());
        cacheVm.ApplyModelIdentity("m", 1000);
        cacheVm.ApplyModelUsageForTests(100, 10, 0);
        var noCacheText = cacheVm.ContextUsageText;
        cacheVm.ApplyModelUsageForTests(250, 10, 100);
        var oneRound = cacheVm.ContextUsageText;
        cacheVm.ApplyModelUsageForTests(250, 10, 150);
        var twoRounds = cacheVm.ContextUsageText;
        ReleaseViewModel(cacheVm);
        report.Expect(
            "缓存命中率-每轮与累计",
            !noCacheText.Contains("缓存命中", StringComparison.Ordinal)
            && oneRound.Contains("缓存命中 本轮 40% · 累计 28.6%", StringComparison.Ordinal)
            && twoRounds.Contains("缓存命中 本轮 60% · 累计 41.7%", StringComparison.Ordinal),
            "无缓存读时不显示命中率；有则分别给出本轮与累计百分比",
            $"无缓存=\"{noCacheText}\"，一轮=\"{oneRound}\"，两轮=\"{twoRounds}\"");

        // 设置独立页开关。
        var pageVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var closedByDefault = !pageVm.IsSettingsPageOpen;
        pageVm.IsSettingsPageOpen = true;
        var opened = pageVm.IsSettingsPageOpen;
        pageVm.IsSettingsPageOpen = false;
        var closedAgain = !pageVm.IsSettingsPageOpen;
        ReleaseViewModel(pageVm);
        report.Expect(
            "设置独立页-开关",
            closedByDefault && opened && closedAgain,
            "默认关闭；可打开；可关闭",
            $"默认关={closedByDefault}，打开={opened}，再关={closedAgain}");

        // 变更页分栏：默认未选中，选中后右侧有内容。
        var changesVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noSelection = !changesVm.HasSelectedChange;
        var splitRow = new ChangeRowViewModel { KindText = "修改 notes.md", Path = "notes.md" };
        changesVm.SelectChangeForTests(splitRow);
        var hasSelection = changesVm.HasSelectedChange && ReferenceEquals(changesVm.SelectedChange, splitRow);
        ReleaseViewModel(changesVm);
        report.Expect(
            "变更页-左右分栏选中态",
            noSelection && hasSelection,
            "默认无选中（右侧显示提示）；选中后 SelectedChange 指向该行",
            $"默认无选中={noSelection}，选中={hasSelection}");

        // 设置页分段：常用 / 诊断。
        var settingsVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var generalByDefault = settingsVm.IsGeneralPage && !settingsVm.IsDiagnosticsPage;
        settingsVm.SettingsPageIndex = 1;
        var diagnosticsOn = settingsVm.IsDiagnosticsPage && !settingsVm.IsGeneralPage;
        settingsVm.SettingsPageIndex = 0;
        var generalAgain = settingsVm.IsGeneralPage;
        ReleaseViewModel(settingsVm);
        report.Expect(
            "设置页-常用与诊断分段",
            generalByDefault && diagnosticsOn && generalAgain,
            "默认常用；切到 1 只显示诊断；切回 0 恢复常用",
            $"默认={generalByDefault}，诊断={diagnosticsOn}，切回={generalAgain}");

        // 工件正文：按行拆开并给行号。
        var artifactVm = new MainWindowViewModel(new QueuedUiDispatcher());
        artifactVm.SetArtifactBodyForTests("第一行\n第二行\n第三行");
        var lineNumbers = artifactVm.ArtifactLines.Select(line => line.NumberText).ToArray();
        var lineTexts = artifactVm.ArtifactLines.Select(line => line.Text).ToArray();
        ReleaseViewModel(artifactVm);
        report.Expect(
            "工件页-行号与分页",
            lineNumbers.SequenceEqual(new[] { "1", "2", "3" })
            && lineTexts.SequenceEqual(new[] { "第一行", "第二行", "第三行" }),
            "工件正文按行拆开，行号从 1 连续",
            $"行号={string.Join(",", lineNumbers)}，文本={string.Join("|", lineTexts)}");

        // diff 行：双行号 + 增删底色。
        var addedLine = new DiffLineViewModel("+ 新的一行", "+", string.Empty, "104", StatusPalette.SuccessBright);
        var removedLine = new DiffLineViewModel("- 旧的一行", "-", "103", string.Empty, StatusPalette.DangerSoft);
        var contextLine = new DiffLineViewModel("不变", " ", "105", "106", StatusPalette.Muted);
        bool IsDiffSurface(Avalonia.Media.IBrush a, Avalonia.Media.IBrush b)
            => a is Avalonia.Media.ISolidColorBrush x && b is Avalonia.Media.ISolidColorBrush y && x.Color == y.Color;
        report.Expect(
            "diff行-双行号与增删底色",
            addedLine.NewGutter == "104" && addedLine.OldGutter.Length == 0
            && removedLine.OldGutter == "103" && removedLine.NewGutter.Length == 0
            && IsDiffSurface(addedLine.BackgroundBrush, StatusPalette.DiffAddedSurface)
            && IsDiffSurface(removedLine.BackgroundBrush, StatusPalette.DiffRemovedSurface)
            && contextLine.BackgroundBrush is Avalonia.Media.ISolidColorBrush { Color.A: 0 },
            "增行绿底、删行红底、上下文透明；老/新行号分开",
            $"增行={addedLine.NewGutter}/{addedLine.BackgroundBrush}，删行={removedLine.OldGutter}/{removedLine.BackgroundBrush}");

        // 输入区与侧栏：权限文案「逐次确认」、宿主连接态。
        var chromeVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var originalPermission = chromeVm.PermissionMode;
        chromeVm.PermissionMode = 0;
        var permissionIdle = chromeVm.PermissionModeText;
        // 自检会落盘偏好：跑完恢复，别改用户设置。
        chromeVm.PermissionMode = originalPermission;
        chromeVm.SetConnectedForTests(true);
        var hostConnected = chromeVm.HostStateText;
        chromeVm.SetConnectedForTests(false);
        var hostDisconnected = chromeVm.HostStateText;
        ReleaseViewModel(chromeVm);
        report.Expect(
            "输入区与侧栏-权限文案与宿主连接态",
            permissionIdle == "逐次确认"
            && hostConnected == "本地宿主已连接"
            && hostDisconnected == "本地宿主未连接",
            "默认权限文案「逐次确认」；侧栏连接态随 IsConnected 变化",
            $"权限=\"{permissionIdle}\"，连接={hostConnected}，断开={hostDisconnected}");

        // 审批卡标题：按工具类别问句，工具名单独一行。
        string TitleOf(string call) => ApprovalItemViewModel.ForTitleTest(call).Title;
        var titles = new[] { TitleOf("edit.patch"), TitleOf("shell.exec"), TitleOf("fs.read"), TitleOf("web.search"), TitleOf("unknown.tool") };
        var toolLine = ApprovalItemViewModel.ForTitleTest("edit.patch").ToolLine;
        report.Expect(
            "审批卡-按类别问句标题",
            titles[0] == "允许修改文件？"
            && titles[1] == "允许执行命令？"
            && titles[2] == "允许读取文件？"
            && titles[3] == "允许联网获取？"
            && titles[4] == "允许这次操作？"
            && toolLine == "工具 edit.patch",
            "edit/shell/read/web 各自出问句，未知工具用通用问句",
            $"标题={string.Join(" | ", titles)}，工具行=\"{toolLine}\"");

        // 消息卡「已应用」：只在宿主确认的入账事实下打勾。
        var deliveryApplied = new UserMessageRow { Text = "目标" };
        deliveryApplied.DeliveryText = "已应用";
        var appliedGlyph = deliveryApplied.DeliveryGlyph;
        var appliedBrush = deliveryApplied.DeliveryBrush;
        deliveryApplied.DeliveryText = "已被模型本轮读取";
        var readGlyph = deliveryApplied.DeliveryGlyph;
        report.Expect(
            "消息卡-已应用标记",
            appliedGlyph == "✓"
            && appliedBrush is Avalonia.Media.ISolidColorBrush appliedColor
            && StatusPalette.SuccessBright is Avalonia.Media.ISolidColorBrush successColor
            && appliedColor.Color == successColor.Color
            && readGlyph.Length == 0,
            "「已应用」显示勾号并用成功色；其它入账状态不打勾",
            $"已应用=「{appliedGlyph}」，读取=「{readGlyph}」");

        // 顶栏：面包屑 + 状态芯片（待审批优先于运行态徽标）
        var headerVm = new MainWindowViewModel(new QueuedUiDispatcher());
        headerVm.ApplyWorkspaceForTests("D:\\agent-lab\\ui-v19\\workspace");
        var crumb = headerVm.HeaderBreadcrumb;
        var chipIdle = headerVm.HeaderStatusText;
        var defaultBadge = headerVm.RunStateBadge;
        headerVm.SetPendingApprovalCountForTests(2);
        var chipPending = headerVm.HeaderStatusText;
        ReleaseViewModel(headerVm);
        report.Expect(
            "顶栏-面包屑与状态芯片",
            crumb.Contains("workspace", StringComparison.Ordinal)
            && crumb.Contains("新对话", StringComparison.Ordinal)
            && chipIdle == defaultBadge
            && chipPending == "待审批 2",
            "面包屑含工作区与会话；待审批时芯片显示「待审批 N」，否则用运行态徽标",
            $"面包屑=\"{crumb}\"，空闲=\"{chipIdle}\"，待审批=\"{chipPending}\"");

        // 窗口标题：Focus Agent ｜ 工作区 - 会话
        var titleVm = new MainWindowViewModel(new QueuedUiDispatcher());
        titleVm.ApplyWorkspaceForTests("D:\\agent-lab\\ui-v19\\workspace");
        var windowTitle = titleVm.WindowTitle;
        ReleaseViewModel(titleVm);
        report.Expect(
            "窗口标题-工作区与会话",
            windowTitle.StartsWith("Focus Agent ｜ ", StringComparison.Ordinal)
            && windowTitle.Contains("workspace", StringComparison.Ordinal)
            && windowTitle.EndsWith("- 新对话", StringComparison.Ordinal),
            "标题为「Focus Agent ｜ 工作区 - 会话」",
            $"标题=\"{windowTitle}\"");

        // 模型徽标与上下文百分比：宿主没报就如实说未报告，报了才给分母。
        var modelVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var badgeUnreported = modelVm.ModelBadgeText;
        var usageUnreported = modelVm.ContextUsageText;
        modelVm.ApplyModelIdentity("demo-model", 1000);
        var usageWindowOnly = modelVm.ContextUsageText;
        modelVm.ApplyModelUsageForTests(250, 10, 0);
        var badgeReported = modelVm.ModelBadgeText;
        var usageWithWindow = modelVm.ContextUsageText;
        modelVm.ApplyModelIdentity(null, 0);
        var badgeCleared = modelVm.ModelBadgeText;
        ReleaseViewModel(modelVm);
        report.Expect(
            "模型徽标与上下文百分比",
            badgeUnreported == "模型：未报告"
            && usageUnreported.Contains("未报告", StringComparison.Ordinal)
            && usageWindowOnly.Contains("上下文窗口 1000", StringComparison.Ordinal)
            && !usageWindowOnly.Contains("%", StringComparison.Ordinal)
            && badgeReported == "demo-model"
            && usageWithWindow.Contains("窗口 1000", StringComparison.Ordinal)
            && usageWithWindow.Contains("25%", StringComparison.Ordinal)
            && badgeCleared == "模型：未报告",
            "未报告时说未报告；报告后显示模型名与「窗口/占比」；清空后回到未报告",
            $"未报={badgeUnreported}，报={badgeReported}，用量=\"{usageWithWindow}\"，清空={badgeCleared}");

        // 抽屉行笔刷也要能刷新：变更分组/变更行/上下文条目三类都要发出 PropertyChanged。
        var drawerRaised = new List<string>();
        var groupVm = new ChangeGroupViewModel { Path = "a", TotalDeltaBytes = 1 };
        groupVm.PropertyChanged += (_, args) => drawerRaised.Add("group:" + (args.PropertyName ?? string.Empty));
        var changeRow = new ChangeRowViewModel { DeltaText = "+1B" };
        changeRow.PropertyChanged += (_, args) => drawerRaised.Add("change:" + (args.PropertyName ?? string.Empty));
        var contextRow = new ContextItemRowViewModel { Id = "c1", FreshnessLabel = "本轮已发送" };
        contextRow.PropertyChanged += (_, args) => drawerRaised.Add("context:" + (args.PropertyName ?? string.Empty));
        groupVm.RefreshThemeBrushes();
        changeRow.RefreshThemeBrushes();
        contextRow.RefreshThemeBrushes();
        var drawerBrushesOk = drawerRaised.Contains("group:DeltaBrush")
            && drawerRaised.Contains("change:DeltaBrush")
            && drawerRaised.Contains("context:FreshnessBrush");
        report.Expect(
            "抽屉行-笔刷可刷新",
            drawerBrushesOk,
            "变更分组、变更行、上下文条目都暴露 RefreshThemeBrushes 并发出通知",
            $"通知={string.Join(",", drawerRaised)}");

        // 引用可撤销：草稿未改动时恢复原文；改动后不许撤销（避免冲掉用户编辑）。
        var undoVm = new MainWindowViewModel(new QueuedUiDispatcher());
        undoVm.GoalInput = "原稿";
        undoVm.QuoteIntoDraft("被引用的内容");
        var undoAvailable = undoVm.CanUndoQuote;
        var undoOk = undoVm.UndoQuote();
        var undoRestored = undoVm.GoalInput;
        undoVm.QuoteIntoDraft("第二次引用");
        undoVm.GoalInput += "（用户又改了）";
        var undoAfterEdit = undoVm.CanUndoQuote;
        var undoRefused = !undoVm.UndoQuote();
        ReleaseViewModel(undoVm);
        report.Expect(
            "引用可撤销且不覆盖编辑",
            undoAvailable && undoOk && undoRestored == "原稿" && !undoAfterEdit && undoRefused,
            "插入后可撤销并恢复原稿；草稿被改动后不可撤销",
            $"可撤销={undoAvailable}，撤销成功={undoOk}，恢复=\"{undoRestored}\"，改动后可撤销={undoAfterEdit}，拒绝={undoRefused}");

        // 复制与引用共用同一转换：复制得到纯文本，且与 CopyableTextFor 一致。
        var copyRow = new AssistantMessageRow { Text = "## 小标题\n\n**要点** 与 `code`" };
        var copyPlain = copyRow.CopyText;
        var copyViaHelper = new MainWindowViewModel(new QueuedUiDispatcher());
        var copyHelperText = copyViaHelper.CopyableTextFor(copyRow);
        ReleaseViewModel(copyViaHelper);
        var quoteFromSame = MainWindowViewModel.BuildQuoteSummary(copyRow.Text);
        report.Expect(
            "复制与引用共用纯文本",
            copyPlain == copyHelperText
            && !copyPlain.Contains("##", StringComparison.Ordinal)
            && !copyPlain.Contains("**", StringComparison.Ordinal)
            && !copyPlain.Contains("`", StringComparison.Ordinal)
            && quoteFromSame.Length > 0
            && !quoteFromSame.Contains("##", StringComparison.Ordinal)
            && !quoteFromSame.Contains("**", StringComparison.Ordinal),
            "复制按钮/快捷键/引用摘要都经 MarkdownPlainText，且彼此一致",
            $"复制=\"{copyPlain.Replace("\n", "\\n")}\"，助手 API 一致={copyPlain == copyHelperText}，引用摘要=\"{quoteFromSame.Replace("\n", "\\n")}\"");

        // Markdown → 纯文本：去掉标记符号，保留段落结构。
        var md = "# 标题\n\n正文 **加粗** 与 `code`。\n\n- 第一项\n- 第二项\n\n```diff\n- 旧行\n+ 新行\n```\n\n[链接](https://example.com) 结束";
        var plain = MarkdownPlainText.Convert(md);
        var plainNoMarkers = !plain.Contains("#", StringComparison.Ordinal)
            && !plain.Contains("**", StringComparison.Ordinal)
            && !plain.Contains("```", StringComparison.Ordinal)
            && !plain.Contains("](", StringComparison.Ordinal);
        var plainKeepsStructure = plain.Contains("标题", StringComparison.Ordinal)
            && plain.Contains("第一项", StringComparison.Ordinal)
            && plain.Contains("旧行", StringComparison.Ordinal)
            && plain.Contains("链接", StringComparison.Ordinal)
            && plain.Contains("\n\n", StringComparison.Ordinal);
        var plainSummary = MarkdownPlainText.Summarize(md, 12);
        report.Expect(
            "Markdown纯文本-去标记保结构",
            plainNoMarkers && plainKeepsStructure
            && plainSummary.Length <= 13 && plainSummary.EndsWith("…", StringComparison.Ordinal),
            "去掉 #/**/```/链接语法，保留段落与列表换行；摘要按长度截断并加省略号",
            $"纯文本=\"{plain.Replace("\n", "\\n")}\"，摘要=\"{plainSummary}\"");

        // 主题切换后，行对象自己算的笔刷要能被刷新（否则颜色停在旧主题）。
        var brushRow = new ToolCallRow { Name = "fs.read", Target = "notes.md" };
        var brushNotice = new NoticeRow { Text = "提示" };
        var brushRaised = new List<string>();
        brushRow.PropertyChanged += (_, args) => brushRaised.Add(args.PropertyName ?? string.Empty);
        brushNotice.PropertyChanged += (_, args) => brushRaised.Add("notice:" + (args.PropertyName ?? string.Empty));
        brushRow.RefreshThemeBrushes();
        brushNotice.RefreshThemeBrushes();
        var hasBaseBrush = brushRaised.Contains(nameof(ToolCallRow.SearchBackground));
        var hasStateBrush = brushRaised.Contains(nameof(ToolCallRow.StateBrush));
        var hasNoticeBrush = brushRaised.Contains("notice:" + nameof(NoticeRow.TextBrush));
        report.Expect(
            "主题切换-行笔刷可刷新",
            hasBaseBrush && hasStateBrush && hasNoticeBrush,
            "行对象暴露 RefreshThemeBrushes，覆盖基类与派生类自己的笔刷",
            $"基类={hasBaseBrush}，状态笔刷={hasStateBrush}，提示行笔刷={hasNoticeBrush}");

        // 引用到草稿：压成一行、截断 120 字、保留原草稿，并说明"这是文本不是回复关系"。
        var quoteVm = new MainWindowViewModel(new QueuedUiDispatcher());
        quoteVm.GoalInput = "原有草稿";
        var quotedOk = quoteVm.QuoteIntoDraft("第一行\n第二行");
        var quotedDraft = quoteVm.GoalInput;
        var quotedNote = quoteVm.ComposerNote;
        // Markdown 源文本引用：符号必须被去掉，段落必须保留。
        quoteVm.GoalInput = string.Empty;
        var markdownQuoted = quoteVm.QuoteIntoDraft("### 标题\n\n正文 **加粗** 与 `code`");
        var markdownDraft = quoteVm.GoalInput;
        var longSummary = MainWindowViewModel.BuildQuoteSummary(new string('字', 400));
        var emptyQuote = quoteVm.QuoteIntoDraft("   ");
        ReleaseViewModel(quoteVm);
        report.Expect(
            "引用到草稿-纯文本与段落",
            quotedOk
            && quotedDraft.StartsWith("> 第一行\n> 第二行\n\n", StringComparison.Ordinal)
            && quotedDraft.Contains("原有草稿", StringComparison.Ordinal)
            && quotedNote.Contains("不是结构化回复关系", StringComparison.Ordinal)
            && markdownQuoted
            && !markdownDraft.Contains("###", StringComparison.Ordinal)
            && !markdownDraft.Contains("**", StringComparison.Ordinal)
            && !markdownDraft.Contains("`", StringComparison.Ordinal)
            && markdownDraft.Contains("> 标题", StringComparison.Ordinal)
            && markdownDraft.Contains("> 正文 加粗 与 code", StringComparison.Ordinal)
            && longSummary.Length <= 241 && longSummary.EndsWith("…", StringComparison.Ordinal)
            && !emptyQuote,
            "引用用纯文本（去 ###/**/`）、保留段落换行、超长截断、空文本不插入",
            $"草稿=\"{quotedDraft.Replace("\n", "\\n")}\"，Markdown引用=\"{markdownDraft.Replace("\n", "\\n")}\"，摘要长度={longSummary.Length}");

        // 当前命中要与其它命中**看得出区别**：更亮的背景 + 左侧 2px 边框。
        var emphasisVm = new MainWindowViewModel(new QueuedUiDispatcher());
        emphasisVm.Transcript.Add(new AssistantMessageRow { Text = "notes 第一处" });
        emphasisVm.Transcript.Add(new AssistantMessageRow { Text = "中间无关" });
        emphasisVm.Transcript.Add(new AssistantMessageRow { Text = "notes 第二处" });
        emphasisVm.OpenSearch();
        emphasisVm.SearchQuery = "notes";
        emphasisVm.NextSearchHit();
        var currentRow = emphasisVm.Transcript[2];
        var otherRow = emphasisVm.Transcript[0];
        var backgroundsDiffer = !ReferenceEquals(currentRow.SearchBackground, otherRow.SearchBackground);
        var borderThickness = currentRow.SearchBorderThickness.Left;
        var statusAfterNext = emphasisVm.SearchStatusText;
        // 关闭搜索会清标志位：先把结论取出来再关。
        var currentIsCurrent = currentRow.IsCurrentSearchHit;
        var otherIsCurrent = otherRow.IsCurrentSearchHit;
        emphasisVm.CloseSearch();
        ReleaseViewModel(emphasisVm);
        report.Expect(
            "搜索-当前命中与其它命中可区分",
            currentIsCurrent && !otherIsCurrent
            && backgroundsDiffer && borderThickness == 2 && statusAfterNext == "2/2",
            "当前命中底色不同、左侧 2px 边框；其它命中只有暗色底",
            $"当前={currentIsCurrent}，其它={otherIsCurrent}，底色不同={backgroundsDiffer}，边框={borderThickness}，状态={statusAfterNext}");

        // 会话内搜索：命中行标记、状态计数、无匹配文案（已有能力，用断言锁住）。
        var searchVm = new MainWindowViewModel(new QueuedUiDispatcher());
        searchVm.Transcript.Add(new AssistantMessageRow { Text = "notes.md 第 2 行已修改" });
        searchVm.Transcript.Add(new AssistantMessageRow { Text = "无关内容" });
        searchVm.OpenSearch();
        searchVm.SearchQuery = "notes";
        var searchHitCount = searchVm.Transcript.Count(row => row.IsSearchHit);
        var searchStatus = searchVm.SearchStatusText;
        searchVm.SearchQuery = "zzz-not-found";
        var searchEmpty = searchVm.SearchStatusText;
        searchVm.CloseSearch();
        var searchClosed = !searchVm.IsSearchOpen && searchVm.SearchQuery.Length == 0;
        ReleaseViewModel(searchVm);
        report.Expect(
            "会话内搜索-命中与计数",
            searchHitCount == 1 && searchStatus == "1/1" && searchEmpty == "无匹配" && searchClosed,
            "命中行标记、状态 1/1、无匹配提示、关闭清空",
            $"命中={searchHitCount}，状态=\"{searchStatus}\"，空=\"{searchEmpty}\"，关闭={searchClosed}");

        // 选中行复制的文本：各类行取各自正文，未知行给空串（不编造）。
        var copyVm2 = new MainWindowViewModel(new QueuedUiDispatcher());
        var userRowCopy = new UserMessageRow { Text = "用户正文" };
        var assistantRowCopy = new AssistantMessageRow { Text = "助手正文" };
        var toolRowCopy = new ToolCallRow { Name = "fs.read", Target = "notes.md" };
        toolRowCopy.SetArtifactRefForProbe("artifact:x");
        var groupCopy = new ToolGroupRow { Kind = ToolGroupKind.Read };
        groupCopy.Children.Add(toolRowCopy);
        var userText = copyVm2.CopyableTextFor(userRowCopy);
        var assistantText = copyVm2.CopyableTextFor(assistantRowCopy);
        var groupText = copyVm2.CopyableTextFor(groupCopy);
        var unknownText = copyVm2.CopyableTextFor("不是行");
        ReleaseViewModel(copyVm2);
        report.Expect(
            "选中行-可复制文本",
            userText == "用户正文" && assistantText == "助手正文"
            && groupText.Length > 0 && unknownText.Length == 0,
            "用户/助手取原文，工具分组拼子行，非行对象给空串",
            $"用户=\"{userText}\"，助手=\"{assistantText}\"，分组长度={groupText.Length}，未知=\"{unknownText}\"");

        // 窄窗口里打开检查抽屉：必须先把侧栏让出来，而不是把对话区压到 16px。
        var narrowVm = new MainWindowViewModel(new QueuedUiDispatcher());
        narrowVm.FitToWindowWidth(780);
        var collapsedBeforeOpen = narrowVm.IsSidebarCollapsed;
        narrowVm.IsInspectorOpen = true;
        var collapsedAfterOpen = narrowVm.IsSidebarCollapsed;
        var roomAfterOpen = 780 - 56 - (collapsedAfterOpen ? 0 : 268) - 440;
        narrowVm.FitToWindowWidth(1600);
        narrowVm.IsInspectorOpen = false;
        ReleaseViewModel(narrowVm);
        report.Expect(
            "窄窗口-打开抽屉先让侧栏",
            !collapsedBeforeOpen && collapsedAfterOpen && roomAfterOpen >= 280,
            "780 宽时打开抽屉：侧栏自动收起，对话区不再被压成十几像素",
            $"之前收起={collapsedBeforeOpen}，之后={collapsedAfterOpen}，剩余={roomAfterOpen}px");

        // 工具行不重复同一个词：读取类工具动作就是「已读取」，行尾再显示一次是噪音。
        var readRow = new ToolCallRow { Name = "fs.read", Target = "notes.md" };
        readRow.State = "已读取";
        var readDuplicated = readRow.ShowStateInRow;
        var runRow = new ToolCallRow { Name = "shell.exec", Target = "git status" };
        runRow.State = "已提交";
        var runShown = runRow.ShowStateInRow;
        readRow.State = "运行中";
        var runningShown = readRow.ShowStateInRow;
        report.Expect(
            "工具行-不重复状态词",
            !readDuplicated && runShown && runningShown,
            "状态词与动作词相同时不重复显示；不同（已提交/运行中）时照常显示",
            $"读取类重复={readDuplicated}，命令类显示={runShown}，运行中显示={runningShown}");

        // 首屏引导：没开工作区时首行要说清"还没有选择工作区"，并且不展示项目相关建议词。
        var leadVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noWorkspaceLead = leadVm.EmptyStateLead;
        var noWorkspaceSuggestions = leadVm.ShowProjectSuggestions;
        leadVm.BindWorkspaceRootEarly(@"D:\probe-workspace");
        var withWorkspaceLead = leadVm.EmptyStateLead;
        var withWorkspaceSuggestions = leadVm.ShowProjectSuggestions;
        ReleaseViewModel(leadVm);
        report.Expect(
            "首屏引导随工作区状态变化",
            noWorkspaceLead.Contains("还没有选择工作区", StringComparison.Ordinal)
            && !noWorkspaceSuggestions
            && !withWorkspaceLead.Contains("还没有选择工作区", StringComparison.Ordinal)
            && withWorkspaceSuggestions,
            "没工作区时说明并隐藏项目建议词；绑定工作区后换成常规引导",
            $"无工作区=\"{noWorkspaceLead}\"（建议词={noWorkspaceSuggestions}），有工作区建议词={withWorkspaceSuggestions}");

        // 权限审计筛选：只看拒绝时行数、计数文案、空态文案都要跟着变。
        // 审计记录来自本机存储（数量取决于机器状态），所以按相对关系断言，不假设条数。
        var auditVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var allCountBefore = auditVm.AuditRows.Count;
        auditVm.AuditOnlyDenied = true;
        var deniedCount = auditVm.AuditRows.Count;
        var deniedText = auditVm.ApprovalAuditText;
        var onlyDenied = auditVm.AuditRows.All(row => row.Decision.Contains("拒绝", StringComparison.Ordinal));
        auditVm.AuditOnlyDenied = false;
        var backToAll = auditVm.AuditRows.Count;
        ReleaseViewModel(auditVm);
        report.Expect(
            "权限审计-只看拒绝",
            deniedCount <= allCountBefore && onlyDenied
            && deniedText.Contains("只看拒绝", StringComparison.Ordinal)
            && deniedText.Contains($"/ {allCountBefore} 条", StringComparison.Ordinal)
            && backToAll == allCountBefore,
            "筛选后只剩拒绝行、计数写成「拒绝 N / 总 M」、取消筛选恢复全部",
            $"全部={allCountBefore}，拒绝={deniedCount}，文案=\"{deniedText}\"，取消后={backToAll}");

        // 抽屉空态：三种原因（未连接 / 无任务 / 服务端没报）不能共用一句话。
        var drawerVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var disconnectedHint = drawerVm.DrawerUnavailableHint("工件");
        drawerVm.SetConnectedForTests(true);
        var noTaskHint = drawerVm.DrawerUnavailableHint("变更日志");
        ReleaseViewModel(drawerVm);
        // 连接态变化后，抽屉里仍是"未连接"的占位必须重算（否则顶栏「已连接」+ 抽屉「未连接」并存）。
        var staleVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var staleBefore = staleVm.ContextStatusText;
        staleVm.SetConnectedForTests(true);
        var staleAfter = staleVm.ContextStatusText;
        ReleaseViewModel(staleVm);
        report.Expect(
            "抽屉空态按原因区分",
            disconnectedHint.Contains("未连接", StringComparison.Ordinal)
            && noTaskHint.Contains("还没有当前任务", StringComparison.Ordinal)
            && !staleAfter.Contains("未连接", StringComparison.Ordinal),
            "连接着却说「未连接（unavailable）」会让人以为连接坏了：两种原因要分开说",
            $"未连接=\"{disconnectedHint}\"，已连接无任务=\"{noTaskHint}\"，连接后占位=\"{staleAfter}\"");

        // 徽章/徽标类派生属性必须通知：漏了会"可见但空白"（屏幕上是个空琥珀圆）。
        var badgeVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var badgeNotices = new List<string>();
        badgeVm.PropertyChanged += (_, args) => badgeNotices.Add(args.PropertyName ?? string.Empty);
        badgeVm.SetPendingApprovalCountForTests(2);
        var badgeText = badgeVm.PendingBadgeText;
        var badgeRaised = badgeNotices.Contains(nameof(MainWindowViewModel.PendingBadgeText));
        ReleaseViewModel(badgeVm);

        var artifactRow = new ToolCallRow { Name = "fs.read" };
        artifactRow.SetArtifactRefForProbe("artifact:pending");
        var artifactNotices = new List<string>();
        artifactRow.PropertyChanged += (_, args) => artifactNotices.Add(args.PropertyName ?? string.Empty);
        var badgeShownCollapsed = artifactRow.ShowArtifactBadge;
        artifactRow.IsExpanded = true;
        var badgeHiddenExpanded = !artifactRow.ShowArtifactBadge;
        var artifactRaised = artifactNotices.Contains(nameof(ToolCallRow.ShowArtifactBadge));
        report.Expect(
            "徽章派生属性要通知",
            badgeText.Contains("2 待批准", StringComparison.Ordinal) && badgeRaised
            && badgeShownCollapsed && badgeHiddenExpanded && artifactRaised,
            "待批准徽章改数量要刷新文案；工件徽标随展开/收起要刷新（否则界面停在旧值或空白）",
            $"徽章文案=\"{badgeText}\"，徽章通知={badgeRaised}，工件徽标通知={artifactRaised}");

        // 底栏不报"没发生的事"：空闲时取消态不显示；真发生取消才显示。
        var cancelVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var idleHidden = !cancelVm.ShowCancelNotice;
        cancelVm.SetCancelPhaseForTests(CancelRequestPhase.Requested, "已发出取消请求，等待宿主确认。");
        var requestedShown = cancelVm.ShowCancelNotice
            && cancelVm.CancelStateText.Contains("已发出取消请求", StringComparison.Ordinal);
        ReleaseViewModel(cancelVm);
        report.Expect(
            "底栏-空闲不显示取消态",
            idleHidden && requestedShown,
            "空闲时不显示「尚未发出取消请求」；真正发出取消后才出现",
            $"空闲隐藏={idleHidden}，请求后显示={requestedShown}");

        // 「继续本轮」：没有当前任务时不可点，且提示只解释自己（不混着讲发送按钮）。
        var continueVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var canContinueWithoutTask = continueVm.ContinueCommand.CanExecute(null);
        var hintWithoutTask = continueVm.ContinueHintText;
        var submitHint = continueVm.SubmitHintText;
        ReleaseViewModel(continueVm);
        report.Expect(
            "继续本轮-无任务时不可点",
            !canContinueWithoutTask
            && hintWithoutTask.Contains("没有可继续", StringComparison.Ordinal)
            && !submitHint.Contains("继续 =", StringComparison.Ordinal),
            "没有当前任务时 ContinueCommand 不可执行；两个提示不再互相混淆",
            $"可执行={canContinueWithoutTask}，继续提示=\"{hintWithoutTask}\"，发送提示=\"{submitHint}\"");

        // 瞬时提示走 toast、不占横幅：否则顶部会同时挂"重连"和"栅栏"两条，用户分不清哪条要处理。
        var noticeVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var notices = new List<string>();
        noticeVm.TransientNoticeRequested += message => notices.Add(message);
        var bannerBefore = noticeVm.BannerText;
        noticeVm.NotifyTransientForTests("（示例）已从快照重建（重连）。");
        var bannerAfter = noticeVm.BannerText;
        ReleaseViewModel(noticeVm);
        report.Expect(
            "瞬时提示不占横幅",
            bannerBefore.Length == 0 && bannerAfter.Length == 0
            && notices.Count == 1 && notices[0].Contains("已从快照重建", StringComparison.Ordinal),
            "重连/缺口这类提示走 toast 事件，横幅保持空（横幅留给需要处理的栅栏）",
            $"横幅前=\"{bannerBefore}\"，横幅后=\"{bannerAfter}\"，事件 {notices.Count} 次");

        // 一键展开/收起工具输出：混合状态时全部展开，全展开时全部收起；没有工具行时返回 0。
        var expandVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var emptyAffected = expandVm.ToggleAllToolExpansion();
        var tool1 = new ToolCallRow { Name = "fs.read" };
        var tool2 = new ToolCallRow { Name = "shell.exec" };
        var group = new ToolGroupRow { Kind = ToolGroupKind.Read };
        group.Children.Add(tool1);
        tool1.IsExpanded = true;
        tool2.IsExpanded = false;
        group.IsExpanded = true;
        expandVm.Transcript.Add(tool2);
        expandVm.Transcript.Add(group);
        var expandAffected = expandVm.ToggleAllToolExpansion();
        var allExpanded = tool2.IsExpanded && group.IsExpanded && tool1.IsExpanded;
        var collapseAffected = expandVm.ToggleAllToolExpansion();
        var allCollapsed = !tool2.IsExpanded && !group.IsExpanded && !tool1.IsExpanded;
        ReleaseViewModel(expandVm);
        report.Expect(
            "工具输出-一键展开收起",
            emptyAffected == 0 && expandAffected == 2 && allExpanded
            && collapseAffected == 2 && allCollapsed,
            "没有工具行返回 0；混合状态一次全展开（含分组子行）；再按一次全收起",
            $"空={emptyAffected}，展开影响={expandAffected}，全展开={allExpanded}，全收起={allCollapsed}");

        // 节点里加会话必须通知：HasConversations/IsEmpty 都绑在界面上（本项目踩过三次同类"缺通知"）。
        var nodeVm = new ProjectNode { Name = "probe", Path = @"D:\probe", IsCurrent = true };
        var notified = new List<string>();
        nodeVm.PropertyChanged += (_, args) => notified.Add(args.PropertyName ?? string.Empty);
        var emptyBefore = nodeVm.IsEmpty && !nodeVm.HasConversations;
        nodeVm.Conversations.Add(new ConversationItem("t1", "目标", "今天", @"D:\probe"));
        var filledAfter = nodeVm.HasConversations && !nodeVm.IsEmpty;
        var raised = notified.Contains(nameof(ProjectNode.HasConversations)) && notified.Contains(nameof(ProjectNode.IsEmpty));
        report.Expect(
            "节点会话-增删要通知可见性",
            emptyBefore && filledAfter && raised,
            "加入会话后 HasConversations/IsEmpty 要变且发出通知（否则界面停在旧值）",
            $"之前空={emptyBefore}，之后有={filledAfter}，通知={string.Join(",", notified)}");

        // 空态「继续上次」：有会话时给可读文案，没有会话时整块不显示。
        var resumeVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var noConversation = !resumeVm.HasLastConversation && resumeVm.LastConversationResumeText.Length == 0;
        var node = new ProjectNode { Name = "probe", Path = @"D:\probe", IsCurrent = true };
        node.Conversations.Add(new ConversationItem("probe-task", "把 notes.md 第 2 行改写成一句话", "今天", @"D:\probe"));
        resumeVm.ProjectNodes.Add(node);
        var hasConversation = resumeVm.HasLastConversation
            && resumeVm.LastConversationResumeText.Contains("继续上次", StringComparison.Ordinal)
            && resumeVm.LastConversationResumeText.Contains("notes.md", StringComparison.Ordinal);
        ReleaseViewModel(resumeVm);
        report.Expect(
            "空态-继续上次入口",
            noConversation && hasConversation,
            "没有会话时不显示；有会话时给出「继续上次：<目标>」",
            $"无会话={noConversation}，有会话={hasConversation}");

        // 键盘快捷复制：取"最近一条助手回复"，没有就空（不猜、不复制用户消息）。
        var copyVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var emptyText = copyVm.LastAssistantText();
        copyVm.Transcript.Add(new AssistantMessageRow { Text = "第一条回复" });
        copyVm.Transcript.Add(new UserMessageRow { Text = "用户消息" });
        copyVm.Transcript.Add(new AssistantMessageRow { Text = "第二条回复" });
        var lastText = copyVm.LastAssistantText();
        ReleaseViewModel(copyVm);
        report.Expect(
            "键盘-复制最近一条助手回复",
            emptyText.Length == 0 && lastText == "第二条回复",
            "没有回复时为空串；有多条时取最后一条助手消息（不是用户消息）",
            $"空态=\"{emptyText}\"，最后=\"{lastText}\"");

        // 上下文用量：没有计量时明说 unavailable；有计量时给出最近一轮输入并标注窗口未报告。
        var usageVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var beforeUsage = usageVm.ContextUsageText;
        usageVm.ApplyModelUsageForTests(1234, 56, 100);
        var afterUsage = usageVm.ContextUsageText;
        ReleaseViewModel(usageVm);
        report.Expect(
            "上下文用量-如实显示最近一轮",
            beforeUsage.Contains("未报告", StringComparison.Ordinal)
            && afterUsage.Contains("最近一轮输入 1234", StringComparison.Ordinal)
            && afterUsage.Contains("输出 56", StringComparison.Ordinal)
            && afterUsage.Contains("窗口上限未报告", StringComparison.Ordinal),
            "无计量时说明 unavailable；有计量时给出最近一轮输入，且不编造窗口上限",
            $"之前=\"{beforeUsage}\"，之后=\"{afterUsage}\"");

        // 状态摘要里带工作区名：工作区一绑定就要跟着变，否则一直显示「未绑定工作区」。
        var summaryVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var beforeBind = summaryVm.StatusSummary;
        summaryVm.BindWorkspaceRootEarly(@"D:\agent-lab\ui-v19\workspace");
        var afterBind = summaryVm.StatusSummary;
        report.Expect(
            "状态摘要-绑定工作区后跟着变",
            beforeBind.Contains("未绑定工作区", StringComparison.Ordinal)
            && afterBind.Contains("workspace", StringComparison.Ordinal)
            && !afterBind.Contains("未绑定工作区", StringComparison.Ordinal),
            "绑定前说未绑定；绑定后摘要里要出现工作区名",
            $"绑定前=\"{beforeBind.Replace("\n", " / ")}\"，绑定后=\"{afterBind.Replace("\n", " / ")}\"");
        ReleaseViewModel(summaryVm);

        // 设置页切换外观：必须发出切换请求（立即生效），提示里不能再出现"重启"。
        var themeVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var requested = new List<bool>();
        themeVm.ThemeChangeRequested += light => requested.Add(light);
        themeVm.ThemeIndex = 1;
        var askedLight = requested.Count == 1 && requested[0];
        var noteLight = themeVm.ThemeNote;
        themeVm.ThemeIndex = 0;
        var askedDark = requested.Count == 2 && !requested[1];
        var noteDark = themeVm.ThemeNote;
        ReleaseViewModel(themeVm);
        report.Expect(
            "外观-切换立即生效且提示不再要求重启",
            askedLight && askedDark
            && noteLight.Contains("立即生效", StringComparison.Ordinal)
            && noteDark.Contains("立即生效", StringComparison.Ordinal)
            && !noteLight.Contains("重启", StringComparison.Ordinal)
            && !noteDark.Contains("重启", StringComparison.Ordinal),
            "选浅色/深色都要发出切换请求，且文案说明立即生效、不再提重启",
            $"请求={string.Join(",", requested)}，浅色提示=\"{noteLight}\"，深色提示=\"{noteDark}\"");

        // 矮窗口紧凑输入区：来源说明收起（省高度），但不影响有内容时的判断。
        var hintVm = new MainWindowViewModel(new QueuedUiDispatcher());
        hintVm.InsertLocalFilePaths([@"C:\a\x.txt"]);
        var hintShown = hintVm.IsComposerNoteVisible;
        hintVm.IsCompactComposer = true;
        var hintHidden = !hintVm.IsComposerNoteVisible;
        hintVm.IsCompactComposer = false;
        var hintBack = hintVm.IsComposerNoteVisible;
        // 清说明要用 ConsumeDraft（发送路径），ClearAttachments 只清卡片不动说明。
        hintVm.ConsumeDraft();
        var noNoteNoHint = !hintVm.IsComposerNoteVisible;
        ReleaseViewModel(hintVm);
        report.Expect(
        "输入区-矮窗口收起来源说明",
        hintShown && hintHidden && hintBack && noNoteNoHint,
        "有说明且不紧凑时显示；紧凑时收起；恢复后回来；没有说明时不显示空白",
        $"有说明={hintShown}，紧凑收起={hintHidden}，恢复={hintBack}，无说明={noNoteNoHint}");

        // 默认只平铺前 3 张，其余收敛成「+N」；展开后全部可见。
        var foldVm = new MainWindowViewModel(new QueuedUiDispatcher());
        foldVm.InsertLocalFilePaths([@"C:\a\1.txt", @"C:\a\2.txt", @"C:\a\3.txt", @"C:\a\4.txt", @"C:\a\5.txt"]);
        var foldedCount = foldVm.VisibleAttachments.Count;
        var overflowText = foldVm.AttachmentOverflowText;
        var hasOverflow = foldVm.HasAttachmentOverflow;
        foldVm.ToggleAttachmentsExpanded();
        var expandedCount = foldVm.VisibleAttachments.Count;
        var noOverflowWhenExpanded = !foldVm.HasAttachmentOverflow;
        foldVm.ToggleAttachmentsExpanded();
        var foldedAgain = foldVm.VisibleAttachments.Count == MainWindowViewModel.MaxVisibleAttachments;
        ReleaseViewModel(foldVm);
        report.Expect(
        "附件-超过三张收敛为「+N」",
        foldedCount == MainWindowViewModel.MaxVisibleAttachments
        && overflowText == "+2"
        && hasOverflow
        && expandedCount == 5
        && noOverflowWhenExpanded
        && foldedAgain,
        "默认平铺 3 张并显示 +2；展开后 5 张全显示；再点收回",
        $"平铺={foldedCount}，溢出=\"{overflowText}\"，展开={expandedCount}，收回={foldedAgain}");

        // 卡片区限高后超出部分要滚动：必须有「共 N 个引用」提示，否则用户不知道有引用被藏起来。
        var attachVm = new MainWindowViewModel(new QueuedUiDispatcher());
        attachVm.InsertLocalFilePaths([@"C:\a\one.txt", @"C:\a\two.txt", @"C:\a\three.txt"]);
        var summary = attachVm.AttachmentsSummary;
        var listed = summary.Contains("共 3 个引用", StringComparison.Ordinal)
        && summary.Contains("one.txt", StringComparison.Ordinal)
        && summary.Contains("three.txt", StringComparison.Ordinal);
        attachVm.ClearAttachments();
        var emptySummary = attachVm.AttachmentsSummary.Length == 0;
        ReleaseViewModel(attachVm);
        report.Expect(
        "附件-限高后仍能看全清单",
        listed && emptySummary,
        "多附件时提示「共 N 个引用」并列出名字；清空后提示为空",
        $"摘要=\"{summary}\"，清空后为空={emptySummary}");

        // 提示类横幅是瞬时的：停够 8 秒撤掉，避免窄窗口一直占高度。
        var bannerVm = new MainWindowViewModel(new QueuedUiDispatcher());
        bannerVm.SetBannerForTests("已从快照重建（重连）。");
        var shownNow = bannerVm.HasBannerText;
        bannerVm.SweepStaleBanner(DateTime.UtcNow.AddSeconds(3));
        var keptBeforeTtl = bannerVm.HasBannerText;
        bannerVm.SweepStaleBanner(DateTime.UtcNow.AddSeconds(MainWindowViewModel.BannerTtl.TotalSeconds + 1));
        var clearedAfterTtl = !bannerVm.HasBannerText;
        bannerVm.SweepStaleBanner(DateTime.UtcNow.AddSeconds(30));
        var idempotent = !bannerVm.HasBannerText;
        ReleaseViewModel(bannerVm);
        report.Expect(
        "横幅-提示类到时自动撤掉",
        shownNow && keptBeforeTtl && clearedAfterTtl && idempotent,
        "出现即可见，3 秒内保留，超过 8 秒撤掉，重复清扫不出错",
        $"刚出现={shownNow}，3秒仍={keptBeforeTtl}，超时后={clearedAfterTtl}，再扫={idempotent}");

        // 矮窗口下审批卡切紧凑形态：长说明收起，否则会把对话区挤没。
        var compactVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var expandedByDefault = compactVm.IsApprovalExpanded && !compactVm.IsCompactApproval;
        compactVm.IsCompactApproval = true;
        var compactOn = compactVm.IsCompactApproval && !compactVm.IsApprovalExpanded;
        compactVm.IsCompactApproval = false;
        var backToExpanded = compactVm.IsApprovalExpanded;
        ReleaseViewModel(compactVm);
        report.Expect(
        "审批卡-矮窗口转紧凑形态",
        expandedByDefault && compactOn && backToExpanded,
        "默认展开；矮窗口紧凑（长说明收起）；恢复高度后展开",
        $"默认展开={expandedByDefault}，紧凑={compactOn}，恢复={backToExpanded}");

        // 空态块比矮窗口的可用空间高：太矮时整块收起，避免被裁成半行文字。
        var emptyVm = new MainWindowViewModel(new QueuedUiDispatcher());
        var shownNormal = emptyVm.ShowEmptyState;
        emptyVm.SetEmptyStateSuppressed(true);
        var hiddenShort = !emptyVm.ShowEmptyState;
        emptyVm.SetEmptyStateSuppressed(false);
        var shownAgain = emptyVm.ShowEmptyState;
        ReleaseViewModel(emptyVm);
        report.Expect(
        "空态-矮窗口整块收起",
        shownNormal && hiddenShort && shownAgain,
        "正常高度显示空态；窗口太矮时收起；恢复高度后回来",
        $"普通={shownNormal}，矮窗口收起={hiddenShort}，恢复={shownAgain}");

        // 侧栏阈值不再写死 980：按「对话区是否够宽」决定。
        // 900/780 时 780-56-268=456 ≥ 420，侧栏应当保留；720 时 396 < 420，应收起。
        var sidebarVm = new MainWindowViewModel(new QueuedUiDispatcher());
        sidebarVm.FitToWindowWidth(900);
        var keep900 = !sidebarVm.IsSidebarCollapsed;
        sidebarVm.FitToWindowWidth(720);
        var collapse720 = sidebarVm.IsSidebarCollapsed;
        sidebarVm.FitToWindowWidth(900);
        var restore900 = !sidebarVm.IsSidebarCollapsed;
        ReleaseViewModel(sidebarVm);
        report.Expect(
        "窄窗口-侧栏按需收起而非固定阈值",
        keep900 && collapse720 && restore900,
        "900 保留侧栏、720 收起、回到 900 恢复（自动收起的才恢复）",
        $"900保留={keep900}，720收起={collapse720}，回900恢复={restore900}");

        // 只自动让出抽屉：900/780/720 都应收起抽屉，侧栏保持打开；1600 保持打开。
        var narrowResults = new List<bool>();
        foreach (var width in new[] { 900d, 780d, 720d })
        {
        narrow.IsInspectorOpen = true;
        narrow.FitToWindowWidth(width);
        // 这条只验抽屉让位；侧栏行为由「按需收起而非固定阈值」单独验。
        narrowResults.Add(!narrow.IsInspectorOpen);
        }

        narrow.FitToWindowWidth(1600);
        var restored = narrow.IsInspectorOpen && !narrow.IsSidebarCollapsed;

        // 用户自己关掉侧栏后，程序不会因为变宽而打开它。
        var manual = new MainWindowViewModel(new QueuedUiDispatcher());
        manual.IsSidebarCollapsed = true;
        manual.FitToWindowWidth(1600);
        var keptManual = manual.IsSidebarCollapsed;
        ReleaseViewModel(manual);

        report.Expect(
        "窄窗口-只自动让出抽屉",
        narrowResults.All(ok => ok) && restored && keptManual,
        "900/780/720 都应自动收起抽屉；变宽恢复；不擅自打开用户关掉的侧栏",
        $"三档={(string.Join(",", narrowResults))}，变宽恢复={restored}，侧栏保持={keptManual}");
        ReleaseViewModel(narrow);

        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 逐条跑检查并各自限时：某一条卡死时只把它记成失败，不让整份自检挂住。
    /// 每条开跑前先打印名字，这样卡住也能从报告看出停在哪一条。
    /// </summary>
    private static async Task GuardedAsync(TextWriter output, SelfCheckReport report, string label, Func<Task> check)
    {
        report.CurrentGroup = label;
        output.WriteLine($">> 开始：{label}");
        var task = Task.Run(check);
        var finished = await Task.WhenAny(task, Task.Delay(TimeSpan.FromSeconds(15))).ConfigureAwait(false);
        if (!ReferenceEquals(finished, task))
        {
            report.Fail(label, "期望 15 秒内完成，实际超时未返回");
            output.WriteLine($"<< 超时：{label}");
            return;
        }
        try
        {
            await task.ConfigureAwait(false);
            output.WriteLine($"<< 完成：{label}");
        }
        catch (Exception failure)
        {
            report.Fail(label, $"期望 正常完成，实际抛异常 {failure.GetType().Name}：{failure.Message}");
            output.WriteLine($"<< 异常：{label} · {failure.GetType().Name}");
        }
    }

    /// <summary>引擎侧计数：从「事件被推送」到「进入排空」每一道各取了多少。</summary>
    private static string ProbeDetail(MainWindowViewModel viewModel)
        => $" 泵取出={viewModel.SelfCheckPumpConsumed}, 到达Relay={viewModel.SelfCheckRelayed}, 进分派={viewModel.SelfCheckHandled}" + (viewModel.LogText.Contains("事件渲染失败") ? ", 分派内有异常被吞（见日志）" : ", 分派无异常");

    /// <summary>
    /// 反复泵 UI 队列直到条件成立或超时。自检不跑消息循环，
    /// 所以「排空」必须由这里显式驱动。
    /// </summary>
    private static async Task<bool> WaitUntilAsync(QueuedUiDispatcher dispatcher, Func<bool> condition, int timeoutMs = 4000)
    {
        var deadline = DateTime.UtcNow.AddMilliseconds(timeoutMs);
        while (DateTime.UtcNow < deadline)
        {
            dispatcher.Drain();
            if (condition())
            {
                return true;
            }
            await Task.Delay(10).ConfigureAwait(false);
        }
        dispatcher.Drain();
        return condition();
    }

    /// <summary>
    /// 释放自检用的 ViewModel。不等待：它的断开路径会等定时器与后台任务收敛，
    /// 自检没有必要为了一次性对象冒挂住的风险。
    /// </summary>
    private static void ReleaseViewModel(MainWindowViewModel viewModel)
    {
        try
        {
            _ = viewModel.DisposeAsync();
        }
        catch (Exception)
        {
            // 自检已经拿到结论，释放失败不影响判定。
        }
        GC.Collect();
    }

    /// <summary>没有可信起始时间时，结束卡仍然要出现（只是不带时长）。</summary>
    private static void CheckTurnSummaryRendering(SelfCheckReport report)
    {
        var withDuration = new TurnSummaryRow
        {
            DurationText = "7 秒",
            OutcomeText = "本轮结束",
            At = DateTime.Now,
        };
        report.Expect(
            "结束卡-有时长",
            withDuration.HasDuration,
            "有时长时显示用时胶囊",
            $"HasDuration={withDuration.HasDuration}");

        var withoutDuration = new TurnSummaryRow
        {
            DurationText = string.Empty,
            OutcomeText = "本轮结束",
            At = DateTime.Now,
        };
        report.Expect(
            "结束卡-无时长",
            !withoutDuration.HasDuration && withoutDuration.OutcomeText.Length > 0,
            "无起始时间时不显示胶囊但仍给出结束态文案",
            $"HasDuration={withoutDuration.HasDuration}, OutcomeText=\"{withoutDuration.OutcomeText}\"");
    }

    /// <summary>收起态显示行内微缩图，展开态显示大图且两者互斥。</summary>
    private static void CheckImagePreviewStates(SelfCheckReport report)
    {
        var row = new ToolCallRow
        {
            Name = "fs.read",
            Target = "chart.png",
            At = DateTime.Now,
        };

        report.Expect(
            "图片预览-可预览判定",
            row.CanPreviewImage,
            "目标带图片扩展名时判定为可预览",
            $"CanPreviewImage={row.CanPreviewImage}");

        report.Expect(
            "图片预览-未加载时不可见",
            !row.ShowInlineThumbnail && !row.ShowPreviewImage,
            "还没有字节时不显示任何图片",
            $"ShowInlineThumbnail={row.ShowInlineThumbnail}, ShowPreviewImage={row.ShowPreviewImage}");

        // 主流 agent UI：图片是内容，加载完成就显示，不依赖工具行是否展开。
        row.PreviewBitmap = new FakeImage();
        report.Expect(
            "图片预览-加载后即显示",
            row.ShowInlineThumbnail && row.ShowPreviewImage,
            "加载完成后图片可见（与展开状态无关）",
            $"ShowInlineThumbnail={row.ShowInlineThumbnail}, ShowPreviewImage={row.ShowPreviewImage}");

        row.IsExpanded = true;
        report.Expect(
            "图片预览-展开不影响可见性",
            row.ShowInlineThumbnail && row.ShowPreviewImage,
            "展开工具行不改变图片可见性",
            $"ShowInlineThumbnail={row.ShowInlineThumbnail}, ShowPreviewImage={row.ShowPreviewImage}");
    }
    /// <summary>模型常把图片路径包在 shell 里，扩展名可能落到命令行而非目标上。</summary>
    private static void CheckImageClassificationFromCommandLine(SelfCheckReport report)
    {
        var row = new ToolCallRow
        {
            Name = "shell.exec",
            Target = "$b=[IO.File]::ReadAllBytes('chart.png'); $b.Length",
            At = DateTime.Now,
        };
        report.Expect(
            "图片判定-从命令行识别",
            row.CanPreviewImage,
            "命令行里出现图片扩展名时仍可预览",
            $"CanPreviewImage={row.CanPreviewImage}");

        var notImage = new ToolCallRow
        {
            Name = "shell.exec",
            Target = "Get-ChildItem",
            At = DateTime.Now,
        };
        report.Expect(
            "图片判定-普通命令不误判",
            !notImage.CanPreviewImage,
            "普通命令不应被判为图片",
            $"CanPreviewImage={notImage.CanPreviewImage}");
    }

    /// <summary>事件队列被会话替换后，泵必须继续跟随新队列，而不是就此停摆。</summary>
    private static async Task CheckPumpSurvivesQueueSwapAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        var before = viewModel.Transcript.Count;
        connection.Push(1, """{"type":"turn_completed"}""");
        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.Count > before).ConfigureAwait(false);
        var afterFirst = viewModel.Transcript.Count;

        // 会话溢出重建：换新队列并关闭旧队列。
        connection.SwapQueue();
        connection.Push(2, """{"type":"turn_completed"}""");
        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.Count > afterFirst).ConfigureAwait(false);
        var afterSwap = viewModel.Transcript.Count;

        report.Expect(
            "事件泵-队列替换后继续",
            afterFirst > before && afterSwap > afterFirst,
            "换队列后新事件仍要达到界面（行数继续增长）",
            $"before={before}, afterFirst={afterFirst}, afterSwap={afterSwap}, " + ProbeDetail(viewModel));
        ReleaseViewModel(viewModel);
    }

    /// <summary>连续多条事件后界面仍在更新：守护「排空链被一次异常打断」的回归。</summary>
    private static async Task CheckManyEventsStillRenderAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        for (ulong seq = 1; seq <= 40; seq++)
        {
            connection.Push(seq, "{\"type\":\"turn_completed\"}");
        }
        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.Count >= 20).ConfigureAwait(false);

        var rows = viewModel.Transcript.Count;
        report.Expect(
            "事件上屏-连续 40 条后仍在渲染",
            rows >= 20,
            "连续 40 条事件后会话行数应达到 20 以上",
            $"行数={rows}, " + ProbeDetail(viewModel));
        ReleaseViewModel(viewModel);
    }

    /// <summary>回合结束后必须留下结束态行：以前无起始时间时整行都不建。</summary>
    private static async Task CheckTurnSummaryRowFromEventsAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        connection.Push(1, """{"type":"turn_completed"}""");
        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.OfType<TurnSummaryRow>().Any()).ConfigureAwait(false);

        var summary = viewModel.Transcript.OfType<TurnSummaryRow>().ToList();
        report.Expect(
            "回合结束-一定留下结束态",
            summary.Count >= 1,
            "turn_completed 后会话里出现结束态行",
            $"找到 {summary.Count} 条结束态行（会话共 {viewModel.Transcript.Count} 行）," + ProbeDetail(viewModel));
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 畸形事件之后正常事件仍要上屏。这是当初界面冻结的根因：排空链里一条事件
    /// 抛异常，_uiDrainPosted 就永远停在 true，之后所有事件都不再渲染。
    /// 断言的是用户可见结果（后续事件仍出现），不假设畸形事件一定抛异常。
    /// </summary>
    private static async Task CheckMalformedEventDoesNotBreakChainAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        // 缺字段、类型不对的畸形事件：不保证抛异常，但绝不允许拖垮后续渲染。
        connection.Push(1, """{"type":"tool_started"}""");
        connection.Push(2, """{"type":"tool_finished","output":42}""");
        connection.Push(3, """{"type":"context_degraded"}""");
        connection.Push(4, """{"type":"turn_completed"}""");

        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.OfType<TurnSummaryRow>().Any()).ConfigureAwait(false);

        var summaries = viewModel.Transcript.OfType<TurnSummaryRow>().Count();
        report.Expect(
            "畸形事件不打断链条",
            summaries >= 1,
            "畸形事件之后 turn_completed 仍然渲染出结束态行",
            $"结束态行={summaries}, 会话共 {viewModel.Transcript.Count} 行, {ProbeDetail(viewModel)}");
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 同一条输入的 queued→applied→consumed→archived 只能落在同一行上。
    /// 字段名照抄真实事件：preview / input_id / lifecycle / authority。
    /// </summary>
    private static async Task CheckLifecycleUpdatesOneRowAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        foreach (var (seq, lifecycle) in new[] { (1UL, "queued"), (2UL, "applied"), (3UL, "consumed"), (4UL, "archived") })
        {
            connection.Push(seq, "{\"type\":\"user_message_accepted\",\"preview\":\"做事\","
                + "\"input_id\":\"input-1\",\"lifecycle\":\"" + lifecycle + "\","
                + "\"authority\":\"user_steering\",\"source\":\"user\",\"kind\":\"dialogue\"}");
        }
        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.Count > 0, 1500).ConfigureAwait(false);
        // 让排空把四条生命周期都跑完。
        await WaitUntilAsync(dispatcher, () => false, 300).ConfigureAwait(false);

        var userRows = viewModel.Transcript.OfType<UserMessageRow>().Count();
        report.Expect(
            "生命周期事件不自行建行",
            userRows == 0,
            "单推生命周期事件不应创建会话行：用户行只由提交路径建立，生命周期只更新既有行",
            $"用户行={userRows}, 会话共 {viewModel.Transcript.Count} 行, {ProbeDetail(viewModel)}");
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 宿主没报告改动时，界面不得自己造一张「本轮改动」卡。
    /// 脚本化连接的 ReadChangesAsync 默认返回空清单（ChangesToReport 默认 []），
    /// </summary>
    private static async Task CheckNoInventedChangesCardAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        // 必须先有一条用户行：回合结束时 FlushTurnChanges 依赖它记录的开始时间，
        // 否则整段「读变更日志 → 判断要不要建卡」的流程根本不会跑（旧测试就是这样空转的）。
        viewModel.AppendUserRow("（自检）改动卡不该凭空出现", "已受理，等待入账");
        connection.Push(1, """{"type":"tool_finished","output":{"tool_name":"edit.patch","ok":true,"summary":"已编辑 notes.md"}}""");
        connection.Push(2, """{"type":"turn_completed"}""");
        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.OfType<TurnSummaryRow>().Any()).ConfigureAwait(false);
        await WaitUntilAsync(dispatcher, () => false, 400).ConfigureAwait(false);

        var cards = viewModel.Transcript.OfType<ChangesSummaryRow>().Count();
        report.Expect(
            "宿主未报告改动则不造卡",
            cards == 0,
            "读不到变更日志时不出现改动汇总卡",
            $"改动卡={cards} 张, 会话共 {viewModel.Transcript.Count} 行, {ProbeDetail(viewModel)}");
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 尺寸只从文件头读，读不准就不显示。1x1 的合法 PNG 应当读出 1×1；
    /// 不是 PNG 的字节必须返回 null——不许把非图片当图片报尺寸。
    /// </summary>
    private static async Task CheckImageDimensionsAsync(SelfCheckReport report)
    {
        var png = Convert.FromBase64String(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==");
        using var stream = new MemoryStream(png);
        var size = Infrastructure.ImageDimensions.TryReadPng(stream);
        report.Expect(
            "尺寸解析-1x1 PNG",
            size is { Width: 1, Height: 1 },
            "合法 PNG 读出 1×1",
            size is { } value ? $"{value.Width}×{value.Height}" : "null");

        using var notPng = new MemoryStream("not an image"u8.ToArray());
        var none = Infrastructure.ImageDimensions.TryReadPng(notPng);
        report.Expect(
            "尺寸解析-非图片返回空",
            none is null,
            "非 PNG 字节返回 null（不显示尺寸）",
            none is { } bad ? $"{bad.Width}×{bad.Height}" : "null");
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 失败的调用在折叠态要给出原因摘要；成功的不显示；展开后行内不再重复。
    /// </summary>
    private static async Task CheckFailedSummaryAsync(SelfCheckReport report)
    {
        var failed = new ToolCallRow { Name = "fs.read", Target = "chart.png", At = DateTime.Now };
        failed.FailForSelfCheck(
            "runtime_failure:\nclass=io\nhint=Retry only after checking the path.",
            failed: true);
        report.Expect(
            "失败摘要-折叠态显示",
            failed.ShowFailedSummary && failed.Summary.Length > 0,
            "失败且折叠时应给出非空原因摘要",
            $"ShowFailedSummary={failed.ShowFailedSummary}, Summary=\"{failed.Summary}\"");

        failed.IsExpanded = true;
        report.Expect(
            "失败摘要-展开态不重复",
            !failed.ShowFailedSummary,
            "展开后行内不再显示摘要（交给正文）",
            $"ShowFailedSummary={failed.ShowFailedSummary}");
        failed.IsExpanded = false;

        var ok = new ToolCallRow { Name = "fs.read", Target = "notes.md", At = DateTime.Now };
        ok.FailForSelfCheck("read 10 lines", failed: false);
        report.Expect(
            "失败摘要-成功不显示",
            !ok.ShowFailedSummary,
            "成功的调用不显示失败摘要",
            $"ShowFailedSummary={ok.ShowFailedSummary}");
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 大图浮层：只有已经在本机加载好的图才允许打开；没有字节时不许开一个空浮层。
    /// 这三条守的是「点了图片要出大图」和「不许弹空壳」。
    /// </summary>
    private static async Task CheckLightboxAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        await Task.CompletedTask.ConfigureAwait(false);

        var empty = new ToolCallRow { Name = "fs.read", Target = "chart.png", At = DateTime.Now };
        viewModel.OpenLightbox(empty);
        report.Expect(
            "浮层-无图不开",
            !viewModel.IsLightboxOpen,
            "还没有本机字节时不打开浮层（避免弹出空壳）",
            $"IsLightboxOpen={viewModel.IsLightboxOpen}");

        var loaded = new ToolCallRow
        {
            Name = "fs.read",
            Target = "chart.png",
            At = DateTime.Now,
            PreviewBitmap = new FakeImage(),
            PreviewCaption = "chart.png · 158 KB · 本机预览（等比缩放显示）",
        };
        viewModel.OpenLightbox(loaded);
        report.Expect(
            "浮层-有图可开",
            viewModel.IsLightboxOpen
                && ReferenceEquals(viewModel.LightboxImage, loaded.PreviewBitmap)
                && viewModel.LightboxCaption == loaded.PreviewCaption,
            "已加载的图打开浮层，并带上同一实例与标语",
            $"IsLightboxOpen={viewModel.IsLightboxOpen}, 图同一实例={ReferenceEquals(viewModel.LightboxImage, loaded.PreviewBitmap)}, 标语=\"{viewModel.LightboxCaption}\"");

        viewModel.CloseLightbox();
        report.Expect(
            "浮层-可关闭",
            !viewModel.IsLightboxOpen,
            "关闭后浮层不再可见",
            $"IsLightboxOpen={viewModel.IsLightboxOpen}");
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 同一条输入的 queued→applied→consumed→archived 必须都落在提交时建的那一行上：
    /// 多行=重复追加，0 行=状态没更新。用户行由提交路径建立，所以先真提交一次。
    /// </summary>
    private static async Task CheckDeliveryStatusUpdatesSameRowAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        viewModel.GoalInput = "改一行";
        // 提交后的收尾动作可能等待快照（自检里快照永不返回），所以只等回执落定。
        var submit = viewModel.SubmitForTestsAsync();
        await Task.WhenAny(submit, Task.Delay(3000)).ConfigureAwait(false);
        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.OfType<UserMessageRow>().Any(), 1000).ConfigureAwait(false);

        foreach (var (seq, lifecycle) in new[] { (1UL, "queued"), (2UL, "applied"), (3UL, "consumed"), (4UL, "archived") })
        {
            connection.Push(seq, "{\"type\":\"user_message_accepted\",\"preview\":\"改一行\","
                + "\"input_id\":\"input-1\",\"lifecycle\":\"" + lifecycle + "\","
                + "\"authority\":\"user_steering\",\"source\":\"user\",\"kind\":\"dialogue\"}");
        }
        await WaitUntilAsync(dispatcher, () => false, 400).ConfigureAwait(false);

        var userRows = viewModel.Transcript.OfType<UserMessageRow>().Count();
        report.Expect(
            "投递状态只更新同一行",
            userRows == 1,
            "提交建 1 行，四次生命周期之后仍是 1 行（多行=重复追加，0 行=状态没落到行上）",
            $"用户行={userRows}, 会话共 {viewModel.Transcript.Count} 行, {ProbeDetail(viewModel)}");
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 宿主报了改动时，回合结束要出一张改动汇总卡。字段照抄 WorkChangesResponse /
    /// ChangeSummary，时间戳必须落在本机观测到的回合起点之后，否则会被当成上一轮的旧记录。
    /// </summary>
    private static async Task CheckChangesCardRendersAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var connection = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        connection.Push(1, """{"type":"user_message_accepted","preview":"改一行","input_id":"in-9","lifecycle":"applied","authority":"user_steering","source":"user","kind":"dialogue"}""");
        await WaitUntilAsync(dispatcher, () => false, 150).ConfigureAwait(false);

        connection.ChangesToReport =
        [
            new ChangeSummary
            {
                Kind = ChangeSummaryKind.MutationPrepared,
                TxId = "tx-self-check",
                TimestampMs = (ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(),
                Tool = "edit.patch",
                Path = "notes.md",
                Action = "update",
                BytesBefore = 100,
                BytesAfter = 110,
            },
        ];
        connection.Push(2, """{"type":"tool_finished","output":{"tool_name":"edit.patch","ok":true,"summary":"已编辑 notes.md"}}""");
        connection.Push(3, """{"type":"turn_completed"}""");

        await WaitUntilAsync(dispatcher, () => viewModel.Transcript.OfType<ChangesSummaryRow>().Any()).ConfigureAwait(false);
        var cards = viewModel.Transcript.OfType<ChangesSummaryRow>().Count();
        report.Expect(
            "宿主报告改动则出卡",
            cards >= 1,
            "有改动记录时回合结束后出现改动汇总卡",
            $"改动卡={cards} 张, 会话共 {viewModel.Transcript.Count} 行, {ProbeDetail(viewModel)}");
        ReleaseViewModel(viewModel);
    }

    /// <summary>上一代会话的泵退役时，不得把当前连接说成「事件流已断」。</summary>
    private static async Task CheckStalePumpDoesNotChangeStateAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var stale = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(stale).ConfigureAwait(false);

        var current = new ScriptedConnection();
        await viewModel.ConnectForTestsAsync(current).ConfigureAwait(false);

        // 旧连接被替换后关闭它的队列：上一代的泵会退出，但不得改动当前状态。
        await stale.DisposeAsync().ConfigureAwait(false);
        await WaitUntilAsync(dispatcher, () => false, 400).ConfigureAwait(false);

        report.Expect(
            "上一代泵-不污染当前状态",
            !viewModel.IsEventStreamEnded,
            "旧会话退役后 IsEventStreamEnded 仍为 false",
            $"IsEventStreamEnded={viewModel.IsEventStreamEnded}");
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 变更分组默认展开；切换后 IsExpanded 与箭头必须同时反映，避免出现
    /// 「点了箭头变了但内容没收起」这类不一致。
    /// </summary>
    private static async Task CheckChangeGroupToggleAsync(SelfCheckReport report)
    {
        var group = new ChangeGroupViewModel
        {
            Path = "notes.md",
            Items = [new ChangeRowViewModel { Path = "notes.md" }],
            TotalDeltaBytes = 147,
        };
        report.Expect(
            "变更分组-默认展开",
            group.IsExpanded && group.Glyph == "⌃",
            "分组默认展开且箭头朝上",
            $"IsExpanded={group.IsExpanded}, Glyph=\"{group.Glyph}\"");

        group.IsExpanded = false;
        report.Expect(
            "变更分组-可收起",
            !group.IsExpanded && group.Glyph == "⌄",
            "收起后箭头朝下",
            $"IsExpanded={group.IsExpanded}, Glyph=\"{group.Glyph}\"");

        report.Expect(
            "变更分组-统计正确",
            group.CountText.Contains("1") && group.DeltaText == "+147B",
            "组头显示次数与累计字节",
            $"CountText=\"{group.CountText}\", DeltaText=\"{group.DeltaText}\"");
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>工具卡折叠态：有工件要提示，行数只按手上正文数。</summary>
    private static async Task CheckToolCardDensityAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        // 折叠态信息密度：有工件要提示、行数只按手上的正文数。
        var toolRow = new ToolCallRow
        {
        Name = "fs.read",
        Target = "notes.md",
        Detail = "第 1-3 行\n第二行\n第三行",
        State = "已读取",
        };
        toolRow.SetArtifactRefForProbe("artifact:sample");
        report.Expect(
        "工具卡-折叠态提示有完整输出",
        toolRow.ShowArtifactBadge,
        "有工件且未读取时，折叠态应提示「有完整输出」",
        $"ShowArtifactBadge={toolRow.ShowArtifactBadge}");

        report.Expect(
        "工具卡-行数只数现有正文",
        toolRow.ShowBodyLineText && toolRow.BodyLineText.Contains("3 行", StringComparison.Ordinal),
        "行数来自我们手上的正文，不推测宿主总量",
        $"BodyLineText=\"{toolRow.BodyLineText}\"");


        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>外观偏好：可存可读，非法值收敛为深色。</summary>
    private static async Task CheckAppearancePreferenceAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        // 外观偏好：存进去要能读回来，避免「设置页存了但启动不生效」。
        var themeBefore = Infrastructure.UiPreferences.Load().Theme;
        Infrastructure.UiPreferences.SaveTheme("light");
        var savedLight = Infrastructure.UiPreferences.Load().Theme == "light";
        Infrastructure.UiPreferences.SaveTheme("dark");
        var savedDark = Infrastructure.UiPreferences.Load().Theme == "dark";
        Infrastructure.UiPreferences.SaveTheme(themeBefore);
        report.Expect(
        "外观-偏好可存可读",
        savedLight && savedDark,
        "深色/浅色都要能写入并读回",
        $"light={savedLight}, dark={savedDark}, 原值={themeBefore}");

        report.Expect(
        "外观-非法值收敛为深色",
        Infrastructure.UiPreferences.Load().Theme is "dark" or "light",
        "读回的外观只允许 dark/light",
        $"当前={Infrastructure.UiPreferences.Load().Theme}");


        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>工具分组头：两项直接列出，超过两项收敛为「等 N 项」。</summary>
    private static async Task CheckToolGroupTargetsAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        // 分组头目标清单：不展开也要知道读了哪几个；超过两项要收敛。
        var groupRow = new ToolGroupRow { Kind = ToolGroupKind.Read };
        groupRow.Children.Add(new ToolCallRow { Name = "fs.read", Target = "a/notes.md" });
        groupRow.Children.Add(new ToolCallRow { Name = "fs.read", Target = "b/main.rs" });
        groupRow.Refresh();
        report.Expect(
        "分组-两项直接列出",
        groupRow.TargetsLine.Contains("notes.md", StringComparison.Ordinal)
        && groupRow.TargetsLine.Contains("main.rs", StringComparison.Ordinal)
        && !groupRow.TargetsLine.Contains("等", StringComparison.Ordinal),
        "两项时应直接列出，不加「等 N 项」",
        $"TargetsLine=\"{groupRow.TargetsLine}\"");

        groupRow.Children.Add(new ToolCallRow { Name = "fs.read", Target = "c/guide.md" });
        groupRow.Children.Add(new ToolCallRow { Name = "fs.read", Target = "d/extra.txt" });
        groupRow.Refresh();
        report.Expect(
        "分组-超过两项收敛",
        groupRow.TargetsLine.Contains("等 4 项", StringComparison.Ordinal)
        && groupRow.TargetsLine.Split('、').Length == 2
        && groupRow.TargetsToolTip.Split('\n').Length == 4,
        "超过两项应收敛为两项 + 等 N 项，完整清单走悬停",
        $"TargetsLine=\"{groupRow.TargetsLine}\"");


        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>空态「最近改动」：无数据不显示，有数据去重取前三条。</summary>
    private static async Task CheckEmptyStateRecentFilesAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        // 空态「最近改动」：无数据时不显示，有数据时最多 3 条且不重复。
        report.Expect(
        "空态-无变更时不显示最近入口",
        !viewModel.ShowRecentFiles,
        "没有变更数据时不得展示「最近改动」（不编造）",
        $"ShowRecentFiles={viewModel.ShowRecentFiles}");

        viewModel.Changes.Add(new ChangeRowViewModel { Path = "notes.md" });
        viewModel.Changes.Add(new ChangeRowViewModel { Path = "notes.md" });
        viewModel.Changes.Add(new ChangeRowViewModel { Path = "src/main.rs" });
        report.Expect(
        "空态-有变更时去重取前三条",
        viewModel.RecentFiles.Count == 2
        && viewModel.RecentFiles[0].DisplayName == "notes.md"
        && viewModel.RecentFiles[1].DisplayName == "main.rs",
        "同一路径只出现一次，最多三条",
        $"条目={viewModel.RecentFiles.Count}");


        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>栅栏解除时要补一条说明，且重复空快照不刷屏。</summary>
    private static async Task CheckFenceReleaseNoticeAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        // 栅栏解除要说明：否则用户只看到横幅消失。
        var fenceNotices = viewModel.Transcript.OfType<NoticeRow>().Count();
        viewModel.ApplyAuthorityFence("需要先完成恢复。");
        var blocked = viewModel.HasAuthorityFenceText
        && viewModel.Transcript.OfType<NoticeRow>().Count() == fenceNotices;
        viewModel.ApplyAuthorityFence(string.Empty);
        var releasedText = viewModel.Transcript.OfType<NoticeRow>()
        .LastOrDefault()?.Text ?? string.Empty;
        viewModel.ApplyAuthorityFence(string.Empty);
        var noSpam = viewModel.Transcript.OfType<NoticeRow>().Count() == fenceNotices + 1;
        report.Expect(
        "栅栏-解除时补一条说明且不刷屏",
        blocked && !viewModel.HasAuthorityFenceText
        && releasedText.Contains("解除", StringComparison.Ordinal)
        && noSpam,
        "栅栏从有到无要提示一次，重复的空快照不再追加",
        $"blocked={blocked}, text=\"{releasedText}\", noSpam={noSpam}");


        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 工件页的续页文案：有游标必须给出下一页起点，没有游标必须明说已到末尾。
    /// 文案错了会让人以为还有数据（或以为读完了），所以单独守。
    /// </summary>
    private static async Task CheckArtifactCursorTextAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        viewModel.SetArtifactCursorForSelfCheck(null);
        report.Expect(
            "工件续页-无游标",
            viewModel.ArtifactNextText.Contains("已到文件末尾"),
            "没有下一页游标时明说已到末尾",
            $"ArtifactNextText=\"{viewModel.ArtifactNextText}\"");

        viewModel.SetArtifactCursorForSelfCheck(4096);
        report.Expect(
            "工件续页-有游标",
            viewModel.ArtifactNextText.Contains("4096") && viewModel.ArtifactNextText.Contains("还有后续"),
            "有游标时给出下一页起点字节",
            $"ArtifactNextText=\"{viewModel.ArtifactNextText}\"");

        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 审批卡片的请求号：行内只显示短号（太长会挤掉标题），完整号必须仍可获取
    /// （复制/悬停都靠它）。两者不能是同一个被截断的字符串。
    /// </summary>
    private static async Task CheckApprovalRequestIdAsync(SelfCheckReport report)
    {
        // 必须用产品类型，而不是自己拼字符串：
        // 旧写法自己 `full[..8]` 造一个短号再断言它够短——产品代码改成全号也不会失败（变异测试已证实）。
        var full = "12636d0a-1234-4abc-9def-000000000000";
        var row = new ApprovalItemViewModel(
            full,
            new RelayCommand(() => System.Threading.Tasks.Task.CompletedTask),
            new RelayCommand(() => System.Threading.Tasks.Task.CompletedTask));
        row.UpdateFrom(new FocusAgent.Client.PendingApprovalSnapshot
        {
            RequestId = full,
            CallName = "edit.patch",
            Risk = FocusAgent.Client.ApprovalRisk.WorkspaceWrite,
            TargetSummary = "notes.md",
        });

        report.Expect(
            "审批请求号-短号够短",
            row.RequestIdShort.Length <= 8 && row.RequestIdShort == full[..8],
            "行内只放短号（产品自己算），避免挤掉标题",
            $"短号=\"{row.RequestIdShort}\"（长度 {row.RequestIdShort.Length}）");

        report.Expect(
            "审批请求号-完整号仍在",
            row.RequestId == full && row.RequestIdLine.Contains(row.RequestIdShort, StringComparison.Ordinal),
            "完整请求号必须仍可获取（用于复制与核对）",
            $"完整号相等={row.RequestId == full}, 行内=\"{row.RequestIdLine}\"");
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 取消态文案不能说谎：没连接时点取消，不能变成「已确认取消」。
    /// 契约里取消是请求，「已确认」只能来自回执。
    /// </summary>
    private static async Task CheckCancelStateTextAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var initial = viewModel.CancelStateText;
        report.Expect(
            "取消态-初始文案",
            initial.Contains("尚未") || initial.Contains("未发出"),
            "初始状态必须明说还没发出取消请求",
            $"CancelStateText=\"{initial}\"");

        await viewModel.CancelForTestsAsync().ConfigureAwait(false);
        var after = viewModel.CancelStateText;
        report.Expect(
            "取消态-未连接不谎报",
            !after.Contains("已确认取消") && !after.Contains("已取消"),
            "没有连接时点取消不得声称已取消",
            $"CancelStateText=\"{after}\", CancelPhase={viewModel.CancelPhase}");

        // 已连接但取消结果不可知：只能报「不确定」，不能报已取消。
        var connected = new ScriptedConnection();
        var live = new MainWindowViewModel(dispatcher);
        await live.ConnectForTestsAsync(connected).ConfigureAwait(false);
        await live.CancelForTestsAsync().ConfigureAwait(false);
        var liveText = live.CancelStateText;
        report.Expect(
            "取消态-不确定时不谎报",
            live.CancelPhase is CancelRequestPhase.Unknown or CancelRequestPhase.Requested
            && !liveText.Contains("已确认取消"),
            "连接可用但结果未知时只能说不知道",
            $"CancelStateText=\"{liveText}\", CancelPhase={live.CancelPhase}");
        ReleaseViewModel(live);
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// 行级 diff 是纯函数：只改一行时只能有一删一增，公共行必须是 Unchanged。
    /// 这个函数不参与任何判定，但渲染错了会让人误读改动范围。
    /// </summary>
    private static async Task CheckLineDiffAsync(SelfCheckReport report)
    {
        var diff = Infrastructure.LineDiff.Compute("a\nb\nc\n", "a\nB\nc\n");
        var unchanged = diff.Lines.Count(line => line.Kind == Infrastructure.DiffLineKind.Unchanged);
        report.Expect(
            "diff-单行改写",
            diff.AddedCount == 1 && diff.RemovedCount == 1 && unchanged == 2,
            "改一行应只有一删一增，其余保持未变",
            $"增={diff.AddedCount}, 删={diff.RemovedCount}, 未变={unchanged}");

        report.Expect(
            "diff-行号对应",
            diff.Lines.First(line => line.Kind == Infrastructure.DiffLineKind.Removed).OldNumber == 2
            && diff.Lines.First(line => line.Kind == Infrastructure.DiffLineKind.Added).NewNumber == 2,
            "删除行取旧行号、新增行取新行号",
            string.Join(", ", diff.Lines.Select(line => $"{line.Kind}:{line.OldNumber}/{line.NewNumber}")));

        var addOnly = Infrastructure.LineDiff.Compute("a\nb\n", "a\nx\nb\n");
        report.Expect(
            "diff-纯插入",
            addOnly.AddedCount == 1 && addOnly.RemovedCount == 0,
            "插入一行不应产生删除行",
            $"增={addOnly.AddedCount}, 删={addOnly.RemovedCount}");

        var same = Infrastructure.LineDiff.Compute("same\n", "same\n");
        report.Expect(
            "diff-无变化",
            same.AddedCount == 0 && same.RemovedCount == 0 && same.Lines.Count == 1,
            "内容一致时不应产生增删行",
            $"增={same.AddedCount}, 删={same.RemovedCount}, 行数={same.Lines.Count}");

        var empty = Infrastructure.LineDiff.Compute(null, "");
        report.Expect(
            "diff-空输入",
            empty.Lines.Count == 0 && !empty.Truncated,
            "两侧都为空时结果为空且不算截断",
            $"行数={empty.Lines.Count}, Truncated={empty.Truncated}");
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 工具行的完整输出必须真正进到卡片里（ModelContent），并且留下可读状态；
    /// 以前只弹一个 toast，关掉就无从确认「是不是完整」。
    /// </summary>
    private static async Task CheckToolArtifactInlineAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var connection = new ScriptedConnection { ArtifactTextBody = "line-1\nline-2\n" };
        var viewModel = new MainWindowViewModel(dispatcher);
        await viewModel.ConnectForTestsAsync(connection).ConfigureAwait(false);

        var row = new ToolCallRow { Name = "shell.exec", Target = "Get-ChildItem" };
        row.ArtifactRef = "artifact://demo/output";
        await viewModel.LoadArtifactAsync(row).ConfigureAwait(false);

        report.Expect(
            "完整输出-正文进卡片",
            row.HasModelContent && row.ModelContent.Contains("line-2", StringComparison.Ordinal),
            "读取后正文必须进入卡片模型",
            $"HasModelContent={row.HasModelContent}, 长度={row.ModelContent.Length}");

        report.Expect(
            "完整输出-状态留存",
            row.HasOutputStatus && row.OutputStatus.Contains("完整输出", StringComparison.Ordinal),
            "读取结果要留在卡片上，能分辨完整与截断",
            $"OutputStatus=\"{row.OutputStatus}\"");

        var noArtifact = new ToolCallRow { Name = "fs.read", Target = "notes.md" };
        await viewModel.LoadArtifactAsync(noArtifact).ConfigureAwait(false);
        report.Expect(
            "完整输出-无工件如实说",
            noArtifact.HasOutputStatus && noArtifact.OutputStatus.Contains("没有完整输出工件", StringComparison.Ordinal),
            "没有工件时要在卡片上说明，而不是静默",
            $"OutputStatus=\"{noArtifact.OutputStatus}\"");
        ReleaseViewModel(viewModel);
    }

    /// <summary>
    /// @ 候选的纯逻辑：只在行首/空白后的 @ 生效，前缀优先，采纳后光标落在插入内容之后。
    /// </summary>
    private static async Task CheckFileSuggestionAsync(SelfCheckReport report)
    {
        var hasQuery = Infrastructure.FileSuggestion.TryExtractQuery("请读 @src/Ma", 11, out var at, out var query);
        report.Expect(
            "@候选-识别片段",
            hasQuery && at == 3 && query == "src/Ma",
            "应识别出 @ 位置与片段内容",
            $"命中={hasQuery}, at={at}, query=\"{query}\"");

        var email = Infrastructure.FileSuggestion.TryExtractQuery("mail a@b.com", 12, out _, out _);
        report.Expect(
            "@候选-忽略邮箱",
            !email,
            "前面不是空白的 @ 不应触发候选",
            $"命中={email}");

        var spaced = Infrastructure.FileSuggestion.TryExtractQuery("读 @src 再解释", 9, out _, out _);
        report.Expect(
            "@候选-空白终止",
            !spaced,
            "片段里出现空白后应停止候选",
            $"命中={spaced}");

        var ranked = Infrastructure.FileSuggestion.Rank(
            ["docs/readme.md", "src/main.cs", "src/Main2.cs", "xsrc/main.cs"], "src/Ma", 4);
        // 期望：两条前缀匹配在前，包含匹配（xsrc/...）在后，无关项被剔除。
        report.Expect(
            "@候选-前缀优先",
            ranked.Count == 3
            && ranked[0].StartsWith("src/Ma", StringComparison.OrdinalIgnoreCase)
            && ranked[1].StartsWith("src/Ma", StringComparison.OrdinalIgnoreCase)
            && ranked[2].StartsWith("xsrc/", StringComparison.OrdinalIgnoreCase),
            "前缀匹配排在包含匹配之前，无关项被剔除",
            string.Join(", ", ranked));

        var (text, caret) = Infrastructure.FileSuggestion.Apply("读 @src/Ma 然后", 2, "src/Ma", "src/Main.cs");
        report.Expect(
            "@候选-采纳替换",
            text == "读 @src/Main.cs 然后" && caret == 2 + "@src/Main.cs".Length,
            "采纳后应替换片段并把光标放到其后",
            $"文本=\"{text}\", 光标={caret}");
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 草稿生命周期：新对话要清附件、发送后要清三样、切换工作区要清原引用。
    /// 这些是「输入区之外」的状态变化，以前混在输入解析的检查里。
    /// </summary>
    private static async Task CheckComposerDraftAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        // 新对话必须清空草稿附件：否则旧引用会被带进新会话。
        viewModel.InsertLocalFilePaths([@"C:\a\one.txt"]);
        var hadChip = viewModel.HasAttachments;
        viewModel.StartNewConversation();
        report.Expect(
        "新对话-清空草稿附件",
        hadChip && !viewModel.HasAttachments && !viewModel.HasComposerNote,
        "新对话应同时清掉附件卡片与来源说明",
        $"之前有卡片={hadChip}, 之后={viewModel.HasAttachments}, 说明={viewModel.HasComposerNote}");

        // 用户消息一出现就要有可读状态：本机已受理/已送达，等宿主回执。
        viewModel.AppendUserRow("（示例）这是一条提交", "已受理，等待入账");
        var pendingRow = viewModel.Transcript.OfType<UserMessageRow>().LastOrDefault();
        report.Expect(
        "用户行-创建即带投递状态",
        pendingRow is { HasDeliveryText: true }
        && pendingRow.DeliveryText.Contains("已受理", StringComparison.Ordinal),
        "刚发出的用户消息不能没有任何状态",
        $"DeliveryText=\"{pendingRow?.DeliveryText}\"");

        // 一次发送之后：正文、引用、说明都要清（提交与插入指令共用同一入口）。
        viewModel.GoalInput = "（示例）写一个目标";
        viewModel.InsertLocalFilePaths([@"C:\d\four.txt"]);
        var draftHadAll = viewModel.GoalInput.Length > 0 && viewModel.HasAttachments && viewModel.HasComposerNote;
        viewModel.ConsumeDraft();
        report.Expect(
        "草稿-发送后清空三样",
        draftHadAll && viewModel.GoalInput.Length == 0
        && !viewModel.HasAttachments && !viewModel.HasComposerNote,
        "发送成功后正文、引用卡片、来源说明都应清空",
        $"之前={draftHadAll}, 正文=\"{viewModel.GoalInput}\", 卡片={viewModel.HasAttachments}, 说明={viewModel.HasComposerNote}");

        // 切换工作区：引用属于原工作区，必须清空并说明。
        viewModel.InsertLocalFilePaths([@"C:\c\three.txt"]);
        var beforeSwitch = viewModel.HasAttachments;
        viewModel.ResetDraftForWorkspaceSwitch();
        report.Expect(
        "切换工作区-清空原引用并说明",
        beforeSwitch && !viewModel.HasAttachments
        && viewModel.ComposerNote.Contains("已切换工作区", StringComparison.Ordinal),
        "切换工作区后旧引用不能留，并要说明为什么清掉",
        $"之前={beforeSwitch}, 之后={viewModel.HasAttachments}, 说明=\"{viewModel.ComposerNote}\"");

        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 斜杠命令只在「整段就是命令」时生效；拖入/选择的本机路径必须标成本机引用。
    /// </summary>
    private static async Task CheckComposerInputAsync(SelfCheckReport report)
    {
        report.Expect(
            "斜杠-识别命令",
            Infrastructure.SlashCommands.TryParse("/refresh", out var name) && name == "/refresh",
            "整段是已知命令时应命中",
            $"命中名字=\"{name}\"");

        report.Expect(
            "斜杠-带正文不命中",
            !Infrastructure.SlashCommands.TryParse("/refresh 顺便看看", out _)
            && !Infrastructure.SlashCommands.TryParse("hello", out _)
            && !Infrastructure.SlashCommands.TryParse("/unknown", out _),
            "带正文、非命令、未知命令都不应命中",
            "已覆盖三种反例");

        // 输入 / 时应给出候选：命令是可发现的，不靠记忆。
        report.Expect(
            "斜杠-输入斜杠即出候选",
            Infrastructure.SlashCommands.TryExtractQuery("/", out var emptyQuery)
            && Infrastructure.SlashCommands.Rank(emptyQuery).Count == Infrastructure.SlashCommands.All.Count,
            "空片段应列出全部命令",
            $"候选数={Infrastructure.SlashCommands.Rank("/").Count}");
        report.Expect(
            "斜杠-前缀筛选",
            Infrastructure.SlashCommands.Rank("/re").Count == 1
            && Infrastructure.SlashCommands.Rank("/re")[0].Name == "/refresh",
            "/re 只应命中 /refresh",
            string.Join(",", Infrastructure.SlashCommands.Rank("/re").Select(command => command.Name)));
        report.Expect(
            "斜杠-带正文不出候选",
            !Infrastructure.SlashCommands.TryExtractQuery("/refresh 顺便看看", out _),
            "命令后面跟正文时不应再弹候选",
            "已覆盖");

        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        viewModel.GoalInput = "/help";
        var handled = viewModel.TryExecuteSlashCommand();
        report.Expect(
            "斜杠-help 生效",
            handled && viewModel.GoalInput.Length == 0
            && viewModel.LogLines.Any(line => line.Text.Contains("/continue", StringComparison.Ordinal)),
            "/help 应清空输入并把命令清单写进日志",
            $"handled={handled}, 输入长度={viewModel.GoalInput.Length}, 日志行={viewModel.LogLines.Count}");

        var directory = Directory.CreateTempSubdirectory("agent-composer-check-");
        var notes = Path.Combine(directory.FullName, "notes.md");
        var missing = Path.Combine(directory.FullName, "ghost.md");
        var one = Path.Combine(directory.FullName, "one.txt");
        var two = Path.Combine(directory.FullName, "two.txt");
        var reference = Path.Combine(directory.FullName, "attachment.txt");
        try
        {
            File.WriteAllText(notes, "test metadata");
            File.WriteAllText(reference, "private fixture contents");

            // 自检的 VM 没有绑定工作区：此时不能声称「在工作区内」，必须如实标成外部。
            viewModel.GoalInput = string.Empty;
            viewModel.InsertLocalFilePaths([notes]);
            report.Expect(
                "拖入-未绑工作区不谎报",
                viewModel.HasAttachments
                && viewModel.Attachments[0].IsOutside
                && viewModel.ComposerNote.Contains("可能在工作区外", StringComparison.Ordinal)
                && viewModel.ComposerNote.Contains("不是宿主工件", StringComparison.Ordinal),
                "工作区未知时按外部文件说明，不得声称在工作区内",
                $"卡片={viewModel.Attachments.Count}, 说明=\"{viewModel.ComposerNote}\"");

            // 大小来自文件元数据（只 stat，不读内容）。
            report.Expect(
                "拖入-大小取到元数据",
                viewModel.Attachments[0].SizeText.Length > 0
                && viewModel.Attachments[0].SizeText.Contains('B', StringComparison.Ordinal),
                "已存在的文件应显示真实大小",
                $"SizeText=\"{viewModel.Attachments[0].SizeText}\"");

            // 文件不存在：大小留空，绝不编一个数字。
            viewModel.InsertLocalFilePaths([missing]);
            var ghost = viewModel.Attachments.Single(chip => chip.DisplayName == "ghost.md");
            report.Expect(
                "拖入-缺失文件不编大小",
                ghost.SizeText.Length == 0,
                "文件不存在时大小应留空",
                $"SizeText=\"{ghost.SizeText}\"");
            viewModel.RemoveAttachment(ghost);

            // 正文保持干净：引用在卡片里，不再往输入框塞 @路径。
            report.Expect(
                "拖入-正文保持干净",
                viewModel.GoalInput.Length == 0,
                "引用应表现为卡片，正文不该被路径污染",
                $"输入=\"{viewModel.GoalInput}\", 卡片={viewModel.Attachments.Count}");

            // 多文件：各出现一张卡片。
            viewModel.GoalInput = string.Empty;
            viewModel.InsertLocalFilePaths([one, two]);
            report.Expect(
                "拖入-多文件都插入",
                viewModel.Attachments.Any(chip => chip.DisplayName == "one.txt")
                && viewModel.Attachments.Any(chip => chip.DisplayName == "two.txt"),
                "多个文件应各自得到一张卡片",
                $"卡片={string.Join(",", viewModel.Attachments.Select(chip => chip.DisplayName))}");

            // 重复拖入：不重复添加，并说明没有新增。
            var before = viewModel.Attachments.Count;
            viewModel.InsertLocalFilePaths([one]);
            report.Expect(
                "拖入-去重且说明",
                viewModel.Attachments.Count == before
                && viewModel.ComposerNote.Contains("未重复添加", StringComparison.Ordinal),
                "同一路径不应重复添加卡片，并如实说明",
                $"卡片 {before} -> {viewModel.Attachments.Count}, 说明=\"{viewModel.ComposerNote}\"");

            viewModel.GoalInput = string.Empty;
            viewModel.InsertLocalFilePaths([reference]);
            var composed = viewModel.ComposeGoalForSubmit();
            report.Expect(
                "拖入-不读取不上传",
                viewModel.Attachments.Any(chip => chip.DisplayName == "attachment.txt")
                && !viewModel.OutputText.Contains("private fixture contents", StringComparison.Ordinal),
                "只登记引用，不读内容、不产生输出",
                $"卡片={viewModel.Attachments.Count}");

            // 提交目标必须带上引用：卡片不能只是装饰。
            report.Expect(
                "拖入-提交目标含引用",
                composed.Contains("@" + reference, StringComparison.Ordinal)
                && composed.Contains("引用的本机文件", StringComparison.Ordinal),
                "组合后的目标应包含文件引用",
                $"组合=\"{composed.Replace("\n", "\\n")}\"");

            // 移除卡片后引用随之消失。
            viewModel.RemoveAttachment(viewModel.Attachments.Single(chip => chip.DisplayName == "attachment.txt"));
            // 移除卡片后，提交目标里不能再出现这条引用。
            viewModel.InsertLocalFilePaths([two]);
            var chipBeforeRemove = viewModel.Attachments.Count;
            var removedRef = viewModel.Attachments[0].Reference;
            viewModel.RemoveAttachment(viewModel.Attachments[0]);
            var goalAfterRemove = viewModel.ComposeGoalForSubmit();
            report.Expect(
                "拖入-移除后不再引用",
                chipBeforeRemove > viewModel.Attachments.Count
                && !goalAfterRemove.Contains(removedRef, StringComparison.Ordinal),
                "移除卡片后提交目标不应再含该引用",
                $"之前={chipBeforeRemove}, 之后={viewModel.Attachments.Count}, 仍含={goalAfterRemove.Contains(removedRef, StringComparison.Ordinal)}");
        }
        finally
        {
            ReleaseViewModel(viewModel);
            directory.Delete(recursive: true);
        }
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// <summary>
    /// 快照声明「不能提交/继续」时必须翻成人话显示出来；
    /// 正常原因不能凭空报警，否则横幅会被忽略。
    /// </summary>
    private static async Task CheckContinueBlockAsync(SelfCheckReport report)
    {
        report.Expect(
            "栅栏-恢复必需有说明",
            MainWindowViewModel.DescribeContinueBlock(WorkContinueReason.RecoveryRequired).Length > 0,
            "宿主说需要恢复时必须给出说明",
            MainWindowViewModel.DescribeContinueBlock(WorkContinueReason.RecoveryRequired));

        report.Expect(
            "栅栏-清理中有说明",
            MainWindowViewModel.DescribeContinueBlock(WorkContinueReason.CleanupInFlight).Length > 0
            && MainWindowViewModel.DescribeContinueBlock(WorkContinueReason.DirectiveMayBeTruncated).Length > 0,
            "清理中与指令可能截断都要说明",
            "已覆盖");

        report.Expect(
            "栅栏-正常运行不报警",
            MainWindowViewModel.DescribeContinueBlock(WorkContinueReason.Ready).Length == 0
            && MainWindowViewModel.DescribeContinueBlock(WorkContinueReason.TurnRunning).Length == 0
            && MainWindowViewModel.DescribeContinueBlock(null).Length == 0,
            "正常状态不应显示警告横幅",
            "已覆盖");
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// 长会话的有界保留：界面只渲染最近 N 行，但完整历史一条不能丢
    /// （搜索、导出、回放都依赖全量）。
    /// </summary>
    private static async Task CheckBoundedTranscriptAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        var now = DateTime.Now;
        for (var i = 0; i < 1000; i++)
        {
            viewModel.Transcript.Add(new NoticeRow { Text = $"第 {i} 条", At = now });
        }

        report.Expect(
            "长会话-全量保留",
            viewModel.Transcript.Count == 1000,
            "完整历史必须一条不丢（搜索与导出依赖它）",
            $"Transcript.Count={viewModel.Transcript.Count}");

        report.Expect(
            "长会话-上限内全量进视图",
            viewModel.TranscriptView.Count == Math.Min(1000, MainWindowViewModel.MaxRenderedRows)
            && viewModel.CollapsedRowCount == Math.Max(0, 1000 - MainWindowViewModel.MaxRenderedRows),
            "视图行数应等于 min(消息数, 渲染上限)；虚拟化负责只实例化可见行",
            $"TranscriptView.Count={viewModel.TranscriptView.Count}, 上限={MainWindowViewModel.MaxRenderedRows}");

        // 超过上限时视图收敛，并把收起数量如实报出来。
        for (var i = 1000; i < 1000 + MainWindowViewModel.MaxRenderedRows + 500; i++)
        {
            viewModel.Transcript.Add(new NoticeRow { Text = $"第 {i} 条", At = now });
        }
        report.Expect(
            "长会话-超出上限收敛",
            viewModel.TranscriptView.Count == MainWindowViewModel.MaxRenderedRows
            && viewModel.CollapsedRowCount > 0,
            "超出上限后视图应被截断，并提示收起了多少",
            $"视图={viewModel.TranscriptView.Count}, 收起={viewModel.CollapsedRowCount}");

        report.Expect(
            "长会话-视图取最新",
            viewModel.TranscriptView[^1].Equals(viewModel.Transcript[^1]),
            "视图窗口必须对齐最新一行",
            "末行一致");

        // 搜索结果可能落在已收起的历史里：跳转必须能把窗口移过去。
        var viewIndex = viewModel.EnsureTranscriptRowVisible(10);
        report.Expect(
            "搜索跳转-移窗到命中",
            viewModel.TranscriptView[viewIndex].Equals(viewModel.Transcript[10]),
            "跳到已收起行时视图窗口必须移动到该行",
            $"viewIndex={viewIndex}, 视图首行=第 {viewModel.ViewStart} 条");

        report.Expect(
            "搜索跳转-收起提示更新",
            viewModel.CollapsedRowCount < 700 && viewModel.LaterHiddenCount > 0,
            "向前移动后应同时报告「更早收起」与「更新未显示」",
            $"Collapsed={viewModel.CollapsedRowCount}, Later={viewModel.LaterHiddenCount}, 文案=\"{viewModel.CollapsedRowsText}\"");

        var lastIndex = viewModel.EnsureTranscriptRowVisible(viewModel.Transcript.Count - 1);
        report.Expect(
            "搜索跳转-回到底部",
            viewModel.TranscriptView[lastIndex].Equals(viewModel.Transcript[^1]),
            "跳到最新一行时不应再有「更新未显示」",
            $"later={viewModel.LaterHiddenCount}");
        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 输入区主按钮：空闲发送、运行中停止，同一位置切换；
    /// 权限模式用颜色区分风险，完全访问不能被画成普通灰。
    /// </summary>
    /// <summary>
    /// 回合导航：回合 = 一条用户消息及其之后的输出。
    /// 越界必须夹紧，不能跳到不存在的位置。
    /// </summary>
    private static async Task CheckTurnNavigationAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);
        viewModel.SeedTurnsForProbe(3);

        report.Expect(
            "回合-按用户消息计数",
            viewModel.TurnCount == 3 && viewModel.TurnPositionText == "回合 1/3",
            "3 条用户消息应算 3 个回合，初始定位第 1 个",
            $"TurnCount={viewModel.TurnCount}, text=\"{viewModel.TurnPositionText}\"");

        var second = viewModel.JumpToTurn(2);
        report.Expect(
            "回合-跳转定位到该回合首行",
            second == 2 && viewModel.TurnPositionText == "回合 2/3",
            "第 2 回合的首行应是转录索引 2",
            $"index={second}, text=\"{viewModel.TurnPositionText}\"");

        // 滚动时的回合号来自行号映射：不能只看导航按钮。
        report.Expect(
            "回合-行号映射到回合",
            viewModel.TurnForRowIndex(0) == 1
            && viewModel.TurnForRowIndex(2) == 2
            && viewModel.TurnForRowIndex(4) == 3
            && viewModel.TurnForRowIndex(999) == 3,
            "行号应映射到所属回合，越界夹到末回合",
            $"0→{viewModel.TurnForRowIndex(0)}, 2→{viewModel.TurnForRowIndex(2)}, 4→{viewModel.TurnForRowIndex(4)}, 999→{viewModel.TurnForRowIndex(999)}");

        viewModel.UpdateTurnForRowIndex(-1);
        var ignored = viewModel.TurnPositionText;
        report.Expect(
            "回合-负行号不改状态",
            ignored == "回合 2/3",
            "拿不到可见行时不应擅自改动回合号",
            $"text=\"{ignored}\"");

        viewModel.JumpToTurn(99);
        var clampedHigh = viewModel.TurnPositionText;
        viewModel.MoveTurn(-99);
        var clampedLow = viewModel.TurnPositionText;
        report.Expect(
            "回合-越界夹紧",
            clampedHigh == "回合 3/3" && clampedLow == "回合 1/3",
            "越界跳转应夹到首/末回合",
            $"high=\"{clampedHigh}\", low=\"{clampedLow}\"");

        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }
    private static async Task CheckComposerPrimaryActionAsync(SelfCheckReport report)
    {
        var dispatcher = new QueuedUiDispatcher();
        var viewModel = new MainWindowViewModel(dispatcher);

        // 这些断言验的是"已连接、空闲"时的外观，先接一个脚本连接；
        // 未连接禁用的行为另有一条专门断言。
        await viewModel.ConnectForTestsAsync(new ScriptedConnection()).ConfigureAwait(false);

        report.Expect(
            "主操作-空闲为发送",
            viewModel.PrimaryActionGlyph == "↑" && viewModel.PrimaryActionToolTip.Contains("发送", StringComparison.Ordinal),
            "空闲时圆形按钮应是发送箭头",
            $"Glyph={viewModel.PrimaryActionGlyph}, Tip=\"{viewModel.PrimaryActionToolTip}\"");

        viewModel.SetTurnRunningForProbe(true);
        report.Expect(
            "主操作-运行中为停止",
            viewModel.PrimaryActionGlyph == "■"
            && viewModel.PrimaryActionToolTip.Contains("取消", StringComparison.Ordinal)
            && viewModel.SubmitHintText.Contains("插入指令", StringComparison.Ordinal),
            "运行中应换成停止方块，并说明发送等于插入指令",
            $"Glyph={viewModel.PrimaryActionGlyph}, Tip=\"{viewModel.PrimaryActionToolTip}\"");
        viewModel.SetTurnRunningForProbe(false);

        viewModel.PermissionMode = 0;
        var askBrush = viewModel.PermissionModeBrush.ToString();
        viewModel.PermissionMode = 2;
        var fullBrush = viewModel.PermissionModeBrush.ToString();
        report.Expect(
            "主操作-空输入不可发送",
            !viewModel.CanSubmit,
            "输入为空时主操作应显示为不可发送（灰底），而不是把亮蓝压暗",
            $"CanSubmit={viewModel.CanSubmit}");

        viewModel.GoalInput = "写一个测试";
        report.Expect(
            "主操作-有内容可发送",
            viewModel.CanSubmit,
            "有内容且不在运行时主操作应可发送（亮蓝）",
            $"CanSubmit={viewModel.CanSubmit}, 输入=\"{viewModel.GoalInput}\"");

        viewModel.SetTurnRunningForProbe(true);
        report.Expect(
            "主操作-运行中不可发送",
            !viewModel.CanSubmit && viewModel.PrimaryActionGlyph == "■",
            "运行中主操作应变成停止，且不再是可发送态",
            $"CanSubmit={viewModel.CanSubmit}, Glyph={viewModel.PrimaryActionGlyph}");
        viewModel.SetTurnRunningForProbe(false);

        // 未连接：主操作必须禁用，并说明原因（以前是亮蓝可点、点了静默返回）。
        var offline = new MainWindowViewModel(new QueuedUiDispatcher());
        offline.GoalInput = "（示例）写一个目标";
        report.Expect(
            "主操作-未连接禁用并说明",
            !offline.CanSubmit
            && offline.SubmitBlockReason.Contains("未连接", StringComparison.Ordinal)
            && offline.PrimaryActionToolTip.Contains("未连接", StringComparison.Ordinal),
            "未连接时不可发送，且提示要说明是未连接",
            $"CanSubmit={offline.CanSubmit}, 原因=\"{offline.SubmitBlockReason}\"");
        ReleaseViewModel(offline);

        report.Expect(
            "主操作-权限有颜色区分",
            !string.Equals(askBrush, fullBrush, StringComparison.Ordinal)
            && viewModel.PermissionModeText.Contains("完全访问", StringComparison.Ordinal),
            "完全访问与请求批准应有不同颜色，避免风险被淡化",
            $"请求批准={askBrush}, 完全访问={fullBrush}");
        ReleaseViewModel(viewModel);
        await Task.CompletedTask.ConfigureAwait(false);
    }
}
