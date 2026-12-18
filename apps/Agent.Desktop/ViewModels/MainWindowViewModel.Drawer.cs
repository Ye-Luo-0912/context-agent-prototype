using System.Collections.ObjectModel;
using System.IO;
using System.Text;
using System.Windows.Input;
using Avalonia.Media;
using FocusAgent.Client;
using FocusAgent.Desktop.Fixture;
using FocusAgent.Desktop.Infrastructure;


namespace FocusAgent.Desktop.ViewModels;

public sealed partial class MainWindowViewModel
{
    /// <summary>F13: stable approval rows keyed by the server's request id.</summary>
    private readonly Dictionary<string, ApprovalItemViewModel> _approvalRows = new();


    /// <summary>
    /// 抽屉空态的统一措辞：**三种原因不能共用一句话**。
    /// 顶栏显示"已连接"而抽屉写"未连接（unavailable）"，会让人以为连接坏了。
    /// </summary>
    /// <summary>
    /// 连接态一变，抽屉里那些"未连接…"的占位就得重算，
    /// 否则会出现顶栏「已连接」而抽屉还写「未连接」的自相矛盾。
    /// 只改仍是占位的那些，不覆盖已取到的真实内容。
    /// </summary>
    private void RefreshStaleDrawerPlaceholders()
    {
        if (TaskDetailText.Contains("未连接", StringComparison.Ordinal))
        {
            TaskDetailText = DrawerUnavailableHint("任务详情");
        }
        if (ChangesStatusText.Contains("未连接", StringComparison.Ordinal))
        {
            ChangesStatusText = DrawerUnavailableHint("变更日志");
        }
        if (ArtifactText.Contains("未连接", StringComparison.Ordinal))
        {
            ArtifactText = DrawerUnavailableHint("工件");
        }
        if (ContextStatusText.Contains("未连接", StringComparison.Ordinal))
        {
            ContextStatusText = DrawerUnavailableHint("只读 Context");
        }
    }

    /// <summary>自检用：驱动连接态（正常由连接层控制）。</summary>
    internal void SetConnectedForTests(bool connected) => IsConnected = connected;

    internal string DrawerUnavailableHint(string subject) => !IsConnected
        ? $"{subject}：未连接，连上后会显示。"
        : HasCurrentTask
            ? $"{subject}：服务端未报告（unavailable）。"
            : $"{subject}：还没有当前任务，提交一个目标后会显示。";

    /// <summary>
    /// 侧栏「项目」标题上的待批准徽标文案。
    ///
    /// 只反映快照的待批准请求数量——契约里的 PendingApprovalSnapshot 不含任务归属，
    /// 所以这里不把它摊到某个会话行上，避免编造归属。
    /// </summary>
    public string PendingBadgeText => PendingApprovalCount > 0
        ? $"{PendingApprovalCount} 待批准"
        : string.Empty;


    /// <summary>当前对话 id 变化时刷新头部菜单的可见性。</summary>
    private void RaiseCurrentTask()
    {
        Raise(nameof(CurrentTaskId));
        Raise(nameof(HasCurrentTask));
        Raise(nameof(CurrentTaskGoal));
    }

    // ── MCP 外部能力（含 web 搜索） ──────────────────────────────────────

    /// <summary>
    /// MCP 配置状态。宿主不内置联网工具，web 搜索等外部能力只能通过 MCP
    /// 服务器接入；MCP 是宿主启动参数，所以改完要重新连接（重启宿主）才生效。
    /// </summary>
    public string McpConfigText
    {
        get
        {
            var configured = McpConfigStore.ConfiguredPath;
            if (configured is { Length: > 0 })
            {
                return $"已配置：{configured}";
            }
            var stored = McpConfigStore.StoredPath;
            return stored is { Length: > 0 }
                ? $"配置文件的路径已记录但文件不存在：{stored}"
                : "未配置 MCP 服务器";
        }
    }


    public bool HasMcpConfig => McpConfigStore.ConfiguredPath is { Length: > 0 };


    /// <summary>MCP 是否真的接入（文件存在才算），用于卡片上的状态徽标。</summary>
    public string McpBadge => HasMcpConfig ? "已接入" : "未接入";


    public Avalonia.Media.IBrush McpBadgeBrush => HasMcpConfig
        ? StatusPalette.Success
        : StatusPalette.MutedDim;


    public void SetMcpConfig(string? path)
    {
        McpConfigStore.Set(path);
        Raise(nameof(McpBadge));
        Raise(nameof(McpBadgeBrush));
        Raise(nameof(McpConfigText));
        Raise(nameof(HasMcpConfig));
        AppendLog(path is { Length: > 0 }
            ? $"已记录 MCP 配置：{path}（重新连接后生效）"
            : "已清除 MCP 配置（重新连接后生效）");
    }

    // ── 全局搜索（跨项目） ───────────────────────────────────────────────

    /// <summary>清空指定项目的历史索引（不动回放缓存与服务端任务）。</summary>
    public void ClearProjectHistory(string path)
    {
        ProjectHistoryStore.Forget(path);
        RefreshLocalHistory();
        RefreshProjectHistory();
        AppendLog($"已清空项目历史索引：{path}");
    }


    private async Task<bool> TryConnectSilentlyAsync()
    {
        try
        {
            await ConnectAsync();
            return IsConnected;
        }
        catch (Exception failure)
        {
            AppendLog($"切换工作区连接失败：{failure.Message}");
            return false;
        }
    }


    private bool _autoRefresh = true;

    // -----------------------------------------------------------------------
    // C3 review surface (B3 read-only routes). Everything here is a run-scoped
    // OBSERVATION: it never starts a model round, never mutates state and
    // never consults Core's approval gate. Rendering is honest — before a read
    // the panels say "unavailable", a failed or stale-era read never
    // overwrites a fresh one, and the client never re-interprets engine
    // internals (the context kind/attention/semantic tags are bounded raw
    // labels, not authority).
    // -----------------------------------------------------------------------


    /// <summary>C3: cap on change records one review refresh renders.</summary>
    internal const int MaxRenderedChanges = 64;


    /// <summary>C3: cap on context entries one refresh renders.</summary>
    internal const int MaxRenderedContextItems = 256;


    private string _taskDetailText = "任务详情：未选择任务（unavailable）。";

    private bool _hasTaskDetail;

    /// <summary>详情面板是否已有结构化数据；没有时只显示一句可靠的状态说明。</summary>
    public bool HasTaskDetail
    {
        get => _hasTaskDetail;
        private set => Set(ref _hasTaskDetail, value);
    }


    private void ApplyTaskDetail(WorkTaskDetailResponse detail)
    {
        DetailTaskId = detail.TaskId;
        DetailGoal = detail.Goal;
        var status = detail.Status switch
        {
            TaskSnapshotStatus.Active => "活动",
            TaskSnapshotStatus.Suspended => "已挂起",
            TaskSnapshotStatus.Completed => "已完成",
            _ => detail.Status.ToString(),
        };
        DetailStatusText = $"{status} · anchor r{detail.AnchorRevision}";
        DetailInterpretation = detail.Anchor.CurrentInterpretation.Length > 0
            ? detail.Anchor.CurrentInterpretation
            : "（宿主暂未给出解释）";
        DetailNextAction = detail.Anchor.NextAction;
        DetailConstraints.ReplaceWith(detail.Anchor.Constraints);
        DetailCriteria.ReplaceWith(detail.Anchor.AcceptanceCriteria);
        DetailPlan.ReplaceWith(detail.Anchor.PlanProgress);
        DetailLoops.ReplaceWith(detail.Anchor.OpenLoops);
        // 状态栏那行以前只能写「快照未提供」；现在计划/open loops 来自
        // work.task_detail 的任务锚点投影，可以如实报数而不是占位。
        PlanText =
            $"计划 {detail.Anchor.PlanProgress.Count} 条 · open loops {detail.Anchor.OpenLoops.Count} 条" +
            (detail.Anchor.NextAction.Length > 0 ? $" · 建议下一步：{detail.Anchor.NextAction}" : string.Empty) +
            $"（anchor r{detail.AnchorRevision}）";
        Raise(nameof(HasDetailConstraints));
        Raise(nameof(HasDetailCriteria));
        Raise(nameof(HasDetailPlan));
        Raise(nameof(HasDetailLoops));
        Raise(nameof(HasDetailNextAction));
        HasTaskDetail = true;
    }


    private void ClearTaskDetail()
    {
        HasTaskDetail = false;
        DetailTaskId = string.Empty;
        DetailGoal = string.Empty;
        DetailStatusText = string.Empty;
        DetailInterpretation = string.Empty;
        DetailNextAction = string.Empty;
        DetailConstraints.ReplaceWith([]);
        DetailCriteria.ReplaceWith([]);
        DetailPlan.ReplaceWith([]);
        DetailLoops.ReplaceWith([]);
        Raise(nameof(HasDetailConstraints));
        Raise(nameof(HasDetailCriteria));
        Raise(nameof(HasDetailPlan));
        Raise(nameof(HasDetailLoops));
        Raise(nameof(HasDetailNextAction));
    }

    private string _artifactReference = string.Empty;

    private string _contextStatusText = "只读 Context：未读取（unavailable）。";

    public string CostSummaryText { get => _costSummaryText; private set => Set(ref _costSummaryText, value); }

    // ---------------------------------------------------------------------
    // C2 (GUI-2): bounded paging-review window over one artifact. The window
    // accumulates the paged reads' bytes (drop-oldest at a hard cap), so a
    // large artifact's tail is reachable and re-readable WITHOUT re-triggering
    // any model or tool side effect — every page is a read-only wire call that
    // re-verifies the same sealed identity.
    // ---------------------------------------------------------------------


    /// <summary>C2: hard cap on the accumulated review window. Beyond it the
    /// OLDEST bytes are released (never silently: the panel says so) — the
    /// full artifact stays on the host, readable page by page.</summary>
    internal const int MaxArtifactWindowBytes = 1024 * 1024;


    internal MainWindowViewModel(IUiDispatcher? uiDispatcher, UiPreferences.State preferences)
    {
        _ui = uiDispatcher ?? AvaloniaUiDispatcher.Instance;
        _isInspectorOpen = preferences.InspectorOpen;
        _inspectorTabIndex = preferences.InspectorTabIndex;
        _inspectorWidth = preferences.InspectorWidth;
        _permissionMode = preferences.PermissionMode;
        _stopHostsOnExit = preferences.StopHostsOnExit;
        RefreshRecentProjects();
        RefreshApprovalAudit();

        AsyncCommands = new AsyncCommandGroup();
        ConnectCommand = AsyncCommands.Add(
            () => ConnectAsync(),
            () => !IsConnected,
            error => AppendLog($"连接失败：{error.Message}"));
        DisconnectCommand = AsyncCommands.Add(
            () => DisconnectAsync(),
            () => IsConnected);
        ClearReplayCommand = AsyncCommands.Add(
            () => { ClearLocalReplay(); return Task.CompletedTask; },
            () => true,
            error => AppendLog($"清空回放失败：{error.Message}"));
        SubmitCommand = AsyncCommands.Add(
            () => SubmitAsync(),
            () => IsConnected && GoalInput.Trim().Length > 0,
            error => AppendLog($"提交失败：{error.Message}"));
        // 恢复/检查点：客户端早有这两个能力，但 UI 一直没有入口——
        // 恢复栅栏把提交挡住时，用户只能干看着横幅。
        RestoreCommand = AsyncCommands.Add(
            () => RestoreAsync(),
            () => IsConnected,
            error => RecoveryStatusText = $"恢复失败：{error.Message}");
        CheckpointCommand = AsyncCommands.Add(
            () => CheckpointAsync(),
            () => IsConnected,
            error => RecoveryStatusText = $"创建检查点失败：{error.Message}");
        ActivateTaskCommand = AsyncCommands.Add(
            () => ActivateSelectedTaskAsync(),
            () => IsConnected && SelectedTask is not null,
            error => TaskLifecycleText = $"激活失败：{error.Message}");
        SuspendTaskCommand = AsyncCommands.Add(
            () => SuspendTaskAsync(),
            () => IsConnected,
            error => TaskLifecycleText = $"挂起失败：{error.Message}");
        ContinueCommand = AsyncCommands.Add(
            () => ContinueAsync(),
            // 没有当前任务时「继续」无对象可继续：可点会让人以为按了会有事发生。
            () => IsConnected && HasCurrentTask,
            error => AppendLog($"继续失败：{error.Message}"));
        CancelCommand = AsyncCommands.Add(
            () => CancelAsync(),
            () => IsConnected,
            error => AppendLog($"取消失败：{error.Message}"));
        RefreshCommand = AsyncCommands.Add(
            () => RefreshSnapshotNowAsync(),
            () => IsConnected,
            error => AppendLog($"刷新失败：{error.Message}"));

        // C3 B3 read-only routes: observation only — never a model round,
        // never a mutation. Each command refreshes its panel from the server
        // and renders only typed facts.
        RefreshChangesCommand = AsyncCommands.Add(
            () => RefreshChangesAsync(),
            () => IsConnected,
            error => AppendLog($"读取变更失败：{error.Message}"));
        ReadArtifactCommand = AsyncCommands.Add(
            () => ReadArtifactAsync(),
            () => IsConnected && ArtifactReference.Trim().Length > 0,
            error => AppendLog($"读取工件失败：{error.Message}"));
        // C2 (GUI-2): paging continues from the server's own cursor and is
        // disabled at eof — a read-only continuation, never a re-trigger of
        // any work.
        NextArtifactPageCommand = AsyncCommands.Add(
            () => ReadNextArtifactPageAsync(),
            () => IsConnected && ArtifactNextOffset.HasValue,
            error => AppendLog($"读取工件下一页失败：{error.Message}"));
        ReadArtifactTailCommand = AsyncCommands.Add(
            () => ReadArtifactTailAsync(),
            () => IsConnected && ArtifactReference.Trim().Length > 0,
            error => AppendLog($"读取工件尾部失败：{error.Message}"));
        RefreshContextCommand = AsyncCommands.Add(
            () => RefreshContextAsync(),
            () => IsConnected,
            error => AppendLog($"读取上下文失败：{error.Message}"));

        // Fallback safety-net refresh; the PRIMARY driver is the event
        // stream. Inert under the inline drill dispatcher.
        _fallbackTimer = new DispatcherTimerHolder(
            _ui.StartPeriodicTimer(TimeSpan.FromSeconds(10), TickFallbackRefresh));
    }


    public ICommand RefreshChangesCommand { get; }

    public ICommand ReadArtifactCommand { get; }

    public ICommand RefreshContextCommand { get; }

    // C2 (GUI-2): artifact paging commands (PLATFORM-2 continuation cursor).

    public ICommand NextArtifactPageCommand { get; }

    public ICommand ReadArtifactTailCommand { get; }


    /// <summary>退出时是否停止由本应用启动的本地宿主（外部启动的不受影响）。</summary>
    public bool StopHostsOnExit
    {
        get => _stopHostsOnExit;
        set
        {
            if (Set(ref _stopHostsOnExit, value))
            {
                UiPreferences.Save(_isInspectorOpen, _inspectorTabIndex, _inspectorWidth, _permissionMode, value);
            }
        }
    }


    private readonly HashSet<string> _autoAnsweredApprovals = new(StringComparer.Ordinal);


    /// <summary>
    /// 0 请求批准 / 1 帮我批准（工作区写入自动允许）/ 2 完全访问（全部自动允许）。
    /// 这是客户端策略：每个请求仍然逐次回执给宿主，不建立任何长期授权。
    /// </summary>
    public int PermissionMode
    {
        get => _permissionMode;
        set
        {
            if (Set(ref _permissionMode, value))
            {
                Raise(nameof(PermissionModeText));
                Raise(nameof(PermissionModeBrush));
                UiPreferences.Save(_isInspectorOpen, _inspectorTabIndex, _inspectorWidth, value);
            }
        }
    }


    private bool _isSettingsPageOpen;

    /// <summary>设置独立页是否打开（侧栏「设置」进入）。</summary>
    public bool IsSettingsPageOpen
    {
        get => _isSettingsPageOpen;
        set => Set(ref _isSettingsPageOpen, value);
    }

    private int _settingsPageIndex;

    /// <summary>设置页分段：0=常用，1=诊断（设计稿 D1）。</summary>
    public int SettingsPageIndex
    {
        get => _settingsPageIndex;
        set
        {
            if (Set(ref _settingsPageIndex, value))
            {
                Raise(nameof(IsGeneralPage));
                Raise(nameof(IsDiagnosticsPage));
            }
        }
    }

    public bool IsGeneralPage => _settingsPageIndex == 0;

    public bool IsDiagnosticsPage => _settingsPageIndex == 1;

    /// <summary>外观选项。切换后需要重启，界面会写明这一点。</summary>
    public IReadOnlyList<string> ThemeModes { get; } = ["深色", "浅色"];

    private int _themeIndex = Infrastructure.AppTheme.IsLight ? 1 : 0;

    public int ThemeIndex
    {
        get => _themeIndex;
        set
        {
            if (Set(ref _themeIndex, value))
            {
                var light = value == 1;
                Infrastructure.UiPreferences.SaveTheme(light ? "light" : "dark");
                // 立即生效：由视图去换字典（VM 不直接依赖 App 类型）。
                ThemeChangeRequested?.Invoke(light);
                // C# 里算好的笔刷不会随字典变化，切换后自己刷一遍。
                RefreshThemeDependentBrushes();
                Raise(nameof(ThemeNote));
            }
        }
    }

    /// <summary>外观切换请求：由视图订阅并执行真正的换字典。</summary>
    internal event Action<bool>? ThemeChangeRequested;

    public string ThemeNote => _themeIndex == 1
        ? "已切换为浅色（立即生效，已记住）。"
        : "已切换为深色（立即生效，已记住）。";

    private bool AutoAllows(PendingApprovalSnapshot entry) => _permissionMode switch
    {
        2 => true,
        1 => entry.Risk == ApprovalRisk.WorkspaceWrite,
        _ => false,
    };


    private int _pendingApprovalCount;


    /// <summary>待审批数量：只反映快照里的 pending 列表，不从事件文字推断。</summary>
    public int PendingApprovalCount
    {
        get => _pendingApprovalCount;
        private set
        {
            if (Set(ref _pendingApprovalCount, value))
            {
                Raise(nameof(HasPendingApprovals));
                Raise(nameof(PendingApprovalText));
                Raise(nameof(HeaderStatusText));
                Raise(nameof(HeaderStatusBrush));
                // 徽章文案由 count 派生：漏了这一条，徽章会"可见但空白"（屏幕上是个空琥珀圆）。
                Raise(nameof(PendingBadgeText));
            }
        }
    }


    public bool HasPendingApprovals => _pendingApprovalCount > 0;

    /// <summary>自检用：驱动待批准数量（正常由快照刷新）。</summary>
    internal void SetPendingApprovalCountForTests(int count) => PendingApprovalCount = count;


    public string PendingApprovalText => $"待审批 {_pendingApprovalCount}";


    /// <summary>新审批出现时请求视图把审批区滚到可见（只影响滚动，不改事实）。</summary>
    public event EventHandler? ApprovalAppeared;


    private bool _isInspectorOpen;

    /// <summary>本机权限审计（最近 200 条），只记录审批应答本身。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ApprovalAuditRow> ApprovalAudit { get; } = [];


    public bool HasApprovalAudit => ApprovalAudit.Count > 0;

    /// <summary>界面上实际渲染的行：受「只看拒绝」筛选影响。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ApprovalAuditRow> AuditRows { get; } = [];

    private bool _auditOnlyDenied;

    /// <summary>
    /// 只看拒绝：审计记录最多 200 条，逐条读不现实；
    /// 拒绝是审计里真正需要复核的那一类（与「日志」页的只看错误一致）。
    /// </summary>
    public bool AuditOnlyDenied
    {
        get => _auditOnlyDenied;
        set
        {
            if (Set(ref _auditOnlyDenied, value))
            {
                ApplyAuditFilter();
            }
        }
    }

    public bool HasAuditRows => AuditRows.Count > 0;

    public string ApprovalAuditText
    {
        get
        {
            var total = ApprovalAudit.Count;
            if (!_auditOnlyDenied)
            {
                return $"共 {total} 条（本机记录）";
            }
            var denied = ApprovalAudit.Count(row => row.Decision.Contains("拒绝", StringComparison.Ordinal));
            return $"只看拒绝：{denied} / {total} 条（本机记录）";
        }
    }

    public string AuditEmptyText => _auditOnlyDenied
        ? "没有拒绝记录。去掉「只看拒绝」可以看到全部应答。"
        : "暂无审批应答记录。手动允许/拒绝与按策略自动允许都会记在这里。";

    private void ApplyAuditFilter()
    {
        var rows = _auditOnlyDenied
            ? ApprovalAudit.Where(row => row.Decision.Contains("拒绝", StringComparison.Ordinal))
            : ApprovalAudit;
        AuditRows.ReplaceWith(rows);
        Raise(nameof(HasAuditRows));
        Raise(nameof(ApprovalAuditText));
        Raise(nameof(AuditEmptyText));
    }


    private void RefreshApprovalAudit()
    {
        var rows = ApprovalAuditStore.Load()
            .Select(entry => new ApprovalAuditRow(
                entry.TimeUtc.ToLocalTime().ToString("MM-dd HH:mm:ss"),
                entry.CallName,
                RiskTextOf(entry.Risk),
                entry.Target,
                entry.Decision,
                entry.Mode));
        ApprovalAudit.ReplaceWith(rows);
        Raise(nameof(HasApprovalAudit));
        ApplyAuditFilter();
    }


    /// <summary>手动应答：先记审计再回执，失败也会留下记录。</summary>
    private async Task RespondApprovalAudited(string requestId, ApprovalDecision decision)
    {
        _approvalRows.TryGetValue(requestId, out var row);
        RecordApprovalAudit(
            requestId,
            row?.CallName ?? "未知工具",
            row?.RiskText ?? "未知",
            row?.TargetText ?? string.Empty,
            decision,
            "手动");
        await RespondApprovalAsync(requestId, decision);
    }


    /// <summary>记录一次审批应答：本机审计，不是授权来源。</summary>
    private void RecordApprovalAudit(
        string requestId, string callName, string risk, string target,
        ApprovalDecision decision, string mode)
    {
        ApprovalAuditStore.Append(new ApprovalAuditStore.Entry(
            DateTime.UtcNow,
            requestId,
            callName,
            risk,
            target,
            decision == ApprovalDecision.Allow ? "允许一次" : "拒绝",
            mode));
        RefreshApprovalAudit();
    }


    /// <summary>清除本机权限审计（不影响宿主已生效的应答）。</summary>
    public void ClearApprovalAudit()
    {
        ApprovalAuditStore.Clear();
        RefreshApprovalAudit();
        AppendLog("已清除本机权限审计。");
    }



    /// <summary>停止本应用启动的所有本地宿主；外部启动的不受影响。</summary>
    public int StopLocalHosts()
    {
        var stopped = AgentHostLauncher.StopStartedHosts();
        RefreshLocalHostText();
        AppendLog($"已停止 {stopped} 个本地宿主（外部启动的未处理）。");
        return stopped;
    }


    /// <summary>清空当前项目的本机历史索引（回放缓存保留，可单独清）。</summary>
    public void ClearCurrentProjectHistory()
    {
        ProjectHistoryStore.Forget(_workspaceRoot);
        RefreshLocalHistory();
        RefreshProjectHistory();
        AppendLog("已清空当前项目的本机历史索引；服务端事实不变。");
    }


    /// <summary>
    /// 清理没有本机备注的历史条目：第一次点击只上膛，第二次才执行。
    /// 这是本机索引操作，回放缓存与服务端任务都不受影响。
    /// </summary>
    public int PruneHistoryWithoutNote()
    {
        if (!_pruneArmed)
        {
            _pruneArmed = true;
            Raise(nameof(PruneButtonText));
            Raise(nameof(PruneButtonBrush));
            return -1;
        }

        _pruneArmed = false;
        Raise(nameof(PruneButtonText));
        Raise(nameof(PruneButtonBrush));
        var removed = ProjectHistoryStore.PruneWithoutNote();
        RefreshLocalHistory();
        RefreshProjectHistory();
        RefreshRecentProjects();
        AppendLog(removed == 0
            ? "清理无备注历史：没有可清理的条目。"
            : $"清理无备注历史：移除 {removed} 条本机索引（回放缓存与服务端任务未改动）。");
        return removed;
    }


    /// <summary>从本机移除一条历史对话（索引 + 回放缓存），不影响服务端任务。</summary>
    public void RemoveLocalHistoryEntry(string taskId)
    {
        ProjectHistoryStore.ForgetConversation(_workspaceRoot, taskId);
        var thread = ThreadStore.ForTask(taskId);
        var key = thread?.ThreadId ?? taskId;
        TranscriptStore.Clear(key);
        if (thread is not null)
        {
            ThreadStore.Remove(thread.ThreadId);
        }
        if (string.Equals(key, _transcriptTaskId, StringComparison.Ordinal))
        {
            Transcript.Clear();
            _activeThreadId = null;
            _transcriptTaskId = null;
            ExitReplayOnly();
            AfterTranscriptAppend();
        }
        RefreshLocalHistory();
        RefreshProjectHistory();
        AppendLog($"已从本机移除历史对话 {taskId}（服务端事实不变）。");
    }


    /// <summary>清空本机对话数据：回放缓存、项目历史索引、任务观察索引。</summary>
    public void ClearLocalData()
    {
        TranscriptStore.ClearAll();
        ProjectHistoryStore.ForgetAll();
        TaskObservationStore.Clear();
        Transcript.Clear();
        _transcriptTaskId = null;
        ExitReplayOnly();
        RefreshLocalHistory();
        RefreshProjectHistory();
        AfterTranscriptAppend();
        AppendLog("已清空本机对话数据（回放、项目历史、观察索引）；服务端任务不受影响。");
    }


    private int _inspectorTabIndex;

    private double _inspectorWidth = 400;


    /// <summary>抽屉宽度的上下限：拖拽时按这两个值夹紧。</summary>
    public const double MinInspectorWidth = 320;

    public const double MaxInspectorWidth = 760;


    /// <summary>默认/复位宽度。</summary>
    public const double DefaultInspectorWidth = 460;


    /// <summary>
    /// 抽屉宽度（320–760）。拖动过程中只改视图，不写盘——
    /// 指针每移动一次就 Save 会造成大量无意义的偏好写入。
    /// </summary>
    public double InspectorWidth
    {
        get => _inspectorWidth;
        private set => Set(ref _inspectorWidth, Math.Clamp(value, MinInspectorWidth, MaxInspectorWidth));
    }


    /// <summary>拖拽中更新宽度（不落盘）。</summary>
    public void SetInspectorWidthWhileDragging(double width) => InspectorWidth = width;


    /// <summary>拖拽结束后把最终宽度写进偏好。</summary>
    public void PersistInspectorWidth() =>
        UiPreferences.Save(_isInspectorOpen, _inspectorTabIndex, _inspectorWidth, _permissionMode);


    /// <summary>双击手柄：回到默认宽度并记忆。</summary>
    public void ResetInspectorWidth()
    {
        InspectorWidth = DefaultInspectorWidth;
        PersistInspectorWidth();
    }


    /// <summary>在 320 / 400 / 460 之间循环，纯视图偏好。</summary>
    public void CycleInspectorWidth()
    {
        InspectorWidth = _inspectorWidth switch
        {
            < 380 => 400,
            < 440 => 460,
            _ => 320,
        };
        PersistInspectorWidth();
    }


    /// <summary>右侧检查抽屉是否展开（纯视图状态，不影响运行时）。</summary>
    public bool IsInspectorOpen
    {
        get => _isInspectorOpen;
        set
        {
            if (!Set(ref _isInspectorOpen, value))
            {
                return;
            }
            // 打开抽屉时也要检查对话区还够不够宽：窄窗口里点「▥」曾把对话区压到 16px
            // （尺寸变化时才检查是不够的——打开动作本身就是一次布局变化）。
            if (value)
            {
                EnsureTranscriptRoomForInspector();
            }
            UiPreferences.Save(value, _inspectorTabIndex, _inspectorWidth, _permissionMode);
        }
    }

    /// <summary>记录最近一次窗口宽度，供"打开抽屉"时复用让位判断。</summary>
    internal double LastWindowWidth { get; private set; }

    /// <summary>
    /// 打开抽屉后如果对话区不足 MinTranscriptWidth，先把侧栏让出来。
    /// 只让侧栏（导航可随时用「☰」收回），不动导轨；仍不足就如实保留，不假装放得下。
    /// </summary>
    private void EnsureTranscriptRoomForInspector()
    {
        if (LastWindowWidth <= 0 || IsSidebarCollapsed)
        {
            return;
        }
        var rail = IsRailVisible ? 56 : 0;
        var available = LastWindowWidth - rail - 268 - _inspectorWidth;
        if (available >= MinTranscriptWidth)
        {
            return;
        }
        IsSidebarCollapsed = true;
        _autoCollapsedSidebar = true;
        AppendLog("窗口偏窄：打开检查抽屉时已自动收起侧栏（对话区优先）。");
    }


    /// <summary>对话区至少要留出的宽度：低于这个值就不该再挤它。</summary>
    internal const double MinTranscriptWidth = 420;

    /// <summary>
    /// 窄窗口下按顺序让位：抽屉 → 侧栏 → 导轨，直到对话区够宽或无可再让。
    /// 只在尺寸变化时触发，**只收起不自动展开**，也不写偏好——
    /// 用户自己打开的抽屉不该被程序反复干预，上次的选择也不该被覆盖。
    /// </summary>
    // 记录「是被窄窗口自动收起的」，用于窗口变宽时只恢复这些。
    private bool _autoCollapsedSidebar;
    private bool _autoCollapsedInspector;

    /// <summary>
    /// 窄窗口收敛：**只自动让出检查抽屉**。
    ///
    /// 侧栏与导轨是主界面导航，被程序收拾掉太意外（也容易在启动瞬态里被误收），
    /// 所以留给用户自己用「☰」「⌂」控制。
    /// 抽屉是次要面板，窄窗口下先让位；变宽后只恢复我们自己收起的那个。
    /// </summary>
    internal void FitToWindowWidth(double windowWidth)
    {
        LastWindowWidth = windowWidth;
        var wantInspector = _isInspectorOpen || _autoCollapsedInspector;
        var sidebar = IsSidebarCollapsed ? 0 : 268;
        var rail = IsRailVisible ? 56 : 0;

        var showInspector = wantInspector
            && windowWidth - rail - sidebar - _inspectorWidth >= MinTranscriptWidth;

        if (showInspector != _isInspectorOpen)
        {
            Set(ref _isInspectorOpen, showInspector, nameof(IsInspectorOpen));
            AppendLog(showInspector
                ? "窗口变宽，已恢复检查抽屉。"
                : "窗口偏窄，已自动收起检查抽屉（对话区优先）；再点「▥」可以打开。");
        }
        _autoCollapsedInspector = wantInspector && !showInspector;
        // 侧栏同理，但阈值按「对话区还够不够宽」算，而不是写死 980：
        // 900 宽时侧栏其实放得下（能留 576），以前一律收起太粗。
        var sidebarVisible = !IsSidebarCollapsed || _autoCollapsedSidebar;
        var roomWithoutSidebar = windowWidth - (IsRailVisible ? 56 : 0) - 268;
        var shouldCollapseSidebar = sidebarVisible && roomWithoutSidebar < MinTranscriptWidth;
        if (shouldCollapseSidebar && !IsSidebarCollapsed)
        {
            IsSidebarCollapsed = true;
            AppendLog("窗口偏窄，已自动收起侧栏（对话区优先）；顶栏「☰」可以展开。");
        }
        else if (!shouldCollapseSidebar && IsSidebarCollapsed && _autoCollapsedSidebar)
        {
            IsSidebarCollapsed = false;
            AppendLog("窗口变宽，已恢复侧栏。");
        }
        _autoCollapsedSidebar = shouldCollapseSidebar || (IsSidebarCollapsed && _autoCollapsedSidebar);
    }

    /// <summary>抽屉里的选中页；0 详情 / 1 变更 / 2 工件 / 3 日志 / 4 Context / 5 状态。</summary>
    public int InspectorTabIndex
    {
        get => _inspectorTabIndex;
        set
        {
            if (!Set(ref _inspectorTabIndex, value))
            {
                return;
            }

            UiPreferences.Save(_isInspectorOpen, value, _inspectorWidth, _permissionMode);
            // 打开只读页时按需拉一次；失败只写日志，不改变任何服务端事实。
            if (IsConnected)
            {
                if (value == 1 && RefreshChangesCommand.CanExecute(null))
                {
                    RefreshChangesCommand.Execute(null);
                }
                else if (value == 4 && RefreshContextCommand.CanExecute(null))
                {
                    RefreshContextCommand.Execute(null);
                }
            }
        }
    }


    private void ClearLocalReplay()
    {
        TranscriptStore.ClearAll();
        CloseUnconfirmedVerificationRows();
        Transcript.Clear();
        _activeAssistantRow = null;
        _activeToolRow = null;
        var goal = (_focusGoal ?? string.Empty).Trim();
        if (goal.Length > 0)
        {
            Transcript.Insert(0, new UserMessageRow { Text = goal });
        }
        AfterTranscriptAppend();
        AppendLog("已清空本地对话回放；服务端任务与 Core 事实不受影响。");
        if (IsConnected)
        {
            // 视图依据变了，重新对齐一次服务端快照；失败只进日志，不改状态。
            RefreshCommand.Execute(null);
        }
    }


    /// <summary>只清某个任务的本机回放；当前正在看的任务会保留一行目标作为占位。</summary>
    public void ClearTaskReplay(string taskId)
    {
        // 对话缓存按线程保存：清掉整个线程的回放，而不是单个任务的文件。
        var thread = ThreadStore.ForTask(taskId);
        var key = thread?.ThreadId ?? taskId;
        TranscriptStore.Clear(key);
        if (thread is not null)
        {
            ThreadStore.Remove(thread.ThreadId);
        }
        if (string.Equals(key, _transcriptTaskId, StringComparison.Ordinal))
        {
            Transcript.Clear();
            _activeThreadId = null;
            _transcriptTaskId = null;
            var goal = (_focusGoal ?? string.Empty).Trim();
            if (goal.Length > 0)
            {
                Transcript.Insert(0, new UserMessageRow { Text = goal });
            }
            AfterTranscriptAppend();
        }
        AppendLog($"已清空任务 {taskId} 的本机回放；服务端事实不受影响。");
    }



    private void RebuildTaskList()
    {
        var rows = _snapshotTasks
            .Take(MaxRenderedTasks)
            .Select(task => TaskItemViewModel.From(
                task,
                task.TaskId == _focusTaskId,
                Infrastructure.TimeText.Later(TranscriptStore.GetLastActivity(task.TaskId), TaskObservationStore.LastSeen(task.TaskId))));
        var materialized = rows.ToList();
        Tasks.ReplaceWith(materialized);


        // 已连接但没有选中任务时，详情页应该说“未选择”，而不是沿用断开态的措辞。
        if (IsConnected && _selectedTask is null)
        {
            TaskDetailText = "任务详情：未选择任务（unavailable）。";
        }

        // 保持/对齐选择：优先已选任务，其次焦点任务。列表行每次快照都会重建，
        // 同一 task id 只更新绑定实例、不重复触发详情读取；只有从无到有时才读。
        var desiredId = _selectedTask?.TaskId ?? _focusTaskId;
        if (desiredId is not null
            && Tasks.FirstOrDefault(task => task.TaskId == desiredId) is { } matching)
        {
            if (string.Equals(_selectedTask?.TaskId, matching.TaskId, StringComparison.Ordinal))
            {
                _selectedTask = matching;
                Raise(nameof(SelectedTask));
            }
            else
            {
                SelectedTask = matching;
            }
        }
        if (_pendingSelectTaskId is { } pending)
        {
            if (_snapshotTasks.Any(task => task.TaskId == pending))
            {
                if (Tasks.FirstOrDefault(row => row.TaskId == pending) is { } row)
                {
                    SelectedTask = row;
                }
                _pendingSelectTaskId = null;
            }
            else if (IsConnected && _snapshotTasks.Count >= 0 && _workspaceRoot.Length > 0)
            {
                // 目标项目已连接但快照里没有该任务：退回本机回放，并声明它不是当前状态。
                ShowReplayOnly(pending);
                _pendingSelectTaskId = null;
            }
        }
        RefreshLocalHistory();
        RefreshProjectHistory();
        Raise(nameof(StatusSummary));
    }

    public ObservableCollection<ApprovalItemViewModel> Approvals { get; } = [];

    // C3 review state (B3 read-only routes). All reads are observation-only;
    // every panel starts and resets to an explicit "unavailable".

    public ObservableCollection<ChangeRowViewModel> Changes { get; } = [];


    /// <summary>按文件聚合后的变更（变更页渲染用）。</summary>
    public ObservableCollection<ChangeGroupViewModel> ChangeGroups { get; } = [];

    private ChangeRowViewModel? _selectedChange;

    /// <summary>变更页右侧当前选中的变更（左列表 / 右 diff 分栏）。</summary>
    public ChangeRowViewModel? SelectedChange
    {
        get => _selectedChange;
        private set
        {
            if (Set(ref _selectedChange, value))
            {
                Raise(nameof(HasSelectedChange));
            }
        }
    }

    public bool HasSelectedChange => _selectedChange is not null;

    /// <summary>选中一条变更；首次选中时按需读取 diff（与行内展开共用同一条加载路径）。</summary>
    internal async Task SelectChangeAsync(ChangeRowViewModel row)
    {
        SelectedChange = row;
        if (!row.IsDiffLoaded)
        {
            await ToggleChangeDiffAsync(row).ConfigureAwait(true);
        }
    }

    /// <summary>自检用：只设置选中项，不触发读取。</summary>
    internal void SelectChangeForTests(ChangeRowViewModel row) => SelectedChange = row;

    public ObservableCollection<ContextItemRowViewModel> ContextItems { get; } = [];


    /// <summary>C3: the currently selected task; selecting one loads its full
    /// anchor card over the B3 task-detail read. Selection itself is
    /// observation — nothing is submitted or continued by clicking a row.</summary>
    public TaskItemViewModel? SelectedTask
    {
        get => _selectedTask;
        set
        {
            if (Set(ref _selectedTask, value))
            {
                // F07: every selection change (including to null) advances the
                // ordinal, so a detail read still in flight for the previous
                // selection is retired and can never paint this one's panel.
                var selection = Interlocked.Increment(ref _selectionSequence);
                if (value is not null)
                {
                    _ = LoadTaskDetailAsync(value.TaskId, selection);
                }
            }
        }
    }


    /// <summary>C3: the task-detail panel's honest text — "unavailable" until
    /// a typed <c>work.task_detail</c> read lands, then the anchor card's own
    /// fields (plan/open loops are the task anchor's projection, never
    /// reconstructed from event prose).</summary>
    public string TaskDetailText { get => _taskDetailText; private set => Set(ref _taskDetailText, value); }


    /// <summary>C3: status line of the change journal panel.</summary>
    public string ChangesStatusText { get => _changesStatusText; private set => Set(ref _changesStatusText, value); }


    /// <summary>C3: artifact reference input; read with
    /// <see cref="ReadArtifactCommand"/>.</summary>
    public string ArtifactReference
    {
        get => _artifactReference;
        set
        {
            if (Set(ref _artifactReference, value))
            {
                AsyncCommands.RaiseCanExecute();
            }
        }
    }


    /// <summary>C3: the artifact panel's honest text — decoded bounded body
    /// plus the size/truncated facts the server returned; "unavailable"
    /// before any read.</summary>
    public string ArtifactText { get => _artifactText; private set => Set(ref _artifactText, value); }


    /// <summary>结构化摘要：引用 / 大小 / 窗口范围 / 是否到末尾。</summary>
    public string ArtifactSummary { get => _artifactSummary; private set => Set(ref _artifactSummary, value); }


    /// <summary>大小与已读窗口区间。</summary>
    public string ArtifactSizeText { get => _artifactSizeText; private set => Set(ref _artifactSizeText, value); }


    /// <summary>正文（只显示服务端有界返回的字节解码结果）。</summary>
    public string ArtifactBody => _artifactBody;

    /// <summary>工件正文按行拆开（带行号），供 ItemsControl 渲染。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ArtifactLineViewModel> ArtifactLines { get; } = [];

    /// <summary>自检用：直接设置工件正文并重建行号。</summary>
    internal void SetArtifactBodyForTests(string body)
    {
        _artifactBody = body;
        RebuildArtifactLines();
        Raise(nameof(ArtifactBody));
        Raise(nameof(HasArtifactBody));
    }

    private void RebuildArtifactLines()
    {
        ArtifactLines.Clear();
        var lines = _artifactBody.Replace("\r\n", "\n", StringComparison.Ordinal).Split('\n');
        for (var i = 0; i < lines.Length; i++)
        {
            ArtifactLines.Add(new ArtifactLineViewModel(i + 1, lines[i]));
        }
    }


    /// <summary>还有后续页时给出下一页起点，否则说明已到末尾。</summary>
    public string ArtifactNextText => ArtifactNextOffset is { } next
        ? $"还有后续 · 下一页从字节 {next} 开始"
        : "已到文件末尾（eof）";


    /// <summary>C2 (GUI-2): the server's continuation cursor for the current
    /// artifact session — null once the last read reached eof (and before any
    /// read). Drives the「下一页」command's availability.</summary>
    private ulong? _artifactNextOffset;


    public ulong? ArtifactNextOffset
    {
        get => _artifactNextOffset;
        private set
        {
            if (Set(ref _artifactNextOffset, value))
            {
                RebuildArtifactLines();
        Raise(nameof(ArtifactNextText));
            }
        }
    }


    /// <summary>C3: status line of the read-only context panel.</summary>
    public string ContextStatusText { get => _contextStatusText; private set => Set(ref _contextStatusText, value); }


    private void CloseToolRow(
        ToolCallRow row,
        ToolGroupRow? group,
        bool failed,
        string state,
        string detail,
        string modelContent = "",
        string artifactRef = "",
        string editStat = "")
    {
        row.State = state;
        row.IsFailed = failed;
        if (detail.Length > 0)
        {
            row.Detail = detail;
        }
        // 正文/工件/增量都来自 host 的类型化输出，缺失就保持空，不补造。
        if (modelContent.Length > 0)
        {
            row.ModelContent = modelContent;
        }
        if (artifactRef.Length > 0)
        {
            row.ArtifactRef = artifactRef;
        }
        if (editStat.Length > 0)
        {
            row.EditStat = editStat;
        }
        if (ReferenceEquals(_activeToolRow, row))
        {
            _activeToolRow = null;
        }
        group?.Refresh();
        TranscriptChanged?.Invoke(this, EventArgs.Empty);
        ScheduleTranscriptSave();
    }



    /// <summary>Pending-approval rows currently held (drill observation).</summary>
    internal IReadOnlyCollection<string> PendingApprovalRequestIdsForTests => _approvalRows.Keys.ToList();


    /// <summary>Integration drill seam: the real approval-answer path.</summary>
    internal Task RespondApprovalForTestsAsync(string requestId, ApprovalDecision decision) =>
        RespondApprovalAsync(requestId, decision);


    /// <summary>C3 drill seam: the task-detail read path a selection triggers.
    /// F07: it runs under the CURRENT selection ordinal, exactly like a real
    /// selection, so era/selection fencing is exercised as production does.</summary>
    internal Task LoadTaskDetailForTestsAsync(string taskId) =>
        LoadTaskDetailAsync(taskId, Volatile.Read(ref _selectionSequence));


    /// <summary>C3 drill seam: the change-journal read path.</summary>
    internal Task RefreshChangesForTestsAsync() => RefreshChangesAsync();


    /// <summary>C3 drill seam: the artifact read path.</summary>
    internal Task ReadArtifactForTestsAsync(string reference)
    {
        ArtifactReference = reference;
        return ReadArtifactAsync();
    }


    /// <summary>C2 drill seam: the paging continuation path.</summary>
    internal Task ReadNextArtifactPageForTestsAsync() => ReadNextArtifactPageAsync();


    /// <summary>C2 drill seam: the tail-jump path.</summary>
    internal Task ReadArtifactTailForTestsAsync() => ReadArtifactTailAsync();


    /// <summary>C3 drill seam: the read-only context read path.</summary>
    internal Task RefreshContextForTestsAsync() => RefreshContextAsync();


    /// <summary>C2 drill seam: writes through the bounded log path.</summary>
    internal void AppendLogForTests(string line) => AppendLog(line);


    private void AppendLog(string line)
    {
        lock (_logGate)
        {
            LogText = AppendBoundedLine(_logBuilder, line);
            // 结构化日志行：只做等级着色与过滤，文本本身仍是本机日志原文。
            _allLogLines.Add(line);
            if (_allLogLines.Count > MaxOutputLines)
            {
                _allLogLines.RemoveRange(0, _allLogLines.Count - MaxOutputLines);
            }
            RebuildVisibleLog();
        }
    }


    private readonly object _logGate = new();
    private readonly List<string> _allLogLines = [];


    /// <summary>可见日志行（按「只看错误与警告」过滤后的投影）。</summary>
    public System.Collections.ObjectModel.ObservableCollection<LogLine> LogLines { get; } = [];


    private bool _logErrorsOnly;


    /// <summary>只看错误与警告：纯视图过滤，不改变日志内容。</summary>
    public bool LogErrorsOnly
    {
        get => _logErrorsOnly;
        set
        {
            lock (_logGate)
            {
                if (Set(ref _logErrorsOnly, value))
                {
                    RebuildVisibleLog();
                }
            }
        }
    }


    private void RebuildVisibleLog()
    {
        var rows = _allLogLines
            .Where(line => !_logErrorsOnly || LogLine.Classify(line) != LogLevel.Info)
            .Select(line => new LogLine { Text = line })
            .ToArray();
        LogLines.ReplaceWith(rows);
        Raise(nameof(HasVisibleLog));
    }


    /// <summary>过滤后是否还有内容，用于空态提示。</summary>
    public bool HasVisibleLog => LogLines.Count > 0;


    /// <summary>The real-host connection path, shared by production connect
    /// and the restore-walkthrough drill seam: one resumable session whose
    /// resync/loss facts drive the banner, the event pump, and the first
    /// snapshot. A failed first snapshot leaves no task facts behind.</summary>
    private async Task ConnectResumableSessionAsync(Func<Task<Stream>> connectFactory)
    {
        var session = new ResumableSession(connectFactory);
        session.Resynced += snapshot => _ui.Post(() =>
        {
            if (!ReferenceEquals(_connection, session))
            {
                return; // the session was replaced or disconnected meanwhile
            }
            _reconnectFailures = 0; // a successful rebuild ends the loss streak
            NotifyTransient("已从快照重建（重连）。挂起的审批以服务器快照为准，不会自动通过。");
            ApplySnapshot(snapshot);
        WorkspaceRoot = snapshot.WorkspaceRoot;
        TaskObservationStore.Touch(
            snapshot.Tasks.Select(task => task.TaskId),
            snapshot.Focus?.TaskId);
        ProjectHistoryStore.Record(
            _workspaceRoot,
            snapshot.Tasks.Select(task => (task.TaskId, task.Goal, task.Status.ToString())),
            DateTime.UtcNow);
        RefreshRecentProjects();
        RefreshProjectHistory();
        LastRefreshText = $"快照刷新 {DateTime.Now:HH:mm:ss}";

        // 重连后抽屉里可能还留着断开态的旧文案：命中时按当前页补拉一次。
        if (InspectorTabIndex == 1 && ChangesStatusText.Contains("未连接", StringComparison.Ordinal))
        {
            RefreshChangesCommand.Execute(null);
        }
        else if (InspectorTabIndex == 4 && ContextStatusText.Contains("未连接", StringComparison.Ordinal))
        {
            RefreshContextCommand.Execute(null);
        }
            // R13: a session-level overflow completed the previous event stream;
            // this reconnect rebuilt it. If the earlier pump had ended (overflow
            // or stream fault), restart it on the rebuilt stream so new events
            // reach the UI again — the bounded drain keeps at most one callback
            // in flight regardless.
            if (Volatile.Read(ref _pumpRunning) == 0)
            {
                StartEventPump(session);
            }
        });
        session.ConnectionLost += failure => _ui.Post(() =>
        {
            if (!ReferenceEquals(_connection, session))
            {
                return; // not the live connection anymore; nothing to announce
            }
            _reconnectFailures++;
            NotifyTransient(_reconnectFailures == 1
                ? "连接丢失。挂起的审批不会自动通过；正在重连并从快照重建。"
                : $"连接丢失：已观测到 {_reconnectFailures} 次连接失败（最近：{BoundBannerDetail(failure.Message)}）。"
                    + "宿主可能已停止；宿主恢复后将自动从快照重建。挂起的审批不会自动通过。");
            AppendLog($"连接丢失：{failure.Message}");
        });
        _connection = session;
        Interlocked.Increment(ref _generation);
        IsConnected = true;
        AppendLog($"已连接：{TransportLabels[TransportIndex]} / {Endpoint}");
        StartEventPump(session);
        var generation = Volatile.Read(ref _generation);
        WorkSnapshotResponse first;
        try
        {
            first = await session.SnapshotAsync(_lifetime.Token);
        }
        catch (Exception failure)
        {
            AppendLog($"握手失败：{failure.Message}。未建立任何任务事实，可重试连接。");
            await DisconnectCoreAsync();
            return;
        }
        if (generation != Volatile.Read(ref _generation) || !ReferenceEquals(_connection, session))
        {
            return; // a newer connection era owns the view now
        }
        ApplySnapshot(first);
    }


    /// <summary>N4: one background consumer reads the typed event stream of
    /// the connected session and merges its work onto the UI thread. The
    /// client's bounded queue already protects approval/terminal facts; the
    /// pump only renders and refreshes, it never drops facts.</summary>
    /// <summary>事件泵是否在跑（1=在跑）。重连/重建时用它判断要不要续泵。</summary>
    private int _pumpRunning;


    private async Task PumpEventsAsync(IAgentConnection connection, DeltaCoalescer coalescer, CancellationToken token)
    {
        var cursor = new StreamCursor();
        Interlocked.Exchange(ref _pumpRunning, 1);
        try
        {
            while (!token.IsCancellationRequested)
            {
                // 每轮重新读取 Events：会话在溢出重建时会换一条新的队列，
                // 而旧队列会被「干净关闭」。以前泵阻塞在旧队列上，醒来看到
                // 结束就退出，于是再也没有事件——但连接看起来还是好的。
                var events = connection.Events;
                try
                {
                    while (await events.WaitToReadAsync(token).ConfigureAwait(false))
                    {
                        while (events.TryRead(out var notification))
                        {
                            if (token.IsCancellationRequested)
                            {
                                return;
                            }
                            Interlocked.Increment(ref SelfCheckPumpConsumed);
                            RelayToUi(connection, notification, coalescer, cursor);
                        }
                    }
                }
                catch (OperationCanceledException)
                {
                    // Window closed / disconnected: the pump ends quietly.
                    return;
                }

                if (token.IsCancellationRequested)
                {
                    return;
                }
                // 这条流结束了。如果会话已经换了新队列，就直接接着泵新的那条
                // （这是溢出重建的正常路径，不需要重连）。
                await Task.Delay(50, token).ConfigureAwait(false);
                if (!ReferenceEquals(events, connection.Events))
                {
                    continue;
                }
                break; // 同一条队列结束：真的没有后续事件了
            }
        }
        catch (OperationCanceledException)
        {
            return;
        }
        catch (Exception failure)
        {
            _ui.Post(() =>
            {
                // 只有「当前这一代连接」的泵才有资格宣布事件流结束：
                // 被替换的旧会话也会让它的队列干净关闭，那是正常的退役，
                // 不是当前会话出问题。
                if (!ReferenceEquals(_connection, connection))
                {
                    return;
                }
                AppendLog($"事件流结束：{failure.Message}。请从快照重建；挂起的审批不会自动通过。");
            });
            return;
        }
        // 走到这里说明事件通道被正常关闭（没有异常）。这条路径以前完全静默，
        // 于是「顶栏已连接 + 画面不再更新」没有任何解释。现在明确记账。
        if (!token.IsCancellationRequested)
        {
            _ui.Post(() =>
            {
                if (!ReferenceEquals(_connection, connection))
                {
                    // 旧世代的泵退役：不改变当前界面状态。
                    return;
                }
                IsEventStreamEnded = true;
                if (_streamEndRebuilds >= MaxStreamEndRebuilds)
                {
                    AppendLog("事件流反复结束，已停止自动重建。请手动刷新或重连；"
                        + "界面上的状态停留在最后一次快照。");
                    ScheduleSnapshotRefresh();
                    return;
                }
                _streamEndRebuilds++;
                AppendLog($"事件流已关闭（第 {_streamEndRebuilds} 次）。正在重建连接以恢复实时事件。");
                // 通道已被干净关闭、无法复用：必须重建会话，否则永远不会再有新事件。
                _ = RebuildAfterStreamEndAsync();
            });
        }
    }


    private void RelayToUi(IAgentConnection connection, WorkEventNotification notification, DeltaCoalescer coalescer, StreamCursor cursor)
    {
        Interlocked.Increment(ref SelfCheckRelayed);
        if (!notification.IsLiveOnlyProgress)
        {
            // State is recovered by the snapshot, decoupled from the render.
            ScheduleSnapshotRefresh();
        }
        if (!ReferenceEquals(connection, _connection)) return;
        var data = notification.Envelope.Event;
        if (notification.EventType == "model_started")
        {
            cursor.Current = Identity(notification);
            cursor.Typed |= cursor.Current is not null;
        }
        if (notification.EventType == "turn_cancelled")
        {
            if (TryEventString(data, "turn_id", out var cancelled)
                && cursor.Current is { } live && live.Turn != cancelled) return;
            cursor.Current = null;
        }
        if (notification.EventType is "turn_completed" or "turn_failed")
            cursor.Current = null;
        if (notification.EventType == "model_delta")
        {
            var identity = Identity(notification);
            if ((cursor.Typed || identity is not null) && (identity is null || identity != cursor.Current)) return;
            if (TryEventString(notification.Envelope.Event, "delta", out var delta) && delta.Length > 0)
            {
                coalescer.Append(delta);
            }
            return;
        }
        coalescer.Flush();
        var shedCostFact = false;
        lock (_handoffGate)
        {
            if (!ReferenceEquals(connection, _connection)) return;
            if (_pendingUiEvents.Count >= MaxPendingUiItems)
            {
                // COST-9 (R3-14): a shed render row's COST FACTS are
                // accumulated before the row leaves the bounded queue — the
                // totals stay exact even though the log rendering is lossy.
                // Rendering is a read-only projection of these accumulators,
                // never their authority.
                var shed = _pendingUiEvents[0].Item;
                _queuedDeltaChars -= _pendingUiEvents[0].Before.Length;
                _pendingUiEvents.RemoveAt(0);
                _costRenderRowsShed++;
                AccumulateCostFactFromShedRow(shed);
                shedCostFact = true;
            }
            var before = _pendingUiDelta.ToString();
            _pendingUiDelta.Clear();
            _queuedDeltaChars += before.Length;
            _pendingUiEvents.Add(new UiEvent(connection, notification, before));
            if (!_uiDrainPosted)
            {
                _uiDrainPosted = true;
                _ui.Post(DrainPendingUiEvents);
            }
        }
        if (shedCostFact)
        {
            // The accumulators changed off the UI thread: refresh the
            // summary projection through the dispatcher.
            _ui.Post(() => { CostSummaryText = BuildCostSummaryText(); Raise(nameof(ContextUsageText)); });
        }
    }


    /// <summary>
    /// R14: the single UI-side drain. Runs on the UI thread in stream order;
    /// flushes pending delta text through the existing bounded
    /// <see cref="AppendOutput"/> and renders each pending event, then
    /// re-posts only if new work arrived while draining (otherwise it clears
    /// the posted flag). At most one such callback exists at a time.
    /// </summary>
    private static StreamIdentity? Identity(WorkEventNotification notification)
    {
        var data = notification.Envelope.Event;
        return TryEventString(data, "turn_id", out var turn)
            && TryEventString(data, "operation_id", out var op)
            && data.TryGetProperty("generation", out var value) && value.TryGetUInt64(out var generation)
            ? new StreamIdentity(notification.Envelope.RunId, turn, op, generation) : null;
    }

    private void DrainPendingUiEvents()
    {
        string deltaText;
        List<UiEvent> batch;
        IAgentConnection? deltaEra;
        lock (_handoffGate)
        {
            deltaText = _pendingUiDelta.ToString();
            _pendingUiDelta = new StringBuilder();
            batch = _pendingUiEvents;
            deltaEra = _deltaEraConnection;
            _queuedDeltaChars = 0;
            _pendingUiEvents = new List<UiEvent>();
        }
        // F07: the pending buffered work is ERA-SCOPED. DisconnectCoreAsync
        // clears both buffers, so anything captured here belongs to a live
        // handoff; the per-event loop re-checks the connection instance anyway,
        // and each delta already carries its own connection stamp when queued
        // (see EnqueueDeltaForUi), so a retired era's prose can never paint the
        // new session's output panel.
        try
        {
            foreach (var (connection, notification, before) in batch)
            {
                if (!ReferenceEquals(connection, _connection)) continue;
                if (before.Length > 0)
                {
                    AppendOutput(before);
                    AppendAssistantDelta(before);
                }
                // 单条事件渲染失败不能杀死整条排空链：以前这里没有 try，
                // 一次异常就让 _uiDrainPosted 永远停在 true，之后所有事件都不再上屏
                // ——界面看起来「已连接」但完全冻结。
                try
                {
                    HandleEvent(connection, notification);
                }
                catch (Exception failure)
                {
                    AppendLog($"[{notification.Envelope.Seq}] 事件渲染失败：{failure.Message}");
                }
            }
            if (deltaText.Length > 0 && ReferenceEquals(deltaEra, _connection) && deltaEra is not null)
            {
                AppendOutput(deltaText);
                AppendAssistantDelta(deltaText);
            }
        }
        finally
        {
            // 无论成功失败都要把「已投递」标记收回来，否则排空链会断掉。
            lock (_handoffGate)
            {
                if (_pendingUiDelta.Length > 0 || _pendingUiEvents.Count > 0)
                {
                    // Work arrived (and was buffered) while we drained: keep a
                    // drain posted rather than let the buffer sit idle.
                    _ui.Post(DrainPendingUiEvents);
                }
                else
                {
                    _uiDrainPosted = false;
                }
            }
        }
    }


    /// <summary>Renders one typed notification. Dispatch is by the event's
    /// type tag only — the GUI never parses tool output or event prose into
    /// state; state comes from snapshots.</summary>
    private void HandleEvent(IAgentConnection connection, WorkEventNotification notification)
    {
        Interlocked.Increment(ref SelfCheckHandled);
        if (_lifetime.IsCancellationRequested
            || !ReferenceEquals(_connection, connection))
        {
            return; // a previous connection era's leftover; drop it
        }
        var envelope = notification.Envelope;
        switch (notification.EventType)
        {
            case "assistant_message":
                // 同一回合内相邻的助手文本合并成一条，只在工具调用或回合结束时断开，
                // 避免长回合被拆成一串只带时间头的碎片。
                AppendLog($"[{envelope.Seq}] assistant 消息已入账。");
                break;
            case "user_message_accepted":
            {
                // 同一条输入的 lifecycle 会走 queued → applied → consumed → archived；
                // 用 input_id 找回原来那行提示原地更新，而不是追加四条。
                TryEventString(envelope.Event, "lifecycle", out var lifecycle);
                TryEventString(envelope.Event, "input_id", out var inputId);
                // 目标输入和 steer 的 authority 都是 user_steering，靠 causal_parent
                // 区分：只有 steer（纠偏）才有父输入，初始目标没有。
                TryEventString(envelope.Event, "causal_parent", out var causalParent);
                var isSteering = causalParent.Length > 0;

                if (string.Equals(lifecycle, "rejected", StringComparison.OrdinalIgnoreCase))
                {
                    AppendNotice(
                        "这条输入没有入账（宿主判定忙或非法）。它未被本机采纳，也不是已提交。",
                        NoticeKind.Failed);
                    break;
                }
                if (!isSteering)
                {
                    // 外部提交的回合没有本机提交时刻：用「这条输入被入账/被读取」的
                    // 观察时刻作为起点，只用于「用时」与本轮改动区间。
                    if (lifecycle is "applied" or "consumed")
                    {
                        _turnStartedAt ??= DateTime.Now;
                    }
                    // 普通目标输入：状态贴在用户消息那一行，不新增提示行。
                    if ((_pendingGoalRow ?? Transcript.OfType<UserMessageRow>().LastOrDefault()) is { } goalRow)
                    {
                        goalRow.DeliveryText = lifecycle switch
                        {
                            "applied" => "已入账",
                            "consumed" => "已被模型本轮读取",
                            "archived" => "已归档",
                            _ => goalRow.DeliveryText,
                        };
                        if (lifecycle is "archived")
                        {
                            _pendingGoalRow = null;
                        }
                    }
                    AppendLog($"[{envelope.Seq}] 用户输入已入账（{lifecycle}）。");
                    break;
                }

                var steerText = lifecycle switch
                {
                    "queued" => "指令已进入本轮纠偏槽，等待执行（尚未生效）。",
                    "applied" => "指令已被承接：由一个新的回合执行（仍在同一任务内）。",
                    "consumed" => "指令已被模型在本轮读取采用。",
                    "archived" => "该指令已随本轮结束归档。",
                    _ => $"指令状态：{lifecycle}。",
                };
                NoticeRow? existing = null;
                var known = inputId.Length > 0 && _steerNotices.TryGetValue(inputId, out existing);
                if (known && existing is not null)
                {
                    existing.Text = steerText;
                }
                else if (lifecycle is "queued" or "applied")
                {
                    // 只在第一次见到这条纠偏时建行；后续状态原地更新，不重复刷屏。
                    var row = AppendNotice(steerText, NoticeKind.Progress);
                    if (inputId.Length > 0 && row is not null)
                    {
                        _steerNotices[inputId] = row;
                    }
                }
                AppendLog($"[{envelope.Seq}] steer {lifecycle}（{inputId}）。");
                break;
            }
            case "autonomous_execution_reviewed":
            {
                var used = ReadEventLong(envelope.Event, "decisions_used");
                var limit = ReadEventLong(envelope.Event, "decision_limit");
                AppendNotice(
                    $"本轮仍在推进：宿主按自主执行复核后继续同一轮（已用决策 {used}/{limit}）。这不是新的回合。",
                    NoticeKind.Progress);
                break;
            }
            case "autonomous_execution_continued":
            {
                var used = ReadEventLong(envelope.Event, "decisions_used");
                var limit = ReadEventLong(envelope.Event, "decision_limit");
                AppendNotice(
                    $"本轮继续（显式 Continue）：已用决策 {used}/{limit}。",
                    NoticeKind.Progress);
                break;
            }
            case "autonomous_execution_stopped":
            {
                TryEventString(envelope.Event, "reason", out var stopReason);
                var used = ReadEventLong(envelope.Event, "decisions_used");
                var limit = ReadEventLong(envelope.Event, "decision_limit");
                if (string.Equals(stopReason, "model_needs_user_input", StringComparison.Ordinal))
                {
                    // 最需要用户看见的一种停下：模型主动要人。
                    AppendNotice(
                        $"本轮已停下，等你的下一步指令（决策 {used}/{limit}）。停下不等于完成，也不等于失败。",
                        NoticeKind.Waiting);
                }
                else
                {
                    AppendNotice(
                        $"本轮自主停止：{DescribeStopReason(stopReason)}（决策 {used}/{limit}）。" +
                        "停止原因由宿主给出；是否完成为仍以服务端完成事实为准。",
                        NoticeKind.Info);
                }
                break;
            }
            case "tool_surface_planned":
            {
                // 只有「本轮没有可用工具」时才提示：这是模型可能空转的真实原因。
                if (TryEventString(envelope.Event, "status", out var status)
                    && string.Equals(status, "unsatisfiable", StringComparison.Ordinal))
                {
                    AppendNotice(
                        "本轮工具面不可满足：宿主未调用模型。这不是模型失败，需检查工具配置。",
                        NoticeKind.Failed);
                }
                break;
            }
            case "run_started":
                // 运行开始（宿主是否发这条事件不保证），只作日志。
                AppendLog($"[{envelope.Seq}] 运行已启动。");
                break;
            case "focus_changed":
                AppendLog(TryEventString(envelope.Event, "goal", out var goal) && goal.Length > 0
                    ? $"[{envelope.Seq}] 焦点任务：{goal}"
                    : $"[{envelope.Seq}] 焦点任务已变更。");
                break;
            case "turn_completed":
                CloseAssistantRow();
                // 「本轮结束」不等于任务完成，更不等于成功：
                // 契约默认 OperatorClosureOnly，普通 final 不构成持久任务完成。
                if (!_turnProducedText)
                {
                    AppendNotice(
                        "本轮已结束，但没有正文输出（可能只做了工具调用）。这不代表任务完成。",
                        NoticeKind.NoText);
                }
                AppendTurnSummary("本轮结束", failed: false, cancelled: false);
                _turnProducedText = false;
                FlushTurnChanges();
                AppendLog($"[{envelope.Seq}] 本轮结束（以快照为准）。");
                break;
            case "turn_cancelled":
                // 先给被打断的那一段打标，再关闭流式行：用户能看到「到哪被打断」。
                (_activeAssistantRow ?? Transcript.OfType<AssistantMessageRow>().LastOrDefault())?.IsInterrupted = true;
                CloseAssistantRow();
                AppendNotice(
                    "本轮已取消。取消请求不等于清理完成，当前状态以快照为准。",
                    NoticeKind.Cancelled);
                AppendTurnSummary("本轮取消", failed: false, cancelled: true);
                _turnProducedText = false;
                FlushTurnChanges();
                AppendLog($"[{envelope.Seq}] 本轮已取消（以快照为准）。");
                break;
            case "turn_failed":
                CloseAssistantRow();
                AppendNotice(
                    "本轮执行失败——具体原因以快照与日志为准，未视为任务完成。",
                    NoticeKind.Failed);
                AppendTurnSummary("本轮失败", failed: true, cancelled: false);
                _turnProducedText = false;
                FlushTurnChanges();
                AppendLog($"[{envelope.Seq}] 本轮失败。");
                break;
            case "task_completed":
                AppendLog($"[{envelope.Seq}] 任务到达终态（结果与产出以快照为准）。");
                break;
            case "tool_started":
                var callArgs = TryEventNested(envelope.Event, "call", "arguments", out var argsElement)
                    && argsElement.ValueKind == System.Text.Json.JsonValueKind.Object
                        ? argsElement
                        : default;
                var startedName = TryEventNested(envelope.Event, "call", "name", out var callName)
                    && callName.ValueKind == System.Text.Json.JsonValueKind.String
                    ? callName.GetString() ?? string.Empty
                    : string.Empty;
                if (startedName == "verify.run")
                {
                    if (TryEventNested(envelope.Event, "call", "id", out var id)
                        && id.ValueKind == System.Text.Json.JsonValueKind.String
                        && id.GetString() is { Length: > 0 } verificationId)
                    {
                        OpenVerificationRow(envelope.RunId, verificationId, DescribeToolTarget(callArgs), envelope.Seq);
                    }
                }
                else
                {
                    var (startedRow, _) = OpenToolRow(startedName, DescribeToolTarget(callArgs));
                    // 宿主事件时间戳：计时用它，比本机时钟更贴近真实执行区间。
                    startedRow.StartedAtMs = envelope.TimestampMs;
                    startedRow.StartedLocalUtc = DateTime.UtcNow;
                    FillDiffLines(startedRow, callArgs);
                }
                AppendLog($"[{envelope.Seq}] tool_started。");
                break;
            case "tool_finished":
                // 只按类型化字段投影步骤状态；没有 output.ok 时不臆断成败。
                var reported = TryEventNested(envelope.Event, "output", "ok", out var okElement)
                    && (okElement.ValueKind == System.Text.Json.JsonValueKind.True
                        || okElement.ValueKind == System.Text.Json.JsonValueKind.False);
                var ok = okElement.ValueKind == System.Text.Json.JsonValueKind.True;
                var summary = TryEventNested(envelope.Event, "output", "summary", out var summaryElement)
                    && summaryElement.ValueKind == System.Text.Json.JsonValueKind.String
                    ? summaryElement.GetString() ?? string.Empty
                    : string.Empty;
                var modelContent = TryEventNested(envelope.Event, "output", "model_content", out var contentElement)
                    && contentElement.ValueKind == System.Text.Json.JsonValueKind.String
                    ? contentElement.GetString() ?? string.Empty
                    : string.Empty;
                var artifactRef = TryEventNested(envelope.Event, "output", "artifact_ref", out var artifactElement)
                    && artifactElement.ValueKind == System.Text.Json.JsonValueKind.String
                    ? artifactElement.GetString() ?? string.Empty
                    : string.Empty;
                TryEventNested(envelope.Event, "output", "tool_name", out var toolNameElement);
                var toolNameForStat = toolNameElement.ValueKind == System.Text.Json.JsonValueKind.String
                    ? toolNameElement.GetString() ?? string.Empty
                    : string.Empty;
                var editStat = TryEventNested(envelope.Event, "output", "metadata", out var metadataElement)
                    ? DescribeEditStat(toolNameForStat, metadataElement)
                    : string.Empty;
                if (toolNameForStat == "verify.run")
                {
                    FinishVerificationRow(envelope, metadataElement, summary, modelContent, artifactRef);
                    AppendLog($"[{envelope.Seq}] tool_finished。");
                    break;
                }
                var finishedImageRow = _activeToolRow;
                if (finishedImageRow is { } closingRow)
                {
                    closingRow.DurationText = DescribeDuration(closingRow, envelope.TimestampMs);
                    CloseToolRow(
                        closingRow, _activeToolGroup, reported && !ok, !reported ? "结果未确认" : ok ? "完成" : "失败",
                        BoundText(summary, 1200), BoundText(modelContent, 8192), artifactRef, editStat);
                }
                // 「查看图片」的结果应当直接看得见：命中图片的文件自动加载本机缩略图，
                // 不需要用户再点一次。失败只写说明，不弹窗、不影响这一行的其它内容。
                if (finishedImageRow is { CanPreviewImage: true } imageRow
                    && !imageRow.HasPreviewBitmap
                    && _autoPreviewCount < MaxAutoPreviews)
                {
                    _autoPreviewCount++;
                    _ = EnsureImagePreviewLoadedAsync(imageRow);
                }
                AppendLog($"[{envelope.Seq}] tool_finished。");
                break;
            case "model_used":
                if (notification.Envelope.TryGetModelUsage(out var usage))
                {
                    RecordModelUsage(envelope.Seq, usage);
                }
                break;
            case "context_compacted":
                RecordCompactionCost(envelope.Seq, envelope.Event);
                break;
            case "execution_batch_settled":
            {
                long F(string name) => ReadEventLong(envelope.Event, name);
                ApplyBatchSettledForTests(
                    (int)F("requested"), (int)F("terminal"), (int)F("succeeded"),
                    (int)F("failed"), (int)F("refused"), (int)F("reused"));
                break;
            }
            case "execution_frontier":
            {
                ApplyFrontierForTests(
                    (int)ReadEventLong(envelope.Event, "actions_since_frontier_advance"),
                    (int)ReadEventLong(envelope.Event, "actions_since_delivery_advance"),
                    (ulong)ReadEventLong(envelope.Event, "evidence_revision"));
                break;
            }
            case "execution_negative_fact":
            {
                var tool = TryEventString(envelope.Event, "tool_name", out var tn) ? tn : "未报告";
                var target = TryEventString(envelope.Event, "target", out var tg) ? tg : "未报告";
                var failure = TryEventString(envelope.Event, "failure", out var fl) ? fl : "未报告";
                ApplyNegativeFactForTests(tool, target, failure);
                break;
            }
            case "tool_scope_closed":
            {
                var scopeId = TryEventString(envelope.Event, "scope_id", out var sid) ? sid : "未报告";
                var transitions = 0;
                if (envelope.Event.ValueKind == System.Text.Json.JsonValueKind.Object
                    && envelope.Event.TryGetProperty("transitions", out var trEl)
                    && trEl.ValueKind == System.Text.Json.JsonValueKind.Array)
                {
                    transitions = trEl.GetArrayLength();
                }
                ApplyScopeClosedForTests(scopeId, transitions);
                break;
            }
            case "task_progress_updated":
            {
                var taskId = TryEventString(envelope.Event, "task_id", out var tid) ? tid : "未报告";
                var accepted = envelope.Event.ValueKind == System.Text.Json.JsonValueKind.Object
                    && envelope.Event.TryGetProperty("accepted", out var acceptedEl)
                    && acceptedEl.ValueKind == System.Text.Json.JsonValueKind.True;
                var fields = new List<string>();
                if (envelope.Event.ValueKind == System.Text.Json.JsonValueKind.Object
                    && envelope.Event.TryGetProperty("changed_fields", out var fieldsEl)
                    && fieldsEl.ValueKind == System.Text.Json.JsonValueKind.Array)
                {
                    foreach (var item in fieldsEl.EnumerateArray())
                    {
                        if (item.ValueKind == System.Text.Json.JsonValueKind.String)
                        {
                            fields.Add(item.GetString() ?? string.Empty);
                        }
                    }
                }
                var reason = TryEventString(envelope.Event, "reason", out var reasonText) ? reasonText : string.Empty;
                ApplyTaskProgressForTests(taskId, accepted, fields, reason);
                break;
            }
            case "completion_opportunity":
            {
                var disposition = TryEventString(envelope.Event, "disposition", out var disp) ? disp : "未报告";
                var reason = TryEventString(envelope.Event, "reason", out var reasonText) ? reasonText : string.Empty;
                ApplyCompletionForTests(disposition, reason);
                break;
            }
            case "context_gc":
            {
                long Nested(string name) => ReadEventNestedLong(envelope.Event, "report", name);
                ApplyContextGcForTests(
                    (int)Nested("marked_roots"),
                    (int)Nested("resident"),
                    (int)Nested("evicted"),
                    (int)Nested("reactivated"),
                    (int)Nested("externalized"));
                break;
            }
            case "storage_gc":
            {
                long Nested(string name) => ReadEventNestedLong(envelope.Event, "report", name);
                ApplyStorageGcForTests(
                    (int)Nested("scanned"),
                    (int)Nested("deleted"),
                    (int)Nested("anchor_roots_protected"),
                    (int)Nested("io_errors"));
                break;
            }
            case "model_retrying":
            {
                var attempt = (uint)ReadEventLong(envelope.Event, "attempt");
                var delay = (ulong)ReadEventLong(envelope.Event, "delay_ms");
                ApplyModelRetryForTests(attempt, delay);
                break;
            }
            case "protocol_body_cache_stats":
            {
                ApplyProtocolCacheForTests(
                    (ulong)ReadEventLong(envelope.Event, "eligible"),
                    (ulong)ReadEventLong(envelope.Event, "hit"),
                    (ulong)ReadEventLong(envelope.Event, "miss"),
                    (ulong)ReadEventLong(envelope.Event, "invalidated"));
                break;
            }
            case "acceptance_receipts_recorded":
            {
                // 验收回执：验收项编号 + 覆盖域 + 验证修订。全部是宿主声明的事实。
                var criteria = new List<uint>();
                if (envelope.Event.ValueKind == System.Text.Json.JsonValueKind.Object
                    && envelope.Event.TryGetProperty("criterion_indices", out var indices)
                    && indices.ValueKind == System.Text.Json.JsonValueKind.Array)
                {
                    foreach (var item in indices.EnumerateArray())
                    {
                        if (item.TryGetUInt32(out var index))
                        {
                            criteria.Add(index);
                        }
                    }
                }
                var domain = TryEventString(envelope.Event, "coverage_domain", out var domainText)
                    ? domainText
                    : "未报告";
                var verification = (ulong)ReadEventLong(envelope.Event, "verification_revision");
                ApplyAcceptanceForTests(criteria, domain, verification);
                break;
            }
            case "execution_verification_pass":
            {
                var tool = TryEventString(envelope.Event, "tool_name", out var toolName) ? toolName : "未报告";
                var kind = TryEventString(envelope.Event, "kind", out var kindText) ? kindText : "未报告";
                var equivalence = TryEventString(envelope.Event, "equivalence", out var eqText) ? eqText : "未报告";
                ApplyVerificationForTests(tool, kind, equivalence);
                break;
            }
            case "context_maintained":
            {
                // 审计事件：trigger + report 的聚合计数（不含正文）。
                var trigger = envelope.Event.ValueKind == System.Text.Json.JsonValueKind.Object
                    && envelope.Event.TryGetProperty("trigger", out var triggerElement)
                    && triggerElement.ValueKind == System.Text.Json.JsonValueKind.String
                        ? triggerElement.GetString() ?? "?"
                        : "?";
                var report = envelope.Event.ValueKind == System.Text.Json.JsonValueKind.Object
                    && envelope.Event.TryGetProperty("report", out var reportElement)
                        ? reportElement
                        : default;
                long Count(string name) => report.ValueKind == System.Text.Json.JsonValueKind.Object
                    && report.TryGetProperty(name, out var element) && element.TryGetInt64(out var value) ? value : 0;
                var budgetExhausted = report.ValueKind == System.Text.Json.JsonValueKind.Object
                    && report.TryGetProperty("compaction_budget_exhausted", out var exhausted)
                    && exhausted.ValueKind == System.Text.Json.JsonValueKind.True;
                ApplyMaintenanceReport(
                    trigger,
                    (int)Count("promoted"),
                    (int)Count("cooled"),
                    (int)Count("archived"),
                    (int)Count("tombstoned"),
                    (int)Count("deferred_folds"),
                    budgetExhausted,
                    (int)Count("transitions_truncated"));
                break;
            }
            case "context_prepared":
            {
                // 只读类型化诊断字段，不从散文推断上下文状态。
                var selected = ReadEventLong(envelope.Event, "selected_total");
                var materializeMs = ReadEventLong(envelope.Event, "materialize_ms");
                var turn = ReadEventNestedLong(envelope.Event, "diagnostics", "turn");
                var activeItems = ReadEventNestedLong(envelope.Event, "diagnostics", "active_items");
                var cooling = ReadEventNestedLong(envelope.Event, "diagnostics", "cooling_items");
                var tokens = ReadEventNestedLong(envelope.Event, "diagnostics", "approx_active_tokens");
                ContextPulseText =
                    $"上下文准备（第 {turn} 轮）：活跃 {activeItems} 项 · 冷却 {cooling} 项 · " +
                    $"估算 {tokens} tokens · 选中 {selected} 项 · 物化 {materializeMs}ms";
                break;
            }
            case "context_degraded":
            {
                var required = ReadEventNestedLong(envelope.Event, "required_misses", "total");
                var optional = ReadEventNestedLong(envelope.Event, "optional_misses", "total");
                ContextDegradedText = required > 0
                    ? $"上下文降级：必备内容缺失 {required} 项（可选缺失 {optional} 项）。缺必备项会影响完成判定。"
                    : $"上下文降级：仅可选内容缺失 {optional} 项（不影响完成判定）。";
                break;
            }
            default:
                // Accounting/diagnostic events are not rendered (bounded
                // output) but still count as durable facts worth one
                // coalesced refresh.
                break;
        }
        if (!notification.IsLiveOnlyProgress)
        {
            ScheduleSnapshotRefresh();
        }
    }


    /// <summary>
    /// 展开/收起一条变更的逐行 diff。
    /// 旧内容只能来自宿主给的 old_content_artifact；新内容读本机工作区文件。
    /// 任一来源缺失都如实说明，绝不猜测内容。
    /// </summary>
    public async Task ToggleChangeDiffAsync(ChangeRowViewModel row)
    {
        if (row.IsExpanded)
        {
            row.IsExpanded = false;
            return;
        }
        row.IsExpanded = true;
        if (row.IsDiffLoaded)
        {
            return;
        }

        var oldText = default(string);
        var oldSource = "旧内容：宿主未提供（unavailable）";
        if (row.HasOldArtifact && _connection is { } connection)
        {
            try
            {
                var response = await connection.ReadArtifactAsync(
                    row.OldArtifactRef,
                    maxBytes: 64 * 1024,
                    cancellationToken: _lifetime.Token).ConfigureAwait(true);
                oldText = System.Text.Encoding.UTF8.GetString(
                    Convert.FromBase64String(response.ContentBase64));
                oldSource = response.Truncated
                    ? "旧内容：宿主 artifact（已截断到窗口）"
                    : "旧内容：宿主 artifact";
            }
            catch (Exception failure)
            {
                oldSource = $"旧内容：读取失败（{failure.Message}）";
            }
        }
        else if (row.HasOldArtifact)
        {
            oldSource = "旧内容：未连接，读不到宿主 artifact";
        }

        var newText = default(string);
        var newSource = default(string);
        var localPath = ResolveChangePath(row.Path);
        if (localPath is null)
        {
            newSource = "新内容：路径无法解析到本机（unavailable）";
        }
        else if (!File.Exists(localPath))
        {
            newSource = "新内容：本机文件已不存在";
        }
        else
        {
            try
            {
                newText = await File.ReadAllTextAsync(localPath, _lifetime.Token).ConfigureAwait(true);
                newSource = "新内容：本机文件（读自工作区，不是宿主返回）";
            }
            catch (Exception failure)
            {
                newSource = $"新内容：读取失败（{failure.Message}）";
            }
        }

        // 只有一侧内容时不做「比较」：单侧列表会被误读成「文件全被新增/删除」。
        if (oldText is null || newText is null)
        {
            row.ReplaceDiff([]);
            row.DiffStatus = $"{oldSource} · {newSource} · 缺少一侧内容，未做比较";
            row.IsDiffLoaded = false;
            return;
        }

        var diff = Infrastructure.LineDiff.Compute(oldText, newText);
        row.ReplaceDiff(diff.Lines.Select(line => new DiffLineViewModel(
            line.Text,
            line.Kind switch
            {
                Infrastructure.DiffLineKind.Added => "+",
                Infrastructure.DiffLineKind.Removed => "-",
                _ => " ",
            },
            line.OldNumber?.ToString() ?? string.Empty,
            line.NewNumber?.ToString() ?? string.Empty,
            line.Kind switch
            {
                Infrastructure.DiffLineKind.Added => Brushes.AddedLine,
                Infrastructure.DiffLineKind.Removed => Brushes.RemovedLine,
                _ => Brushes.UnchangedLine,
            })));
        row.IsDiffLoaded = true;
        var note = diff.Truncated ? " · 差异区过大，行序仅近似" : string.Empty;
        row.DiffStatus =
            $"{oldSource} · {newSource} · +{diff.AddedCount} / -{diff.RemovedCount}{note}";
    }


    /// <summary>
    /// 读取一条工具调用的完整输出工件（目前 shell.exec 会带 artifact_ref）。
    /// 命中缓存就不再重复请求；失败只报不可用，不伪造内容。
    /// </summary>
    public async Task<string> LoadArtifactAsync(ToolCallRow row)
    {
        var connection = _connection;
        if (connection is null)
        {
            return "未连接，无法读取完整输出。";
        }
        if (!row.HasArtifact)
        {
            row.OutputStatus = "这条调用没有完整输出工件";
            return "这条调用没有完整输出工件。";
        }
        try
        {
            var response = await connection.ReadArtifactAsync(
                row.ArtifactRef,
                maxBytes: 64 * 1024,
                cancellationToken: _lifetime.Token);
            var bytes = Convert.FromBase64String(response.ContentBase64);
            var text = System.Text.Encoding.UTF8.GetString(bytes);
            row.ModelContent = text;
            var status = response.Truncated
                ? $"已读取 {text.Length} 字符（工件共 {response.SizeBytes} 字节，超出窗口的部分未取）"
                : $"已读取完整输出（{response.SizeBytes} 字节）";
            row.OutputStatus = status;
            return status + "。";
        }
        catch (Exception failure)
        {
            AppendLog($"读取工件失败：{failure.Message}");
            row.OutputStatus = $"读取失败：{failure.Message}";
            return $"读取失败：{failure.Message}";
        }
    }


    /// <summary>C4: files one model round into its identity class and keeps
    /// the summary line honest — estimated and unknown rounds are visible
    /// counts, never folded into the observed bill nor shown as zero.
    /// COST-7: the maintenance/compactor lane keeps its own accumulators so
    /// a compactor row never blurs into the main-round bill.</summary>
    private void RecordModelUsage(ulong seq, RuntimeEventEnvelope.ModelUsageFact usage)
    {
        AccumulateModelUsage(usage);
        var retryNote = usage.Retries > 0
            ? $" · 含 {usage.Retries} 次重试（失败尝试通常无用量，数值为下界）"
            : string.Empty;
        var laneNote = usage.Role switch
        {
            "maintenance" => "维护压缩调用",
            "evidence_review" => "证据复核",
            _ => "主调用"
        };
        switch (usage.UsageIdentity)
        {
            case "observed" when usage.Role == "maintenance":
                AppendLog(
                    $"[{seq}] 模型消耗（实测·{laneNote}）：输入 {usage.InputTokens} · 输出 {usage.OutputTokens}" +
                    retryNote);
                break;
            case "observed":
                AppendLog(
                    $"[{seq}] 模型消耗（实测·{laneNote}）：输入 {usage.InputTokens} · 输出 {usage.OutputTokens}" +
                    (usage.CachedInputTokens > 0 ? $" · 缓存读 {usage.CachedInputTokens}" : string.Empty) +
                    retryNote);
                break;
            case "estimated":
                AppendLog(
                    $"[{seq}] 模型消耗（估算·{laneNote}）：输入 {usage.InputTokens} · 输出 {usage.OutputTokens}" +
                    "——运行时近似推导，非 provider 账单" + retryNote);
                break;
            default:
                AppendLog(
                    $"[{seq}] 模型消耗（未知·{laneNote}）：本轮用量证据丢失（例如取消在飞调用）——按未知计，不计为零" +
                    retryNote);
                break;
        }
        CostSummaryText = BuildCostSummaryText();
    }


    /// <summary>C4: compaction cost read straight off the typed
    /// <c>context_compacted</c> fields. The event carries no usage identity,
    /// so the row says "service-reported" and stays OUTSIDE the observed
    /// model bill — the GUI never upgrades a reported number into a measured
    /// one.</summary>
    private void RecordCompactionCost(ulong seq, System.Text.Json.JsonElement @event)
    {
        ulong U64(string name) =>
            @event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty(name, out var element)
            && element.TryGetUInt64(out var value)
                ? value
                : 0UL;
        var reason = @event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty("reason", out var reasonElement)
            && reasonElement.ValueKind == System.Text.Json.JsonValueKind.String
                ? reasonElement.GetString() ?? "?"
                : "?";
        // COST-1 (E05.3): newer events carry the compaction's own usage
        // identity; legacy events omit it. The row renders whichever fact
        // the wire provided — never an upgrade to "measured" by the GUI.
        var identity = @event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty("usage_identity", out var identityElement)
            && identityElement.ValueKind == System.Text.Json.JsonValueKind.String
                ? identityElement.GetString()
                : null;
        var identityText = identity switch
        {
            "observed" => "实测",
            "estimated" => "估算（运行时近似，非 provider 账单）",
            "unknown" => "usage 未知（按未知计，不计为零）",
            null or "" => "服务端报告，未带实测身份",
            var other => $"身份:{other}",
        };
        var input = U64("input_tokens");
        var output = U64("output_tokens");
        AccumulateCompactionCost(@event);
        // COST-2 (E05.4): the event now carries the compressor call's own
        // cache-read and attempt counters — rendered verbatim, still outside
        // the model bill.
        var cached = U64("cached_input_tokens");
        var attempts = U64("attempts");
        var counters = cached > 0 ? $" · 输入 {input} · 输出 {output} tokens（缓存读 {cached}）" : $" · 输入 {input} · 输出 {output} tokens";
        var attemptNote = attempts > 0 ? $" · 尝试 {attempts}" : string.Empty;
        AppendLog(
            $"[{seq}] 压缩消耗（{identityText}）：原因 {reason}{counters}{attemptNote} · 移出 {U64("source_items")} 条——不并入主调用实测合计");
        CostSummaryText = BuildCostSummaryText();
    }


    /// <summary>F13: single-flight refresh with connection-era veto. At most
    /// one refresh is in flight; a result that arrives after the connection
    /// era moved on (disconnect/reconnect) is dropped, never applied.</summary>
    private async Task RefreshSnapshotCoreAsync(bool silent)
    {
        var connection = _connection;
        if (connection is null)
        {
            Interlocked.Exchange(ref _refreshQueued, 0);
            return;
        }
        if (Interlocked.CompareExchange(ref _refreshInFlight, 1, 0) != 0)
        {
            ScheduleSnapshotRefresh();
            return;
        }
        // Only the caller that will issue a snapshot consumes queued demand.
        Interlocked.Exchange(ref _refreshQueued, 0);
        try
        {
            var generation = Volatile.Read(ref _generation);
            WorkSnapshotResponse snapshot;
            try
            {
                snapshot = await connection.SnapshotAsync(_lifetime.Token);
            }
            catch (Exception failure)
            {
                if (!silent && !_lifetime.IsCancellationRequested)
                {
                    AppendLog($"刷新失败：{failure.Message}（下一轮或手动刷新会重试。）");
                }
                return;
            }
            if (generation != Volatile.Read(ref _generation)
                || !ReferenceEquals(_connection, connection))
            {
                return; // stale era: drop, never apply
            }
            ApplySnapshot(snapshot);
        WorkspaceRoot = snapshot.WorkspaceRoot;
        TaskObservationStore.Touch(
            snapshot.Tasks.Select(task => task.TaskId),
            snapshot.Focus?.TaskId);
        ProjectHistoryStore.Record(
            _workspaceRoot,
            snapshot.Tasks.Select(task => (task.TaskId, task.Goal, task.Status.ToString())),
            DateTime.UtcNow);
        RefreshRecentProjects();
        RefreshProjectHistory();
        LastRefreshText = $"快照刷新 {DateTime.Now:HH:mm:ss}";

        // 重连后抽屉里可能还留着断开态的旧文案：命中时按当前页补拉一次。
        if (InspectorTabIndex == 1 && ChangesStatusText.Contains("未连接", StringComparison.Ordinal))
        {
            RefreshChangesCommand.Execute(null);
        }
        else if (InspectorTabIndex == 4 && ContextStatusText.Contains("未连接", StringComparison.Ordinal))
        {
            RefreshContextCommand.Execute(null);
        }
        }
        finally
        {
            Interlocked.Exchange(ref _refreshInFlight, 0);
            if (Volatile.Read(ref _refreshQueued) != 0)
            {
                _ui.Post(() => _ = RunQueuedRefreshAsync());
            }
        }
    }


    private void ApplySnapshot(WorkSnapshotResponse snapshot)
    {
        var focusId = snapshot.Focus?.TaskId;
        _observedFocusId = focusId;
        // Tool events can arrive before the submit reply. That reply owns
        // the task-to-thread binding for a local submission.
        if (!_outstandingSubmitAwaitingReceipt && !_composingNewConversation && _replayOnlyTaskId is null)
        {
            SwitchTranscriptTask(focusId, snapshot.Focus?.Goal);
        }
        _snapshotTasks = snapshot.Tasks.ToList();
        _focusTaskId = focusId;
        RebuildTaskList();
        if (snapshot.Tasks.Count > MaxRenderedTasks)
        {
            AppendLog($"任务列表超过 {MaxRenderedTasks} 条，界面只保留前 {MaxRenderedTasks} 条（有界保留）。");
        }
        ApplyApprovals(snapshot.PendingApprovals);
        Watermark = snapshot.Watermark;
        FocusText = snapshot.Focus is null
            ? "无焦点任务"
            : $"{snapshot.Focus.Goal}（anchor r{snapshot.Focus.AnchorRevision}）";
        FocusTitle = snapshot.Focus is null ? "新对话" : snapshot.Focus.Goal;
        // 运行态只认快照的 continue_readiness：reason=turn_running 才是「本轮在跑」。
        TurnRunning = snapshot.ContinueReadiness is { Reason: WorkContinueReason.TurnRunning };
        AuthorityFenceText = DescribeContinueBlock(snapshot.ContinueReadiness?.Reason);
        ApplyModelIdentity(
            snapshot.EffectiveConfig?.ModelId,
            snapshot.EffectiveConfig?.ModelContextWindow);
        if (snapshot.EffectiveConfig is { } runConfig)
        {
            ApplyMaintenanceBudget(
                runConfig.MaintenanceMaxCallsPerMaintain,
                runConfig.MaintenanceMaxTokensPerMaintain,
                runConfig.MaintenanceTimeoutSecs);
        }
        RunConfigText = snapshot.EffectiveConfig is { } config
            ? $"上下文策略 {config.ContextPolicy} · 模型轮次上限 {config.MaxModelRounds}" +
              $"（{DescribeRoundsSource(config.MaxModelRoundsSource)}）" +
              (config.PromptCacheMode is { Length: > 0 } cache ? $" · 提示缓存 {cache}" : string.Empty)
            : "运行配置：宿主未报告（unavailable）。";
        BackpressureText = snapshot.StoreBackpressure is { } backpressure
            ? backpressure.Active
                ? $"存储背压：生效中（外置推迟 {backpressure.ExternalizeDeferred} 次，存储 IO 失败 {backpressure.StoreIoFailures} 次）"
                : "存储背压：正常（上一轮已解除）"
            : "存储背压：宿主未报告（unavailable）。";
        // 顶栏只放一个短徽标，完整判据留在悬停说明里：一行长句会把标题挤到没有位置。
        (RunStateBadge, RunStateText) = (snapshot.RunStarted, snapshot.RunCompleted) switch
        {
            (true, true) => ("已完成", "运行状态：已完成（终态以操作员接受的语义为准）。"),
            (true, false) => ("已启动", "运行状态：已启动 · 未完成（受理/完成是不同事实）。"),
            _ => ("未启动", "运行状态：未启动。"),
        };
        PlanText = "计划 / open loops：未读取任务锚点（unavailable）。";
        // GUI-3: a trusted snapshot re-derives an unresolved cancel phase
        // (Requested/Unknown) from typed facts — but never while the request
        // that owns the phase is still in flight.
        if (Volatile.Read(ref _cancelInFlight) == 0
            && (CancelPhase is CancelRequestPhase.Requested or CancelRequestPhase.Unknown))
        {
            SetCancelPhase(CancelRequestPhase.Idle, snapshot.RunStarted
                ? "以快照为准解除未决的取消请求：快照显示运行仍在进行；该请求是否已生效以快照与事件为准。"
                : "以快照为准解除未决的取消请求：快照显示当前没有进行中的运行。");
        }
        // GUI-3/F06: a new snapshot is a fresh chance for the ledger to
        // testify about an outstanding unknown submit — by exact request
        // identity, never by goal text.
        _ = ResolveOutstandingSubmitByQueryAsync();
        if (snapshot.ResyncRequired)
        {
            NotifyTransient("事件流出现缺口（resync_required）：显示状态已由本快照整体重建。");
        }
        AsyncCommands.RaiseCanExecute();
    }


    /// <summary>F13: approval rows are stable per request id — an existing
    /// row is updated in place (its commands stay registered), a vanished
    /// request releases its commands. New rows register exactly once.</summary>
    private void ApplyApprovals(IReadOnlyList<PendingApprovalSnapshot> pending)
    {
        var seen = new HashSet<string>();
        var rows = new List<ApprovalItemViewModel>(pending.Count);
        foreach (var entry in pending)
        {
            if (!seen.Add(entry.RequestId))
            {
                continue; // defensive: a duplicated request id renders once
            }
            if (AutoAllows(entry) && _autoAnsweredApprovals.Add(entry.RequestId))
            {
                var autoId = entry.RequestId;
                AppendNotice($"已按「{PermissionModeText}」自动允许 {entry.CallName}（{entry.TargetSummary ?? "目标未提供"}）。"
                    + "该应答只针对这一次请求，不构成长期授权。");
                RecordApprovalAudit(
                    autoId,
                    entry.CallName,
                    entry.Risk.ToString(),
                    entry.TargetSummary ?? string.Empty,
                    ApprovalDecision.Allow,
                    PermissionModeText);
                _ = RespondApprovalAsync(autoId, ApprovalDecision.Allow);
                continue;
            }
            if (!_approvalRows.TryGetValue(entry.RequestId, out var row))
            {
                var requestId = entry.RequestId;
                row = new ApprovalItemViewModel(
                    requestId,
                    AsyncCommands.Add(
                        () => RespondApprovalAudited(requestId, ApprovalDecision.Allow),
                        onError: error => AppendLog($"审批失败：{error.Message}")),
                    AsyncCommands.Add(
                        () => RespondApprovalAudited(requestId, ApprovalDecision.Deny),
                        onError: error => AppendLog($"审批失败：{error.Message}")));
                _approvalRows[requestId] = row;
            }
            row.UpdateFrom(entry);
            rows.Add(row);
        }
        foreach (var requestId in _approvalRows.Keys.Where(id => !seen.Contains(id)).ToList())
        {
            var stale = _approvalRows[requestId];
            _approvalRows.Remove(requestId);
            // Release the registrations WITH the row (F13): a removed
            // approval never leaves stale commands behind.
            AsyncCommands.Remove(stale.AllowCommand);
            AsyncCommands.Remove(stale.DenyCommand);
        }
        var previousCount = Approvals.Count;
        Approvals.ReplaceWith(rows);
        PendingApprovalCount = rows.Count;
        RaisePendingBadge();
        if (rows.Count > previousCount)
        {
            ApprovalAppeared?.Invoke(this, EventArgs.Empty);
        }
    }


    /// <summary>GUI-3/F06: every applied snapshot (and every newly recorded
    /// unknown receipt) asks the run's submission ledger about the EXACT
    /// client_request_id — with the payload digest computed over the caller's
    /// own goal — via the read-only <c>work.submit_result</c> route. The
    /// snapshot's task list is NEVER consulted: a same-goal task (old,
    /// renamed, or coincidental) is not evidence about this request id, and a
    /// bounded list or a goal past the display cap proves nothing either way.
    ///
    /// Every disposition is rendered as the fact it is:
    ///   Accepted/AlreadyAccepted — the ledger testifies this exact request
    ///     was admitted; the unknown is resolved and the key released.
    ///   KnownRejected — the id was admitted for a DIFFERENT payload; this
    ///     request was never admitted and the id is dead, so it is released
    ///     (the operator's next submit takes a fresh identity).
    ///   Unknown/Expired — the ledger has no surviving evidence; the outcome
    ///     is genuinely undetermined, nothing is auto-resent, and the key
    ///     stays so a same-goal retry remains an idempotent re-read.
    ///
    /// The answer only lands while the connection era that served the query
    /// is still the live one and the echoed id matches — a retired era's or a
    /// mismatched receipt proves nothing here (the next snapshot re-asks).</summary>
    private async Task ResolveOutstandingSubmitByQueryAsync()
    {
        var id = _outstandingSubmitId;
        var goal = _outstandingSubmitGoal;
        if (id is null || goal is null || _outstandingSubmitAwaitingReceipt)
        {
            return;
        }
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        if (Interlocked.CompareExchange(ref _submitResultQueryInFlight, 1, 0) != 0)
        {
            return;
        }
        try
        {
            var generation = Volatile.Read(ref _generation);
            WorkSubmitResultResponse answer;
            try
            {
                answer = await connection.SubmitResultAsync(
                    id, SubmitPayloadDigest.Compute(goal), _lifetime.Token);
            }
            catch (OperationCanceledException)
            {
                return; // the window closed or the era ended; nothing resolved here
            }
            catch (Exception failure)
            {
                ReportOutstandingResolutionOnce(
                    $"提交核对失败：{failure.Message}。该提交保持未知；不会自动重发，之后每份快照都会再向受理账本核对一次。");
                return;
            }
            if (generation != Volatile.Read(ref _generation)
                || !ReferenceEquals(_connection, connection)
                || answer.ClientRequestId != id)
            {
                return; // a retired era's or mismatched answer is not evidence
            }
            switch (answer.Disposition)
            {
                case WorkSubmitResultDisposition.Accepted:
                case WorkSubmitResultDisposition.AlreadyAccepted:
                    ClearOutstandingSubmit();
                    AppendLog(
                        $"未知提交已由受理账本核实：client_request_id {id} 已受理为 task {answer.TaskId}"
                        + "（该结论来自精确请求查询，不凭同名目标；不会自动重发）。");
                    break;
                case WorkSubmitResultDisposition.KnownRejected:
                    ClearOutstandingSubmit();
                    var digest = answer.AcceptedPayloadDigest is { Length: > 0 } recorded
                        ? (recorded.Length <= 16 ? recorded : recorded[..16] + "…")
                        : "（无摘要）";
                    AppendLog(
                        $"提交核对完成：同一 client_request_id 曾以不同内容提交（原内容摘要前缀 {digest}）。"
                        + "这次提交从未被受理，该 id 已不可复用；再次提交同一目标将以新身份执行（需你再次操作）。");
                    break;
                default:
                    ReportOutstandingResolutionOnce(
                        $"提交核对完成：受理账本无法证明该提交的结果（{answer.Disposition}——无证据，或证据已随宿主进程终止而淘汰）。"
                        + "该提交保持未知：不会自动重发；同一目标再提交仍用同一身份幂等重试，账本核对会随每份快照继续。");
                    break;
            }
        }
        finally
        {
            Interlocked.Exchange(ref _submitResultQueryInFlight, 0);
        }
    }


    /// <summary>Indeterminate or failed resolutions report once per
    /// outstanding id — every snapshot re-asks the ledger while the key is
    /// outstanding, and repeating the same "still unknown" line would only
    /// bury the output panel.</summary>
    private void ReportOutstandingResolutionOnce(string line)
    {
        if (_outstandingSubmitResolutionReported)
        {
            return;
        }
        _outstandingSubmitResolutionReported = true;
        AppendLog(line);
    }


    /// <summary>探针用：走与发送按钮完全相同的提交路径。</summary>
    internal Task SubmitForProbeAsync() => SubmitAsync();

    private async Task SubmitAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        var goal = ComposeGoalForSubmit();
        if (goal.Length == 0)
        {
            return;
        }
        if (await TryTaskInputCommandAsync(connection, goal)) return;
        if (TurnRunning || HasUnconfirmedInput)
        {
            // 运行中提交会永远新建任务并顶到「忙」；这里改成插入指令，
            // 与正常 agent 的输入框行为一致（同一句话进当前回合）。
            await SteerAsync(connection, goal);
            return;
        }
        // While a previous submit's outcome is UNKNOWN, the same goal is
        // retried under the SAME client_request_id — that is what makes the
        // retry an idempotent re-read of the original admission instead of a
        // second submission.
        if (_outstandingSubmitId is not null && _outstandingSubmitGoal != goal)
        {
            AppendLog("上一次提交的结果未知，且这次目标不同。先刷新快照（会自动向受理账本核对）；重复同一目标才会幂等重试。");
            return;
        }
        var clientRequestId = _outstandingSubmitId ?? ClientRequestIds.Next();
        _outstandingSubmitId = clientRequestId;
        _outstandingSubmitGoal = goal;
        _outstandingSubmitAwaitingReceipt = true;
        _outstandingSubmitResolutionReported = false;
        WorkSubmitResponse receipt;
        try
        {
            receipt = await connection.SubmitWorkAsync(goal, clientRequestId, _lifetime.Token);
        }
        catch (AgentUnknownOutcomeException unknown)
        {
            // Pending -> Unknown: the key stays outstanding ON PURPOSE, and
            // the exact-request ledger query — not a blind retry, and never a
            // goal-text match — resolves it.
            _outstandingSubmitAwaitingReceipt = false;
            AppendLog($"提交结果未知：连接在请求期间断开（{unknown.Failure.Message}）。不会自动重发；"
                + "正在以精确请求查询（client_request_id＋内容摘要）向受理账本核对，不凭同名目标猜测。");
            _ = ResolveOutstandingSubmitByQueryAsync();
            return;
        }
        catch (AgentProtocolException failure) when (
            failure.Error.EffectState is EffectStateDisposition.OutcomeUnknown or EffectStateDisposition.Applied
            || failure.Error.Retry == RetryDisposition.QueryBeforeRetry)
        {
            _outstandingSubmitAwaitingReceipt = false;
            AppendLog($"提交结果待核对：{failure.Message}。正在核对原提交的受理记录；相同目标重试沿用原提交身份。");
            _ = ResolveOutstandingSubmitByQueryAsync();
            return;
        }
        catch (AgentProtocolException failure)
        {
            // Only a typed no-effect result releases admission identity.
            ClearOutstandingSubmit();
            AppendLog($"提交被拒绝：{failure.Message}");
            return;
        }
        catch (AgentContractViolationException failure) when (failure.RequestNotSent)
        {
            ClearOutstandingSubmit();
            AppendLog($"提交未发送：{failure.Message}");
            return;
        }
        catch (Exception failure)
        {
            // R07: a timed-out / transport-faulted in-flight request may or may
            // not have been delivered — the receipt is UNKNOWN. Keep k so a
            // same-goal retry reuses the SAME admission identity; the ledger
            // query resolves it from facts. (Only clearing is what let each
            // retry turn into a new admission.)
            _outstandingSubmitAwaitingReceipt = false;
            AppendLog($"提交结果未知：{failure.Message}。不会自动重发；"
                + "同一目标会以相同身份幂等重试，账本核对会随快照继续。");
            _ = ResolveOutstandingSubmitByQueryAsync();
            return;
        }
        AppendLog($"已受理：task {receipt.TaskId}（{receipt.Disposition}）。受理 ≠ 完成，完成以快照与事件为准。");
        // 只有新受理才追加用户行；幂等重试（AlreadyAccepted）不能重复渲染同一目标。
        if (receipt.Disposition == WorkSubmitDisposition.Accepted)
        {
            _composingNewConversation = false;
            ExitReplayOnly();

            // 同一段对话里的每一轮都是独立任务，但显示在同一条线程下：
            // 已有线程就追加，没有就为这次提交新建一条。
            if (_activeThreadId is { Length: > 0 } threadId && ThreadStore.Find(threadId) is not null)
            {
                ThreadStore.AppendTask(threadId, receipt.TaskId, goal);
            }
            else
            {
                _activeThreadId = ThreadStore.Create(_workspaceRoot, goal, receipt.TaskId).ThreadId;
            }

            // 回放缓存按线程保存：一次对话的多轮内容在同一个文件里。
            _transcriptTaskId = _activeThreadId;
            RaiseCurrentTask();
            AppendUserRow(goal, "已受理，等待入账");
        }
        ClearOutstandingSubmit();
        ConsumeDraft();
        await RefreshSnapshotCoreAsync(silent: true);
    }


    /// <summary>Continue the active task. Operator-session continuation
    /// binds the last observed focus so a stale click cannot start work on
    /// a different Task.</summary>
    private async Task ContinueAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        var selectedTaskId = SelectedTask?.TaskId;
        var named = string.Equals(Endpoint, _operatorSessionEndpoint, StringComparison.Ordinal);
        var expected = named ? _observedFocusId : null;
        if (named && expected is null)
        {
            AppendLog("先刷新命名会话的快照，再继续活动任务。");
            return;
        }
        WorkContinueResponse receipt;
        try
        {
            receipt = await connection.ContinueAsync(expectedTaskId: expected, cancellationToken: _lifetime.Token);
        }
        catch (AgentUnknownOutcomeException unknown)
        {
            AppendLog($"继续结果未知：连接在请求期间断开（{unknown.Failure.Message}）。从快照核对当前状态后再决定。");
            return;
        }
        catch (Exception failure)
        {
            AppendLog($"继续失败：{failure.Message}");
            return;
        }
        if (receipt.Disposition == WorkContinueDisposition.ExpectedTaskMismatch)
        {
            AppendLog("活动任务已变化，宿主拒绝了这次续接。请核对新快照。");
            await RefreshSnapshotCoreAsync(silent: true);
            return;
        }
        var line = $"已继续活动任务 {receipt.TaskId}（以快照和事件核对进度）。";
        if (!string.IsNullOrEmpty(selectedTaskId) && selectedTaskId != receipt.TaskId)
        {
            line += $"注意：继续的是运行的活动任务，不是当前选中的任务 {selectedTaskId}——继续动作始终跟随活动任务，不隐式切换选择或新启任务。";
        }
        AppendLog(line);
        await RefreshSnapshotCoreAsync(silent: true);
    }


    /// <summary>GUI-3: the cancel surface's phase machine. The request is
    /// shown as REQUESTED from the moment it is sent; only typed facts move
    /// it — the ack's <c>Cancelled</c> proves the barrier, <c>NoActiveTurn</c>
    /// is a fact (not a failure), and an undetermined outcome keeps the
    /// side-effect warning (the turn may or may not have stopped; nothing is
    /// re-sent). A trusted snapshot re-derives an unresolved phase once no
    /// request is in flight.</summary>
    private async Task CancelAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        if (Interlocked.CompareExchange(ref _cancelInFlight, 1, 0) != 0)
        {
            return;
        }
        try
        {
            var generation = Volatile.Read(ref _generation);
            SetCancelPhase(CancelRequestPhase.Requested, "取消请求已发出，等待服务端确认——在可信确认前不视为已停止。");
            WorkCancelResponse receipt;
            try
            {
                receipt = await connection.CancelCurrentTurnAsync(
                    cancellationToken: _lifetime.Token);
            }
            catch (AgentProtocolException failure) when (failure.IsTurnCommitInProgress)
            {
                if (!IsCurrentEra(generation, connection))
                {
                    return;
                }
                SetCancelPhase(CancelRequestPhase.CommitInProgress,
                    "取消请求到达时，本轮已进入提交，宿主拒绝了取消。");
                await RefreshSnapshotCoreAsync(silent: true);
                return;
            }
            catch (AgentUnknownOutcomeException unknown)
            {
                // A retired era already retired this phase (disconnect); its
                // verdict must not resurrect a state on the new view.
                if (!IsCurrentEra(generation, connection))
                {
                    return;
                }
                SetCancelPhase(CancelRequestPhase.Unknown,
                    $"取消结果不可确定：连接在请求期间断开（{unknown.Failure.Message}）。"
                    + "该轮可能已停止也可能未停止——副作用以快照与事件为准；不会自动重发取消请求。");
                return;
            }
            catch (Exception failure)
            {
                if (!IsCurrentEra(generation, connection))
                {
                    return;
                }
                SetCancelPhase(CancelRequestPhase.Unknown,
                    $"取消结果不可确定：{failure.Message}。该轮可能已停止也可能未停止——副作用以快照与事件为准；不会自动重发取消请求。");
                return;
            }
            if (!IsCurrentEra(generation, connection))
            {
                return;
            }
            SetCancelPhase(receipt.Ack.Status switch
            {
                TurnCancelAckStatus.Cancelled => CancelRequestPhase.Cancelled,
                _ => CancelRequestPhase.NoActiveTurn,
            }, receipt.Ack.Status switch
            {
                TurnCancelAckStatus.Cancelled =>
                    $"已确认取消（屏障已过）：generation {receipt.Ack.CancelledGeneration} → {receipt.Ack.EffectiveGeneration}。",
                _ => "当前没有活动轮次（这是事实，不是失败）。",
            });
            await RefreshSnapshotCoreAsync(silent: true);
        }
        finally
        {
            Interlocked.Exchange(ref _cancelInFlight, 0);
        }
    }

    // -----------------------------------------------------------------------
    // C3: B3 read-only review reads. Each one captures the connection era,
    // awaits the server, and applies the result ONLY through the same era plus
    // live-connection checks — a stale/disconnected read never overwrites a
    // fresher panel, and every failure leaves the panel's honest "unavailable"
    // (or its previous content) in place. These are observations: no submit,
    // no continue, no approval, no mutation.
    // -----------------------------------------------------------------------


    /// <summary>C3: loads one task's full anchor card over the B3
    /// <c>work.task_detail</c> read (triggered by selecting a task). F07: the
    /// read is bound to the selection ordinal it was issued for, so both a
    /// late success AND a late failure from a previous selection are retired
    /// instead of painting the panel that now belongs to another task.</summary>
    private async Task LoadTaskDetailAsync(string taskId, long selection)
    {
        var connection = _connection;
        if (connection is null)
        {
            TaskDetailText = DrawerUnavailableHint("任务详情");
            return;
        }
        // F07: capture the fencing token BEFORE the await; every panel write
        // below (success, failure) re-checks it against the live era.
        var era = CaptureRequestEra(selection);
        WorkTaskDetailResponse detail;
        try
        {
            detail = await connection.TaskDetailAsync(taskId, _lifetime.Token);
        }
        catch (Exception failure)
        {
            // F07: a failed read only reports "unavailable" while it is still
            // THIS era's and THIS selection's request. A late failure from a
            // replaced connection or a previous selection leaves the newer
            // panel untouched.
            if (!IsRequestCurrent(era, connection))
            {
                return;
            }
            if (!_lifetime.IsCancellationRequested)
            {
                AppendLog($"任务详情读取失败：{failure.Message}");
            }
            TaskDetailText = "任务详情：读取失败（unavailable）。";
            ClearTaskDetail();
            return;
        }
        if (!IsRequestCurrent(era, connection))
        {
            return; // a newer connection or selection owns the panel now
        }
        TaskDetailText = RenderTaskDetail(detail);
        ApplyTaskDetail(detail);
        try
        {
            var actions = await connection.TaskVerificationActionsAsync(taskId, _lifetime.Token);
            if (IsRequestCurrent(era, connection))
            {
                TaskDetailText = RenderTaskDetail(detail) + "\n\n" + RenderVerificationActions(actions);
            }
        }
        catch (Exception error)
        {
            if (!IsRequestCurrent(era, connection) || _lifetime.IsCancellationRequested)
            {
                return;
            }
            if (error is not (NotSupportedException or AgentProtocolException { Error.Code: "route.unsupported" }))
            {
                AppendLog($"验证动作读取失败：{error.Message}");
            }
            TaskDetailText = RenderTaskDetail(detail) + "\n\n验证动作：读取不可用。";
        }
    }


    /// <summary>Renders the typed anchor card. Every field is the task anchor's
    /// own projection (safe to show); the panel never invents a plan or open
    /// loop from event prose — those arrive only as typed anchor fields.</summary>
    private static string RenderTaskDetail(WorkTaskDetailResponse detail)
    {
        var lines = new List<string>
        {
            $"任务 {detail.TaskId} · {detail.Status} · anchor r{detail.AnchorRevision}",
            $"目标：{detail.Goal}",
        };
        var anchor = detail.Anchor;
        lines.Add($"当前解释：{anchor.CurrentInterpretation}");
        if (anchor.Constraints.Count > 0)
        {
            lines.Add("约束：");
            lines.AddRange(anchor.Constraints.Select(text => $"  - {text}"));
        }
        if (anchor.AcceptanceCriteria.Count > 0)
        {
            lines.Add("验收标准：");
            lines.AddRange(anchor.AcceptanceCriteria.Select(text => $"  - {text}"));
        }
        if (anchor.PlanProgress.Count > 0)
        {
            lines.Add("计划进度：");
            lines.AddRange(anchor.PlanProgress.Select(text => $"  - {text}"));
        }
        if (anchor.OpenLoops.Count > 0)
        {
            lines.Add("open loops：");
            lines.AddRange(anchor.OpenLoops.Select(text => $"  - {text}"));
        }
        if (anchor.NextAction.Length > 0)
        {
            lines.Add($"下一步（建议，非完成判定）：{anchor.NextAction}");
        }
        return string.Join('\n', lines);
    }


    /// <summary>
    /// 自检用：直接设置工件续页游标。工件正文只能靠宿主返回才有，
    /// 自检不连宿主，但「有没有下一页」这类判断逻辑仍然值得守。
    /// </summary>
    internal void SetArtifactCursorForSelfCheck(ulong? nextOffset) => ArtifactNextOffset = nextOffset;


    /// <summary>
    /// 本轮结束时的改动汇总。只取「时间戳不早于本轮开始」的变更记录，
    /// 所以它说的是「本轮开始之后宿主记录的写入」，不是推断。
    /// </summary>
    private async Task AppendTurnChangesAsync(DateTime turnStartedAt)
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        var sinceMs = new DateTimeOffset(turnStartedAt).ToUnixTimeMilliseconds();
        WorkChangesResponse response;
        try
        {
            response = await connection.ReadChangesAsync(limit: MaxRenderedChanges, cancellationToken: _lifetime.Token);
        }
        catch (Exception failure)
        {
            AppendLog($"读取本轮改动失败：{failure.Message}");
            return;
        }
        var items = response.Changes
            .Where(change => (long)change.TimestampMs >= sinceMs)
            .Where(change => !string.IsNullOrWhiteSpace(change.Path))
            .GroupBy(change => change.Path!, StringComparer.OrdinalIgnoreCase)
            .Select(group => new ChangeItem
            {
                Path = group.Key,
                DeltaBytes = group.Sum(change => (long)change.BytesAfter - (long)change.BytesBefore),
                Changes = group.Count(),
            })
            .OrderByDescending(item => Math.Abs(item.DeltaBytes))
            .Take(8)
            .ToList();
        if (items.Count == 0)
        {
            return;
        }
        var row = new ChangesSummaryRow
        {
            Title = $"本轮改动了 {items.Count} 个文件（宿主变更日志）",
            Items = items,
            TimeLabel = DateTime.Now.ToString("HH:mm"),
            At = DateTime.Now,
        };
        AddTranscriptRow(row);
        AfterTranscriptAppend();
    }


    /// <summary>C3: refreshes the change journal over the B3
    /// <c>work.changes</c> read (newest first, bounded).</summary>
    private async Task RefreshChangesAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            ChangesStatusText = DrawerUnavailableHint("变更日志");
            return;
        }
        var era = CaptureRequestEra();
        WorkChangesResponse changes;
        try
        {
            changes = await connection.ReadChangesAsync(
                limit: MaxRenderedChanges, cancellationToken: _lifetime.Token);
        }
        catch (Exception failure)
        {
            // F07: a late failure from a replaced era must not clear a fresh
            // panel — only report it while this request is still current.
            if (!IsRequestCurrent(era, connection))
            {
                return;
            }
            if (!_lifetime.IsCancellationRequested)
            {
                AppendLog($"变更读取失败：{failure.Message}");
            }
            ChangesStatusText = "变更日志：读取失败（unavailable）。";
            return;
        }
        if (!IsRequestCurrent(era, connection))
        {
            return;
        }
        var rows = changes.Changes
            .Take(MaxRenderedChanges)
            .Select(ChangeRowViewModel.From)
            .ToArray();
        Changes.ReplaceWith(rows);
        // 同一文件的多次改动合成一组：条目多时先看「动过哪些文件」，再按需展开。
        var groups = changes.Changes
            .Take(MaxRenderedChanges)
            .GroupBy(change => string.IsNullOrEmpty(change.Path)
                ? change.EntryIdentity ?? "（无路径）"
                : change.Path!)
            .Select(group => new ChangeGroupViewModel
            {
                Path = group.Key,
                Items = group.Select(ChangeRowViewModel.From).ToArray(),
                TotalDeltaBytes = group.Sum(ChangeRowViewModel.DeltaBytes),
            })
            // 有路径的组排在前面（那才是「动过哪些文件」），无路径的兜底组垫底。
            .OrderByDescending(group => group.Path != "（无路径）")
            .ThenByDescending(group => group.Items.Count)
            .ToArray();
        ChangeGroups.ReplaceWith(groups);
        ChangesStatusText = changes.Changes.Count > MaxRenderedChanges
            ? $"变更日志：显示最新 {MaxRenderedChanges} 条（服务端返回 {changes.Changes.Count} 条）。"
            : $"变更日志：{rows.Length} 条（按序，最新优先）。";
    }


    /// <summary>C3/C2: reads one artifact by reference over the B3/PLATFORM-2
    /// paged read. A fresh read restarts the review window at byte 0; the
    /// response's own size/cursor facts drive the honest header and the
    /// 「下一页」 command. Reads are observations — they never re-trigger a
    /// model or tool side effect.</summary>
    private Task ReadArtifactAsync()
    {
        var connection = _connection;
        var reference = ArtifactReference.Trim();
        if (connection is null)
        {
            ArtifactText = DrawerUnavailableHint("工件");
            return Task.CompletedTask;
        }
        if (reference.Length == 0)
        {
            ArtifactText = "工件：未提供引用（unavailable）。";
            return Task.CompletedTask;
        }
        return ReadArtifactIntoWindowAsync(connection, reference, offset: 0, resetWindow: true);
    }


    /// <summary>C2: continues the current paging session from the server's
    /// own cursor. Disabled at eof by the command's gate; a stale-era or
    /// failed continuation leaves the window untouched.</summary>
    private Task ReadNextArtifactPageAsync()
    {
        var connection = _connection;
        if (connection is null
            || _artifactNextOffset is not { } next
            || _artifactSessionReference is not { } reference)
        {
            return Task.CompletedTask;
        }
        return ReadArtifactIntoWindowAsync(connection, reference, offset: next, resetWindow: false);
    }


    /// <summary>C2: jumps to the artifact's last window (a one-byte probe
    /// learns the size, then the final window is read fresh). Key conclusions
    /// at the tail of a large artifact are reachable in two read-only calls
    /// instead of paging through everything.</summary>
    private async Task ReadArtifactTailAsync()
    {
        var connection = _connection;
        var reference = ArtifactReference.Trim();
        if (connection is null)
        {
            ArtifactText = DrawerUnavailableHint("工件");
            return;
        }
        if (reference.Length == 0)
        {
            ArtifactText = "工件：未提供引用（unavailable）。";
            return;
        }
        if (Interlocked.CompareExchange(ref _artifactReadInFlight, 1, 0) != 0)
        {
            return;
        }
        ulong tailOffset;
        try
        {
            var era = CaptureRequestEra();
            WorkArtifactResponse probe;
            try
            {
                probe = await connection.ReadArtifactAsync(
                    reference, maxBytes: 1, offset: 0, cancellationToken: _lifetime.Token);
            }
            catch (Exception failure)
            {
                if (!IsRequestCurrent(era, connection) || _lifetime.IsCancellationRequested)
                {
                    return;
                }
                AppendLog($"工件读取失败：{failure.Message}");
                ArtifactText = "工件：读取失败（unavailable）。";
                return;
            }
            if (!IsRequestCurrent(era, connection))
            {
                return;
            }
            tailOffset = probe.SizeBytes <= WorkArtifactRequest.MaxArtifactReadBytes
                ? 0UL
                : probe.SizeBytes - WorkArtifactRequest.MaxArtifactReadBytes;
        }
        finally
        {
            Interlocked.Exchange(ref _artifactReadInFlight, 0);
        }
        await ReadArtifactIntoWindowAsync(connection, reference, offset: tailOffset, resetWindow: true);
    }


    /// <summary>The one paged-read path: era-fenced wire call, then the
    /// window apply. The sealed artifact is immutable, so consecutive pages
    /// re-verify the same identity — paging cannot quietly switch versions.</summary>
    private async Task ReadArtifactIntoWindowAsync(
        IAgentConnection connection, string reference, ulong offset, bool resetWindow)
    {
        if (Interlocked.CompareExchange(ref _artifactReadInFlight, 1, 0) != 0)
        {
            return;
        }
        try
        {
            var era = CaptureRequestEra();
            WorkArtifactResponse page;
            try
            {
                page = await connection.ReadArtifactAsync(
                    reference,
                    maxBytes: WorkArtifactRequest.MaxArtifactReadBytes,
                    offset: offset,
                    cancellationToken: _lifetime.Token);
            }
            catch (Exception failure)
            {
                // F07 fencing: a stale era's failure never overwrites the panel.
                if (!IsRequestCurrent(era, connection))
                {
                    return;
                }
                if (!_lifetime.IsCancellationRequested)
                {
                    AppendLog($"工件读取失败：{failure.Message}");
                }
                ArtifactText = "工件：读取失败（unavailable）。";
                return;
            }
            if (!IsRequestCurrent(era, connection))
            {
                return;
            }
            ApplyArtifactPage(reference, page, resetWindow);
        }
        finally
        {
            Interlocked.Exchange(ref _artifactReadInFlight, 0);
        }
    }


    private void ApplyArtifactPage(string reference, WorkArtifactResponse page, bool resetWindow)
    {
        byte[] body;
        try
        {
            body = Convert.FromBase64String(page.ContentBase64);
        }
        catch (FormatException)
        {
            // The client-side validator already rejected invalid base64; this
            // defensive fallback never renders a guessed body.
            ArtifactText = "工件：读取失败（响应不是合法 base64）.";
            return;
        }
        if (resetWindow || _artifactSessionReference != page.Reference)
        {
            _artifactWindow.Clear();
            _artifactWindowStart = page.Offset;
        }
        _artifactSessionReference = page.Reference;
        _artifactWindow.AddRange(body);

        // Bounded window: release the OLDEST bytes at the hard cap, never
        // silently — the panel names the release, and the full artifact stays
        // on the host (re-「读取」 restarts from byte 0).
        var releaseNote = string.Empty;
        while (_artifactWindow.Count > MaxArtifactWindowBytes)
        {
            var cut = _artifactWindow.Count / 4;
            while (cut < _artifactWindow.Count && (_artifactWindow[cut] & 0xC0) == 0x80)
            {
                cut++; // never release half a UTF-8 sequence: cut before a lead byte
            }
            _artifactWindow.RemoveRange(0, cut);
            _artifactWindowStart += (ulong)cut;
            releaseNote = "…（窗口已达上限，最旧的字节已从面板释放；重新「读取」可回到开头）…\n";
        }

        _artifactNextOffset = page.NextOffset;
        ArtifactNextOffset = page.NextOffset;

        // Incremental UTF-8 across page boundaries: a multibyte character cut
        // by the page edge is held back (bytes stay in the window) instead of
        // rendering a replacement character; the next page completes it. At
        // eof everything is decoded as-is.
        var displayBytes = page.Truncated
            ? _artifactWindow.GetRange(0, _artifactWindow.Count - IncompleteUtf8TailLength(_artifactWindow))
            : _artifactWindow.ToList();
        var text = Encoding.UTF8.GetString(displayBytes.ToArray());
        var tailNote = page.Truncated && displayBytes.Count < _artifactWindow.Count
            ? "\n（末尾多字节字符被页边界切分，读取下一页后补全）"
            : string.Empty;
        var eofNote = page.Truncated
            ? $"后续还有（下一页从字节 {page.NextOffset} 开始）"
            : "已到文件末尾（eof）";
        var header = $"工件 {page.Reference}：{page.SizeBytes} 字节"
            + $" · 窗口 [{_artifactWindowStart},{_artifactWindowStart + (ulong)_artifactWindow.Count})"
            + $" · {eofNote}"
            + $" · 每页至多 {WorkArtifactRequest.MaxArtifactReadBytes} 字节";
        ArtifactText = $"{header}\n{releaseNote}{text}{tailNote}";
        ArtifactSummary = $"工件 {page.Reference}";
        _artifactBody = releaseNote + text + tailNote;
        ArtifactSizeText = $"{page.SizeBytes} 字节 · 窗口 [{_artifactWindowStart},{_artifactWindowStart + (ulong)_artifactWindow.Count})";
        Raise(nameof(ArtifactSizeText));
        Raise(nameof(ArtifactBody));
        Raise(nameof(HasArtifactBody));
        RebuildArtifactLines();
        Raise(nameof(ArtifactNextText));
        AsyncCommands.RaiseCanExecute();
    }


    /// <summary>C3: refreshes the read-only context summary over the B3
    /// <c>work.context</c> read (bounded).</summary>
    private async Task RefreshContextAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            ContextStatusText = DrawerUnavailableHint("只读 Context");
            return;
        }
        var era = CaptureRequestEra();
        WorkContextResponse context;
        try
        {
            context = await connection.ReadContextAsync(
                limit: MaxRenderedContextItems, cancellationToken: _lifetime.Token);
        }
        catch (Exception failure)
        {
            if (!IsRequestCurrent(era, connection))
            {
                return; // stale era: never overwrite a newer panel with a failure
            }
            if (!_lifetime.IsCancellationRequested)
            {
                AppendLog($"上下文读取失败：{failure.Message}");
            }
            ContextStatusText = "只读 Context：读取失败（unavailable）。";
            return;
        }
        if (!IsRequestCurrent(era, connection))
        {
            return;
        }
        var rows = context.Items
            .Take(MaxRenderedContextItems)
            .Select(ContextItemRowViewModel.From)
            .ToArray();
        ContextItems.ReplaceWith(rows);
        ContextStatusText = context.Items.Count > MaxRenderedContextItems
            ? $"只读 Context：显示 {MaxRenderedContextItems} 条（引擎共有 {context.Items.Count} 条）。"
            : $"只读 Context：{rows.Length} 条。";
    }


    /// <summary>
    /// F07: one read-only request's fencing token. A panel update is only
    /// allowed when ALL of the following still hold:
    /// <list type="bullet">
    /// <item>the connection epoch (generation) the request started under is
    /// still the live one — a disconnect or reconnect retires it;</item>
    /// <item>the exact connection instance that served the request is still
    /// installed — a rebuilt session is a different object;</item>
    /// <item>for per-selection reads, the selection the request was issued
    /// for is still the current one — task A's late answer must never land on
    /// task B's panel.</item>
    /// </list>
    /// The SAME token gates the success, failure and finally paths, so a late
    /// error from a replaced era can no longer overwrite a fresh panel with
    /// "unavailable". Captured once per request at issue time; evaluated
    /// exactly once when the await settles.
    /// </summary>
    private readonly record struct RequestEra(long Selection)
    {
        /// <summary>A read not bound to any particular task selection
        /// (changes / artifact / context / snapshot).</summary>
        public static readonly RequestEra Unbound = new(0);
    }


    /// <summary>Monotonic selection ordinal: incremented every time
    /// <see cref="SelectedTask"/> changes (including to null), so a slow
    /// task-detail read for a previous selection is retired.</summary>
    private long _selectionSequence;


    private async Task RespondApprovalAsync(string requestId, ApprovalDecision decision)
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        ApprovalRespondResponse outcome;
        try
        {
            outcome = await connection.RespondApprovalAsync(requestId, decision, _lifetime.Token);
        }
        catch (Exception failure)
        {
            // Approval answers are never retried here: a lost answer could
            // mean the decision was or was not delivered. Re-snapshot and
            // decide again from facts.
            AppendLog($"审批 {requestId} 未送达：{failure.Message}。请刷新快照后基于事实重新决定；不会自动重发。");
            await RefreshSnapshotCoreAsync(silent: true);
            return;
        }
        AppendLog(outcome.Outcome == ApprovalRespondOutcome.Delivered
            ? $"审批 {requestId} 已送达：{decision}。"
            : $"审批 {requestId} 已不在待决（迟到或重复），当前事实被返回。");
        await RefreshSnapshotCoreAsync(silent: true);
    }


    /// <summary>The one disconnect path: drops the connection era, releases
    /// the session/fixture, stops the pump's input, and clears rows WITH
    /// their command registrations.</summary>
    private async Task DisconnectCoreAsync()
    {
        Interlocked.Increment(ref _generation);
        var connection = _connection;
        _connection = null;
        _deltaCoalescer?.Flush();
        _deltaCoalescer?.Dispose(); // stop the pending flush timer (N7)
        _deltaCoalescer = null;
        if (connection is not null)
        {
            await connection.DisposeAsync();
        }
        _reconnectFailures = 0; // a new connection era counts its own losses
        // F07: drop the retired era's buffered handoff — its pending events
        // carry a dead connection (dropped by HandleEvent) and its coalesced
        // delta text has no per-item stamp. The delta buffer's own era alone
        // would not retire it: if a NEW connection had already been installed
        // when a stale drain ran, the stamp would still match a live object
        // only by accident of ordering, so the buffer is cleared here, at the
        // single era boundary, together with the panels.
        lock (_handoffGate)
        {
            _pendingUiEvents.Clear();
            _pendingUiDelta.Clear();
            _deltaEraConnection = null;
            _queuedDeltaChars = 0;
            // C4: the cost account belongs to the connected era. A retired
            // connection's round counters are dropped with its buffers —
            // they are re-accumulated from typed facts on the live era.
            ResetCostAccount();
        }
        IsConnected = false;
        BannerText = string.Empty;
        // GUI-3: a disconnected era can never confirm a pending cancel; the
        // phase is retired here (a late ack is dropped by the era guard in
        // CancelAsync's snapshot path — the state below stays honest).
        SetCancelPhase(CancelRequestPhase.Idle, "已断开：未决的取消请求状态失效；重连后以快照为准。");
        Tasks.ReplaceWith([]);
        ApplyApprovals([]);
        // C3: the review panels are honest on disconnect — no stale server
        // facts survive into the next era.
        SelectedTask = null;
        TaskDetailText = DrawerUnavailableHint("任务详情");
        ClearTaskDetail();
        Changes.ReplaceWith([]);
        ChangeGroups.ReplaceWith([]);
        ChangesStatusText = DrawerUnavailableHint("变更日志");
        ArtifactText = DrawerUnavailableHint("工件");
        // C2: the paging session belongs to the retired era — window, cursor
        // and identity all reset, so nothing leaks into the next connection.
        _artifactWindow.Clear();
        _artifactSessionReference = null;
        _artifactNextOffset = null;
        ArtifactNextOffset = null;
        ContextItems.ReplaceWith([]);
        ContextStatusText = DrawerUnavailableHint("只读 Context");
        AsyncCommands.RaiseCanExecute();
    }

}
