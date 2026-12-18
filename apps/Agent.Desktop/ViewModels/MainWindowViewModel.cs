using System.Collections.ObjectModel;
using System.IO;
using System.Text;
using System.Windows.Input;
using Avalonia.Media;
using FocusAgent.Client;
using FocusAgent.Desktop.Fixture;
using FocusAgent.Desktop.Infrastructure;


namespace FocusAgent.Desktop.ViewModels;

public sealed partial class MainWindowViewModel : ObservableObject, IAsyncDisposable
{
    /// <summary>G3: bounded retained data — the lists never grow past these.</summary>
    private const int MaxRenderedTasks = 200;

    /// <summary>N4: output retention bounds, drilled by the lifecycle tests.</summary>
    internal const int MaxOutputLines = 400;

    internal const int MaxOutputBytes = 64 * 1024;


    private readonly IUiDispatcher _ui;

    private readonly CancellationTokenSource _lifetime = new();

    private const int MaxPendingDeltaChars = MaxOutputBytes;


    private readonly object _handoffGate = new();

    private bool _uiDrainPosted;


    /// <summary>Event-driven refresh coalescing: at most one queued refresh.</summary>
    private int _refreshQueued;


    private int _disposed;


    private string? _outstandingSubmitGoal;


    /// <summary>R07: true while the outstanding submit is still awaiting its
    /// receipt (Pending); false once the receipt is lost or unknown, so the
    /// ledger query may resolve the key from facts. A PENDING submit must
    /// never be resolved by a concurrent refresh — that is what keeps a
    /// same-goal retry on the SAME client_request_id instead of a new
    /// admission.</summary>
    private bool _outstandingSubmitAwaitingReceipt;


    private readonly StringBuilder _outputBuilder = new();

    private readonly DispatcherTimerHolder _fallbackTimer;



    private string _goalInput = string.Empty;

    private ulong _watermark;

    private string _focusText = "—";

    private string _focusTitle = "新对话";

    // 占位词约定（全项目一致，勿再引入第五种说法）：
    //   未连接 = 连接不存在；
    //   未读取 = 本机还没去读（点「刷新」可改变）；
    //   未报告 = 宿主/服务端没提供该字段（我们拿不到，不能编）；
    //   不可用 = 某项能力当前不可用（如剪贴板读写失败），不是"数据缺失"。
    private string _runStateText = "运行状态：快照未读取（unavailable）。";

    private string _runStateBadge = "未知";

    private string _planText = "计划 / open loops：未读取任务锚点（unavailable）。";


    private bool _turnRunning;

    private bool _isEventStreamEnded;


    /// <summary>事件流反复结束时的自动重建次数上限，避免无限重连。</summary>
    private const int MaxStreamEndRebuilds = 3;


    private int _streamEndRebuilds;


    private string _runConfigText = "运行配置：未读取（unavailable）。";

    private string _backpressureText = "存储背压：未读取（unavailable）。";


    /// <summary>宿主本轮实际生效的运行配置（快照 effective_config）。</summary>
    public string RunConfigText
    {
        get => _runConfigText;
        private set => Set(ref _runConfigText, value);
    }


    /// <summary>上下文存储的背压状态；null 表示宿主没报，不能当成「正常」。</summary>
    /// <summary>键值行里不要重复标签：去掉文案自带的「存储背压：」前缀。</summary>
    public string BackpressureValue
    {
        get
        {
            const string prefix = "存储背压：";
            var text = BackpressureText;
            return text.StartsWith(prefix, StringComparison.Ordinal) ? text[prefix.Length..] : text;
        }
    }


    public string BackpressureText
    {
        get => _backpressureText;
        private set => Set(ref _backpressureText, value);
    }


    /// <summary>刚提交的目标对应的用户行：用于把「已入账/已读取」贴回原来那一行。</summary>
    private UserMessageRow? _pendingGoalRow;


    /// <summary>按 input_id 记住 steer 提示行，让生命周期原地更新。</summary>
    private readonly Dictionary<string, NoticeRow> _steerNotices = new(StringComparer.Ordinal);


    /// <summary>
    /// 本轮是否有回合在运行。只来自快照的 continue_readiness（reason=turn_running），
    /// 不从事件流猜：这是「发送」该走 steer 还是 submit 的依据。
    /// </summary>
    public bool TurnRunning
    {
        get => _turnRunning;
        private set
        {
            if (Set(ref _turnRunning, value))
            {
                Raise(nameof(SubmitHintText));
                Raise(nameof(PrimaryActionGlyph));
                Raise(nameof(PrimaryActionToolTip));
                Raise(nameof(SubmitBlockReason));
                Raise(nameof(CanSubmit));
                Raise(nameof(HeaderStatusText));
                Raise(nameof(HeaderStatusBrush));
                if (value)
                {
                    _turnSubmittedAt = DateTime.UtcNow;
                    _firstTokenAt = null;
                    _turnCompletedAt = null;
                    _roundCompactions = 0;
                    Raise(nameof(CompactionVisibilityText));
                }
                else if (_turnSubmittedAt is not null)
                {
                    _turnCompletedAt = DateTime.UtcNow;
                }
                Raise(nameof(TurnTimingText));
                Raise(nameof(TurnThroughputText));
            }
        }
    }


    // 三个本机时间点：提交、首个增量到达、回合结束。
    private DateTime? _turnSubmittedAt;
    private DateTime? _firstTokenAt;
    private DateTime? _turnCompletedAt;

    /// <summary>
    /// 回合耗时与首字延迟。全部是本机观测：
    /// 「首字」= 首个 assistant 增量到达，不是 provider 的首 token 时刻。
    /// </summary>
    public string TurnTimingText
    {
        get
        {
            if (_turnSubmittedAt is not { } start)
            {
                return "回合耗时：还没有提交过回合。";
            }
            if (_turnCompletedAt is { } end)
            {
                var total = (end - start).TotalSeconds;
                var ttft = _firstTokenAt is { } first ? (first - start).TotalSeconds : (double?)null;
                return ttft is { } value
                    ? $"本轮：首字 {value:0.00}s · 总计 {total:0.0}s"
                    : $"本轮：总计 {total:0.0}s（没有观测到增量）";
            }
            var running = (DateTime.UtcNow - start).TotalSeconds;
            return $"本轮进行中：已 {running:0.0}s";
        }
    }

    /// <summary>自检用：直接给定首字与总计秒数（不依赖真实回合）。</summary>
    internal void SetTurnTimingForTests(double ttftSeconds, double totalSeconds)
    {
        var now = DateTime.UtcNow;
        _turnSubmittedAt = now - TimeSpan.FromSeconds(totalSeconds);
        _firstTokenAt = _turnSubmittedAt + TimeSpan.FromSeconds(ttftSeconds);
        _turnCompletedAt = now;
        Raise(nameof(TurnTimingText));
        Raise(nameof(TurnThroughputText));
    }

    /// <summary>
    /// 主操作按钮的图形：空闲是发送箭头，运行中是停止方块。
    /// 两种状态共用一个位置，避免「发送」和「停止」并排导致误点。
    /// </summary>
    public string PrimaryActionGlyph => TurnRunning ? "■" : "↑";

    /// <summary>
    /// 主操作是否可发送：有内容且没有在跑。
    /// 用它区分「亮蓝可点」与「灰底不可点」两个独立外观，
    /// 而不是把亮蓝整体压到 35% 透明度——那会变成脏的深蓝。
    /// </summary>
    /// <summary>
    /// 现在为什么发不出去（空字符串表示可以发）。
    /// 以前主按钮只判断"有没有内容"，未连接或恢复栅栏时按钮仍是亮蓝可点，
    /// 点下去 SubmitAsync 直接 return——用户得不到任何反馈。
    /// 现在按钮变灰，并且原因写在悬停提示里。
    /// </summary>
    public string SubmitBlockReason => !IsConnected
        ? "未连接宿主：先点亮顶部「连接」"
        : AuthorityFenceText.Length > 0
            ? AuthorityFenceText
            : string.Empty;

    public bool CanSubmit => !TurnRunning
        && SubmitBlockReason.Length == 0
        && (GoalInput.Trim().Length > 0 || Attachments.Count > 0);

    public string PrimaryActionToolTip => TurnRunning
        ? "请求取消当前回合（等价于 /stop）"
        : SubmitBlockReason.Length > 0
            ? SubmitBlockReason
            : "发送新任务（Enter）；Shift+Enter 换行";

    /// <summary>权限模式的颜色：完全访问会放大风险，用警示色而不是普通灰。</summary>
    /// <summary>
    /// 外观切换后刷新由 C# 计算出来的笔刷（StatusPalette 依赖 AppTheme.IsLight）。
    /// XAML 里的 StaticResource 会随主题变体重新解析，但 VM 上算好的笔刷不会自己变。
    /// </summary>
    internal void RefreshThemeDependentBrushes()
    {
        Raise(nameof(ComposerBorderBrush));
        Raise(nameof(PermissionModeBrush));
        Raise(nameof(RunStateBadgeBrush));
        Raise(nameof(PruneButtonBrush));

        // 行对象上的笔刷也是 C# 算的：不刷就会停在旧主题的颜色。
        foreach (var row in Transcript)
        {
            row.RefreshThemeBrushes();
        }
        foreach (var group in ChangeGroups)
        {
            group.RefreshThemeBrushes();
        }
        foreach (var row in Changes)
        {
            row.RefreshThemeBrushes();
        }
        foreach (var row in ContextItems)
        {
            row.RefreshThemeBrushes();
        }
    }

    public Avalonia.Media.IBrush PermissionModeBrush => _permissionMode switch
    {
        2 => StatusPalette.CautionMode,
        1 => StatusPalette.Muted,
        _ => StatusPalette.MutedDim,
    };

    /// <summary>输入框下方的动作说明：运行中说明这次输入会插进当前回合。</summary>
    public string SubmitHintText => TurnRunning
        ? "运行中：发送 = 插入指令到当前回合"
        : "发送 = 以新目标建立任务（当前任务仍在时不会覆盖它）";

    /// <summary>
    /// 「继续本轮」自己的提示：只说这一件事，不再顺带解释发送按钮。
    /// </summary>
    public string ContinueHintText => HasCurrentTask
        ? "沿当前任务继续下一步（不新建任务）"
        : "没有可继续的当前任务";

    private string _bannerText = string.Empty;

    private string _workspaceRoot = string.Empty;


    /// <summary>自检用：直接设工作区根（正常路径由快照写入）。</summary>
    internal void ApplyWorkspaceForTests(string root) => WorkspaceRoot = root;

    /// <summary>宿主绑定的工作区根（快照里的 canonical 投影）；空表示尚未拿到快照。</summary>
    public string WorkspaceRoot
    {
        get => _workspaceRoot;
        private set
        {
            if (Set(ref _workspaceRoot, value))
            {
                Raise(nameof(WorkspaceName));
                Raise(nameof(WindowTitle));
                Raise(nameof(HeaderBreadcrumb));
                Raise(nameof(HasWorkspace));
            // 首屏引导依赖工作区状态：不通知就会停在"还没有选择工作区"或反之。
            Raise(nameof(EmptyStateLead));
            Raise(nameof(ShowProjectSuggestions));
                Raise(nameof(WorkspaceDisplay));
                // 状态摘要里带着工作区名：不通知就会一直显示绑定前的「未绑定工作区」。
                Raise(nameof(StatusSummary));
            }
        }
    }


    public bool HasWorkspace => _workspaceRoot.Length > 0;


    /// <summary>展示用工作区文本：未连接时明确写「未绑定」，不显示空白。</summary>
    public string WorkspaceDisplay => _workspaceRoot.Length > 0 ? _workspaceRoot : "未绑定工作区";


    /// <summary>最近打开过的工作区（不含当前），来自本机偏好。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ProjectItem> RecentProjects { get; } = [];


    public bool HasRecentProjects => RecentProjects.Count > 0;


    private void RefreshRecentProjects()
    {
        var current = _workspaceRoot.TrimEnd('\\', '/');
        var items = ProjectStore.Load()
            .Where(entry => !string.Equals(
                entry.Path.TrimEnd('\\', '/'), current, StringComparison.OrdinalIgnoreCase))
            .Select(entry => new ProjectItem(entry.Name, entry.Path, entry.Pinned));
        RecentProjects.ReplaceWith(items);
        Raise(nameof(HasRecentProjects));
    }


    /// <summary>侧栏「置顶」区的项目节点。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ProjectNode> PinnedProjects { get; } = [];


    /// <summary>侧栏「项目」区的项目节点（当前项目在最前）。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ProjectNode> ProjectNodes { get; } = [];


    public bool HasPinnedProjects => PinnedProjects.Count > 0;


    private void RaisePendingBadge() => Raise(nameof(PendingBadgeText));


    private bool _pinnedSectionExpanded = true;

    private bool _projectsSectionExpanded = true;


    public bool PinnedSectionExpanded
    {
        get => _pinnedSectionExpanded;
        set
        {
            if (Set(ref _pinnedSectionExpanded, value))
            {
                Raise(nameof(PinnedSectionGlyph));
            }
        }
    }


    public bool ProjectsSectionExpanded
    {
        get => _projectsSectionExpanded;
        set
        {
            if (Set(ref _projectsSectionExpanded, value))
            {
                Raise(nameof(ProjectsSectionGlyph));
            }
        }
    }


    public string PinnedSectionGlyph => _pinnedSectionExpanded ? "▾" : "▸";


    public string ProjectsSectionGlyph => _projectsSectionExpanded ? "▾" : "▸";


    /// <summary>
    /// 重建侧栏项目树。
    ///
    /// 事实来源：当前项目的任务取自快照投影（<see cref="Tasks"/>），对话取自本机
    /// 历史索引；其他项目只有本机历史索引。这里不推断任何任务状态，也不把历史
    /// 说成当前事实。
    /// </summary>
    private void RebuildProjectTree()
    {
        var expandedByPath = PinnedProjects.Concat(ProjectNodes)
            .GroupBy(node => NormalizePath(node.Path), StringComparer.OrdinalIgnoreCase)
            .ToDictionary(group => group.Key, group => group.First().IsExpanded, StringComparer.OrdinalIgnoreCase);

        var nodes = new List<ProjectNode>();

        // 当前项目：任务 + 本机历史。
        var currentNode = new ProjectNode
        {
            Name = WorkspaceName.Length > 0 ? WorkspaceName : "当前项目",
            Path = _workspaceRoot,
            IsCurrent = true,
        };

        foreach (var conversation in LocalHistory)
        {
            currentNode.Conversations.Add(conversation);
        }
        nodes.Add(currentNode);

        // 其他项目：只有本机历史索引。
        foreach (var summary in OtherProjects)
        {
            var node = new ProjectNode
            {
                Name = summary.Name,
                Path = summary.Path,
                IsPinned = summary.Pinned,
            };
            foreach (var conversation in summary.Conversations)
            {
                node.Conversations.Add(conversation);
            }
            nodes.Add(node);
        }

        foreach (var node in nodes)
        {
            if (expandedByPath.TryGetValue(NormalizePath(node.Path), out var expanded))
            {
                node.IsExpanded = expanded;
            }
            else
            {
                // 首次出现默认展开：用户需要先看到内容，再决定收起。
                node.IsExpanded = true;
            }
        }


        PinnedProjects.ReplaceWith(nodes.Where(node => node.IsPinned && !node.IsCurrent));
        ProjectNodes.ReplaceWith(nodes.Where(node => !node.IsPinned || node.IsCurrent));
        Raise(nameof(HasPinnedProjects));
        // 空态「继续上次」依赖这份投影：节点重建后必须重新求值，否则永远不显示。
        Raise(nameof(HasLastConversation));
        Raise(nameof(LastConversation));
        Raise(nameof(LastConversationResumeText));
    }


    /// <summary>折叠/展开一个项目节点。</summary>
    public void ToggleProjectNode(ProjectNode node) => node.IsExpanded = !node.IsExpanded;


    public bool HasCurrentTask => CurrentTaskId.Length > 0;


    /// <summary>某任务已保存的本机备注（没有返回空串）。</summary>
    public string NoteForTask(string taskId) =>
        LocalHistory.FirstOrDefault(item => item.TaskId == taskId)?.Note ?? string.Empty;


    private bool _isGlobalSearchOpen;

    private string _globalQuery = string.Empty;


    public bool IsGlobalSearchOpen
    {
        get => _isGlobalSearchOpen;
        set => Set(ref _isGlobalSearchOpen, value);
    }


    /// <summary>全局搜索词；只搜本机可得的文本（项目名、线程标题、备注）。</summary>
    public string GlobalQuery
    {
        get => _globalQuery;
        set
        {
            if (Set(ref _globalQuery, value))
            {
                RunGlobalSearch();
            }
        }
    }


    public System.Collections.ObjectModel.ObservableCollection<GlobalSearchHit> GlobalHits { get; } = [];


    public string GlobalSearchStatus => _globalQuery.Trim().Length == 0
        ? "输入关键词搜索项目、对话目标与本机备注"
        : GlobalHits.Count == 0
            ? "没有匹配的对话"
            : $"{GlobalHits.Count} 条结果";


    public void OpenGlobalSearch()
    {
        IsGlobalSearchOpen = true;
        RunGlobalSearch();
    }


    public void CloseGlobalSearch()
    {
        IsGlobalSearchOpen = false;
        GlobalQuery = string.Empty;
    }


    /// <summary>
    /// 跨项目搜索。数据只来自本机：线程标题、项目名/路径、本机备注。
    /// 不声称这是服务端历史。
    /// </summary>
    private void RunGlobalSearch()
    {
        GlobalHits.Clear();
        var query = _globalQuery.Trim();
        if (query.Length > 0)
        {
            var names = ProjectStore.Load()
                .GroupBy(entry => NormalizePath(entry.Path), StringComparer.OrdinalIgnoreCase)
                .ToDictionary(group => group.Key, group => group.First().Name, StringComparer.OrdinalIgnoreCase);

            foreach (var thread in ThreadStore.Load().OrderByDescending(thread => thread.LastActivityUtc))
            {
                var projectName = names.TryGetValue(NormalizePath(thread.WorkspaceRoot), out var stored)
                    ? stored
                    : System.IO.Path.GetFileName(thread.WorkspaceRoot.TrimEnd('\\', '/'));

                var note = ProjectHistoryStore.Recent(thread.WorkspaceRoot, 40)
                    .FirstOrDefault(entry => thread.TaskIds.Contains(entry.TaskId, StringComparer.Ordinal))?.Note;

                var reason = thread.Title.Contains(query, StringComparison.OrdinalIgnoreCase)
                    ? "目标"
                    : (note?.Contains(query, StringComparison.OrdinalIgnoreCase) ?? false)
                        ? "本机备注"
                        : projectName.Contains(query, StringComparison.OrdinalIgnoreCase)
                            || thread.WorkspaceRoot.Contains(query, StringComparison.OrdinalIgnoreCase)
                                ? "项目"
                                : null;
                if (reason is null)
                {
                    continue;
                }

                GlobalHits.Add(new GlobalSearchHit(
                    thread.WorkspaceRoot,
                    projectName,
                    thread.TaskIds.Count > 0 ? thread.TaskIds[^1] : string.Empty,
                    thread.Title,
                    Infrastructure.TimeText.Relative(thread.LastActivityUtc.ToLocalTime()),
                    note,
                    reason));
            }
        }
        Raise(nameof(GlobalSearchStatus));
    }


    /// <summary>跳转到某条全局搜索结果（必要时先切换项目）。</summary>
    public async Task<string> OpenGlobalHitAsync(GlobalSearchHit hit)
    {
        if (hit.TaskId.Length == 0)
        {
            return "这条对话没有可打开的任务";
        }
        CloseGlobalSearch();
        if (IsCurrentProject(hit.ProjectPath))
        {
            OpenLocalReplay(hit.TaskId);
            return "已打开本机回放";
        }
        return await OpenConversationAsync(hit.ProjectPath, hit.TaskId);
    }


    /// <summary>某个路径是否就是当前连接的工作区。</summary>
    public bool IsCurrentProject(string path) => string.Equals(
        NormalizePath(path), NormalizePath(_workspaceRoot), StringComparison.OrdinalIgnoreCase);


    /// <summary>置顶/取消置顶一个最近项目；只影响本机排序，不改变任何服务端事实。</summary>
    public void SetProjectPinned(string path, bool pinned)
    {
        ProjectStore.SetPinned(path, pinned);
        RefreshRecentProjects();
        RefreshProjectHistory();
    }


    public void RemoveRecentProject(string path)
    {
        ProjectStore.Remove(path);
        RefreshRecentProjects();
    }


    /// <summary>工作区显示名：取路径最后一段；根路径才退回全路径。</summary>
    public string WorkspaceName
    {
        get
        {
            if (_workspaceRoot.Length == 0)
            {
                return "未绑定工作区";
            }
            var trimmed = _workspaceRoot.TrimEnd('\\', '/');
            var index = trimmed.LastIndexOfAny(['\\', '/']);
            var name = index >= 0 ? trimmed[(index + 1)..] : trimmed;
            return name.Length > 0 ? name : trimmed;
        }
    }

    private string _outputText = string.Empty;

    private TaskItemViewModel? _selectedTask;

    private string _detailTaskId = string.Empty;

    private string _detailGoal = string.Empty;

    private string _detailStatusText = string.Empty;

    private string _detailInterpretation = string.Empty;

    private string _detailNextAction = string.Empty;


    public string DetailTaskId { get => _detailTaskId; private set => Set(ref _detailTaskId, value); }

    public string DetailGoal { get => _detailGoal; private set => Set(ref _detailGoal, value); }

    public string DetailStatusText { get => _detailStatusText; private set => Set(ref _detailStatusText, value); }

    public string DetailInterpretation { get => _detailInterpretation; private set => Set(ref _detailInterpretation, value); }

    public string DetailNextAction { get => _detailNextAction; private set => Set(ref _detailNextAction, value); }


    public System.Collections.ObjectModel.ObservableCollection<string> DetailConstraints { get; } = [];

    public System.Collections.ObjectModel.ObservableCollection<string> DetailCriteria { get; } = [];

    public System.Collections.ObjectModel.ObservableCollection<string> DetailPlan { get; } = [];

    public System.Collections.ObjectModel.ObservableCollection<string> DetailLoops { get; } = [];


    public bool HasDetailConstraints => DetailConstraints.Count > 0;

    public bool HasDetailCriteria => DetailCriteria.Count > 0;

    public bool HasDetailPlan => DetailPlan.Count > 0;

    public bool HasDetailLoops => DetailLoops.Count > 0;

    public bool HasDetailNextAction => _detailNextAction.Length > 0;


    private string _changesStatusText = "变更日志：未读取（unavailable）。";

    private string _artifactText = "工件：未读取（unavailable）。只显示服务端有界返回的正文。";

    private string _contextPulseText = "上下文状态：还没有收到上下文快照，提交任务后会填充。";

    private string _contextDegradedText = string.Empty;


    // ---------------------------------------------------------------------
    // C4 (GUI-4): session cost accounting, read straight off the typed
    // model_used facts (PLATFORM-4's TryGetModelUsage). The three identity
    // classes are NEVER summed together: observed tokens are the
    // provider-reported bill; estimated are runtime approximations;
    // unknown rounds are real costs whose evidence is lost (a cancelled
    // in-flight call) — they are COUNTED, never rendered as zero.
    // ---------------------------------------------------------------------


    private ulong _costObservedInput;

    private ulong _costObservedOutput;

    private ulong _costObservedCached;

    private int _costObservedRounds;

    private ulong _costEstimatedInput;

    private ulong _costEstimatedOutput;

    private int _costEstimatedRounds;

    private int _costUnknownRounds;
    // COST-9 (R3-14): render rows shed by the bounded queue after their
    // cost facts were accumulated — observability for the lossy log, not a
    // hole in the totals.

    private int _costRenderRowsShed;
    // COST-7: the maintenance/compactor lane's observed rows, kept apart
    // from the main-round bill (both are service-reported, but the lanes
    // are different cost centers).

    private int _costMaintenanceRounds;

    private ulong _costMaintenanceInput;

    private ulong _costMaintenanceOutput;
    private int _costReviewRounds;
    private ulong _costReviewInput;
    private ulong _costReviewOutput;
    // C4: compaction cost (context_compacted). The event carries NO usage
    // identity, so its counters are service-reported numbers kept OUTSIDE
    // the observed model bill — never upgraded into "measured" by the GUI.

    private int _costCompactions;

    private ulong _costCompactionInput;

    private ulong _costCompactionOutput;

    private string _costSummaryText = "成本账目：暂无模型调用。";


    private readonly List<byte> _artifactWindow = new();

    private string? _artifactSessionReference;

    private ulong _artifactWindowStart;

    private int _artifactReadInFlight;


    public MainWindowViewModel(IUiDispatcher? uiDispatcher = null)
        : this(uiDispatcher, UiPreferences.Load())
    {
        HookTranscriptNotifications();
    }




    private AsyncCommandGroup AsyncCommands { get; }


    public ICommand SubmitCommand { get; }

    public ICommand ActivateTaskCommand { get; }

    public ICommand SuspendTaskCommand { get; }

    public ICommand RestoreCommand { get; }

    public ICommand CheckpointCommand { get; }

    public ICommand ContinueCommand { get; }

    public ICommand CancelCommand { get; }

    public ObservableCollection<TaskItemViewModel> Tasks { get; } = [];



    private string? _focusTaskId;


    private bool _stopHostsOnExit = true;


    private int _permissionMode;

    public string PermissionModeText => _permissionMode switch
    {
        1 => "帮我批准",
        2 => "完全访问",
        _ => "逐次确认",
    };


    public IReadOnlyList<string> PermissionModes { get; } =
        ["请求批准（每次询问）", "帮我批准（工作区写入自动允许）", "完全访问（全部自动允许）"];


    private bool _isSidebarCollapsed;

    private string _lastRefreshText = "快照：尚未刷新";


    /// <summary>窄窗口下自动折叠侧栏；纯视图状态。</summary>
    public bool IsSidebarCollapsed
    {
        get => _isSidebarCollapsed;
        set => Set(ref _isSidebarCollapsed, value);
    }


    /// <summary>最近一次成功快照的本地时间；只反映客户端观察，不代表服务端时间。</summary>
    public string LastRefreshText
    {
        get => _lastRefreshText;
        private set => Set(ref _lastRefreshText, value);
    }


    private bool _composingNewConversation;


    private bool _isRailVisible = true;


    /// <summary>左侧图标导航栏是否显示（窄窗口下自动隐藏，纯视图状态）。</summary>
    public bool IsRailVisible
    {
        get => _isRailVisible;
        set => Set(ref _isRailVisible, value);
    }


    /// <summary>点图标栏「历史」时请求侧栏滚动到历史段（视图侧消费）。</summary>
    public event EventHandler? HistoryFocusRequested;


    public void RequestHistoryFocus()
    {
        IsSidebarCollapsed = false;
        ProjectsSectionExpanded = true;
        foreach (var node in ProjectNodes.Where(node => node.IsCurrent))
        {
            node.IsExpanded = true;
        }
        HistoryFocusRequested?.Invoke(this, EventArgs.Empty);
    }


    private bool _isSearchOpen;

    private string _searchQuery = string.Empty;

    private readonly List<int> _searchHits = [];

    private int _searchIndex = -1;


    private bool _isStatusDetailOpen;

    /// <summary>
    /// 底栏诊断信息（计划 / 成本 / 版本）是否展开。
    /// 用内联面板而不是 Flyout：弹出层在截图里拍不到（PrintWindow 只抓窗口表面），
    /// 也容易被焦点变化关掉。
    /// </summary>
    public bool IsStatusDetailOpen
    {
        get => _isStatusDetailOpen;
        set => Set(ref _isStatusDetailOpen, value);
    }

    /// <summary>会话内搜索条是否展开。</summary>
    public bool IsSearchOpen
    {
        get => _isSearchOpen;
        set => Set(ref _isSearchOpen, value);
    }


    /// <summary>会话内搜索词；改变即重算命中。</summary>
    public string SearchQuery
    {
        get => _searchQuery;
        set
        {
            if (Set(ref _searchQuery, value))
            {
                RecomputeSearch();
            }
        }
    }


    public string SearchStatusText => _searchQuery.Trim().Length == 0
        ? "输入关键词"
        : _searchHits.Count == 0
            ? "无匹配"
            : $"{_searchIndex + 1}/{_searchHits.Count}";


    /// <summary>请求视图把某一命中行滚动到可见区域。</summary>
    public event EventHandler<int>? SearchNavigateRequested;


    public void OpenSearch()
    {
        IsSearchOpen = true;
        RecomputeSearch();
    }


    public void CloseSearch()
    {
        IsSearchOpen = false;
        SearchQuery = string.Empty;
    }


    public void NextSearchHit() => MoveSearchHit(1);


    public void PreviousSearchHit() => MoveSearchHit(-1);


    private void MoveSearchHit(int delta)
    {
        if (_searchHits.Count == 0)
        {
            return;
        }
        _searchIndex = (_searchIndex + delta + _searchHits.Count) % _searchHits.Count;
        ApplySearchHighlight();
        SearchNavigateRequested?.Invoke(this, _searchHits[_searchIndex]);
    }


    private static string RiskTextOf(string risk) => risk switch
    {
        "WorkspaceWrite" => "工作区写入",
        "ProcessExecution" => "进程执行",
        _ => risk,
    };


    /// <summary>本项目里「服务端快照没有、本机有记录」的历史对话。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ConversationItem> LocalHistory { get; } = [];




    public void ToggleProjectsSection()
    {
        ProjectsSectionExpanded = !ProjectsSectionExpanded;
    }


    public void TogglePinnedSection()
    {
        PinnedSectionExpanded = !PinnedSectionExpanded;
    }


    public void RefreshLocalHostText() => Raise(nameof(LocalHostText));


    /// <summary>会话列表的日期分组标签（本机时区）。</summary>
    private static string DateGroupOf(DateTime localActivity)
    {
        var today = DateTime.Now.Date;
        var day = localActivity.Date;
        if (day == today)
        {
            return "今天";
        }
        if (day == today.AddDays(-1))
        {
            return "昨天";
        }
        if (day >= today.AddDays(-7))
        {
            return "近 7 天";
        }
        return "更早";
    }


    /// <summary>最近一次清理的待确认状态（两次点击确认，避免误删）。</summary>
    private bool _pruneArmed;


    public string PruneButtonText => _pruneArmed ? "再次点击确认清理" : "清理无备注历史";



    /// <summary>上膛后用琥珀色强调，提示这是第二次点击会真正删除。</summary>
    public Avalonia.Media.IBrush PruneButtonBrush => _pruneArmed
        ? StatusPalette.Warning
        : StatusPalette.Muted;


    /// <summary>给一次历史对话写本机备注；只改本机索引，不动服务端目标。</summary>
    public void SetHistoryNote(string taskId, string? note, string? projectPath = null)
    {
        ProjectHistoryStore.SetNote(projectPath ?? _workspaceRoot, taskId, note);
        RefreshLocalHistory();
        RefreshProjectHistory();
    }


    /// <summary>打开本项目的一条历史对话（只读回放，不创建任务）。</summary>
    public void OpenLocalReplay(string taskId) => ShowReplayOnly(taskId);


    /// <summary>其他项目（非当前工作区）及其最近对话；只来自本机历史索引。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ProjectSummary> OtherProjects { get; } = [];




    private string? _pendingSelectTaskId;

    private string? _replayOnlyTaskId;


    /// <summary>当前对话是否只是本机回放（服务端已无该任务）。</summary>
    public bool IsReplayOnly { get; private set; }


    private void ExitReplayOnly()
    {
        _replayOnlyTaskId = null;
        IsReplayOnly = false;
    }


    private void RefreshProjectHistory()
    {
        var current = NormalizePath(_workspaceRoot);
        var summaries = ProjectStore.Load()
            .Where(entry => !string.Equals(
                NormalizePath(entry.Path), current, StringComparison.OrdinalIgnoreCase))
            .Select(entry => new ProjectSummary
            {
                Name = entry.Name,
                Path = entry.Path,
                Pinned = entry.Pinned,
                Conversations = WithDateGroups(ProjectHistoryStore.Recent(entry.Path, 3)
                    .Select(item => (
                        Item: new ConversationItem(
                            item.TaskId,
                            item.Goal,
                            Infrastructure.TimeText.Relative(item.LastSeenUtc.ToLocalTime()),
                            entry.Path,
                            item.Note,
                            ProjectName: entry.Name,
                            ShowProject: !IsCurrentProject(entry.Path),
                            IsCurrent: false),
                        Activity: item.LastSeenUtc.ToLocalTime()))),
            })
            // 没有对话的项目也要保留：节点里显示「暂无聊天」，
            // 否则置顶项目会整条消失。
            .ToList();
        OtherProjects.ReplaceWith(summaries);
        RebuildProjectTree();
    }


    private static string NormalizePath(string path)
    {
        try
        {
            return System.IO.Path.GetFullPath(path).TrimEnd('\\', '/');
        }
        catch (Exception)
        {
            return path.TrimEnd('\\', '/');
        }
    }


    /// <summary>打开另一个项目里的一次对话：先切项目，快照到达后再选中该任务。</summary>
    public Task<string> OpenConversationAsync(string projectPath, string taskId)
    {
        _pendingSelectTaskId = taskId;
        return SwitchWorkspaceAsync(projectPath);
    }

    /// <summary>状态面板用的只读事实：版本、传输、端点与计数。</summary>
    public string AppVersion => typeof(MainWindowViewModel).Assembly.GetName().Version?.ToString(3) ?? "dev";


    private string? _focusGoal;


    /// <summary>清空本机回放缓存：服务端任务、Core 事实与工作区都不受影响。</summary>
    public ICommand ClearReplayCommand { get; }


    public string Endpoint { get => _endpoint; set => Set(ref _endpoint, value); }


    public bool AutoRefresh { get => _autoRefresh; set => Set(ref _autoRefresh, value); }


    public string GoalInput
    {
        get => _goalInput;
        set
        {
            if (Set(ref _goalInput, value))
            {
                AsyncCommands.RaiseCanExecute();
                Raise(nameof(CanSubmit));
                // 草稿一变，"是否还能撤销引用"就可能变（插入后编辑过就不该再撤销）。
                Raise(nameof(CanUndoQuote));
            }
        }
    }


    private string _artifactSummary = "工件：未读取（unavailable）。";


    private string _artifactSizeText = string.Empty;


    private string _artifactBody = string.Empty;


    public bool HasArtifactBody => _artifactBody.Length > 0;


    /// <summary>最近一次上下文准备的类型化摘要（context_prepared）。</summary>
    public string ContextPulseText { get => _contextPulseText; private set => Set(ref _contextPulseText, value); }


    /// <summary>上下文降级告警（context_degraded）；空表示没有降级报告。</summary>
    public string ContextDegradedText
    {
        get => _contextDegradedText;
        private set
        {
            if (Set(ref _contextDegradedText, value))
            {
                Raise(nameof(HasContextDegraded));
            }
        }
    }


    public bool HasContextDegraded => _contextDegradedText.Length > 0;



    public ulong Watermark { get => _watermark; private set => Set(ref _watermark, value); }


    public string FocusText { get => _focusText; private set => Set(ref _focusText, value); }


    /// <summary>顶栏标题：用户目标本身，不带 anchor/修订等内部术语。</summary>
    public string FocusTitle
    {
        get => _focusTitle;
        private set
        {
            if (Set(ref _focusTitle, value))
            {
                Raise(nameof(WindowTitle));
                Raise(nameof(HeaderBreadcrumb));
            }
        }
    }

    /// <summary>窗口标题：Focus Agent ｜ 工作区 - 会话（设计稿 D2）。</summary>
    public string WindowTitle => $"Focus Agent ｜ {WorkspaceName} - {FocusTitle}";

    /// <summary>顶栏面包屑：项目 / 会话（设计稿 B3）。</summary>
    public string HeaderBreadcrumb => $"{WorkspaceName}  /  {FocusTitle}";

    /// <summary>
    /// 顶栏状态芯片：运行中优先，其次待审批，否则用运行态徽标。
    /// 三个事实都来自快照/计数，不从文字推断。
    /// </summary>
    public string HeaderStatusText => TurnRunning
        ? "运行中"
        : HasPendingApprovals ? $"待审批 {PendingApprovalCount}" : RunStateBadge;

    public Avalonia.Media.IBrush HeaderStatusBrush => TurnRunning
        ? StatusPalette.SuccessBright
        : HasPendingApprovals ? StatusPalette.Warning : StatusPalette.Muted;


    /// <summary>顶栏用的短徽标；完整判据在 RunStateText（悬停可见）。</summary>
    public string RunStateBadge
    {
        get => _runStateBadge;
        private set
        {
            if (Set(ref _runStateBadge, value))
            {
                Raise(nameof(RunStateBadgeBrush));
            }
        }
    }


    /// <summary>徽标配色：完成中性、已启动强调、未启动弱化；只影响观感。</summary>
    public Avalonia.Media.IBrush RunStateBadgeBrush => _runStateBadge switch
    {
        "已完成" => StatusPalette.Success,
        "已启动" => StatusPalette.Info,
        _ => StatusPalette.MutedDim,
    };


    private string _cancelStateText = "尚未发出取消请求。";


    public CancelRequestPhase CancelPhase { get => _cancelPhase; private set => Set(ref _cancelPhase, value); }


    private const string CancelIdleText = "尚未发出取消请求。";

    public string CancelStateText
    {
        get => _cancelStateText;
        private set
        {
            if (Set(ref _cancelStateText, value))
            {
                Raise(nameof(ShowCancelNotice));
            }
        }
    }

    /// <summary>空闲时不显示取消态：底栏只报"发生过什么"，不报"没发生什么"。</summary>
    public bool ShowCancelNotice => !string.Equals(_cancelStateText, CancelIdleText, StringComparison.Ordinal);

    /// <summary>自检用：驱动取消态文案（正常由连接层回调）。</summary>
    internal void SetCancelPhaseForTests(CancelRequestPhase phase, string text) => SetCancelPhase(phase, text);


    private void SetCancelPhase(CancelRequestPhase phase, string text)
    {
        CancelPhase = phase;
        CancelStateText = text;
    }


    public string OutputText { get => _outputText; private set => Set(ref _outputText, value); }


    private bool _isPinnedToBottom = true;


    /// <summary>用户停在底部时才跟随新内容；向上翻阅读历史时不抢滚动。</summary>
    public bool IsPinnedToBottom
    {
        get => _isPinnedToBottom;
        set => Set(ref _isPinnedToBottom, value);
    }


    private AssistantMessageRow? _activeAssistantRow;

    /// <summary>
    /// 当前会话线程 id。线程是客户端的分组概念：一个线程里可以有多个任务
    /// （每次 submit 都是新任务），它们显示在同一条对话里。
    /// </summary>
    private string? _activeThreadId;

    /// <summary>本回合的用户提交时间；没有它就不给用时数字。</summary>
    private DateTime? _turnStartedAt;


    /// <summary>今天/昨天用相对说法，更早的给出月日与星期。</summary>
    private static string DescribeDay(DateTime at)
    {
        var date = at.Date;
        if (date == DateTime.Today)
        {
            return "今天";
        }
        if (date == DateTime.Today.AddDays(-1))
        {
            return "昨天";
        }
        return $"{date:M月d日} {date:dddd}";
    }


    /// <summary>用时文案：只做差值格式化，不做任何估算。</summary>
    private static string FormatDuration(TimeSpan elapsed) => elapsed.TotalHours >= 1
        ? $"{(int)elapsed.TotalHours} 时 {elapsed.Minutes} 分"
        : elapsed.TotalMinutes >= 1
            ? $"{(int)elapsed.TotalMinutes} 分 {elapsed.Seconds} 秒"
            : $"{elapsed.Seconds} 秒";


    private NoticeRow? AppendNotice(string text) => AppendNotice(text, NoticeKind.Info);


    /// <summary>本轮是否已经产出过正文（用于「结束但无正文」的判定）。</summary>
    private bool _turnProducedText;


    /// <summary>当前仍在追加的同类工具组；遇到正文、通知或换回合就断开。</summary>
    private ToolGroupRow? _activeToolGroup;



    /// <summary>F13: registered command count — lifecycle drill observation,
    /// not a UI state.</summary>
    internal int RegisteredCommandCount => AsyncCommands.Count;


    /// <summary>Integration drill seam: the real submit path (typed request,
    /// receipt rendering, follow-up refresh).</summary>
    internal Task SubmitForTestsAsync() => SubmitAsync();


    /// <summary>GUI-3 drill seam: the real continue path (typed receipt with
    /// selected-task comparison).</summary>
    internal Task ContinueForTestsAsync() => ContinueAsync();


    /// <summary>GUI-3 drill seam: the real cancel path (phase machine).</summary>
    internal Task CancelForTestsAsync() => CancelAsync();


    /// <summary>R07 drill observation: the client_request_id currently held
    /// outstanding (unchanged while Pending and after a lost receipt, so a
    /// same-goal retry stays on the same admission identity).</summary>
    internal string? OutstandingSubmitIdForTests => _outstandingSubmitId;


    /// <summary>Bound drill seam: writes through the same bounded output
    /// path the events and receipts use.</summary>
    internal void AppendOutputForTests(string line) => AppendOutput(line);


    /// <summary>R14 drill observation: whether one bounded UI drain is posted
    /// (single-flight — at most one pending callback exists at a time).</summary>
    internal bool PendingUiDrainPostedForTests
    {
        get { lock (_handoffGate) { return _uiDrainPosted; } }
    }


    private string _logText = string.Empty;


    public string LogText { get => _logText; private set => Set(ref _logText, value); }


    /// <summary>The shared bounded-append: whole-line retention cap plus the
    /// byte budget, dropping the OLDEST lines only.</summary>
    private static string AppendBoundedLine(StringBuilder builder, string line)
    {
        builder.AppendLine(line);
        var text = builder.ToString();
        var lines = text.Split('\n');
        if (lines.Length > MaxOutputLines)
        {
            text = string.Join('\n', lines[^MaxOutputLines..]);
        }
        // N4: byte bound on top of the line bound — drop whole OLDEST lines
        // (never mid-line) until the retained text fits the budget.
        while (Encoding.UTF8.GetByteCount(text) > MaxOutputBytes)
        {
            var newline = text.IndexOf('\n');
            if (newline < 0 || newline == text.Length - 1)
            {
                text = string.Empty;
                break;
            }
            text = text[(newline + 1)..];
        }
        builder.Clear();
        builder.Append(text);
        return text;
    }


    /// <summary>One bounded fact inside the banner: failures' own messages
    /// are untrusted length-wise, so only a prefix is shown.</summary>
    private static string BoundBannerDetail(string message)
    {
        message = message.ReplaceLineEndings(" ");
        return message.Length <= 160 ? message : message[..160] + "…";
    }


    /// <summary>自检探针：真正进到分派方法的通知数。</summary>
    internal int SelfCheckHandled;


    /// <summary>把变更里的路径解析成本机绝对路径；解析不出返回 null。</summary>
    private string? ResolveChangePath(string path)
    {
        if (string.IsNullOrWhiteSpace(path) || path == "（无路径）")
        {
            return null;
        }
        try
        {
            if (Path.IsPathRooted(path))
            {
                return path;
            }
            return _workspaceRoot.Length == 0 ? null : Path.Combine(_workspaceRoot, path);
        }
        catch (ArgumentException)
        {
            return null;
        }
    }


    /// <summary>diff 行的配色，集中一处避免散落。</summary>
    private static class Brushes
    {
        public static readonly Avalonia.Media.IBrush AddedLine =
            StatusPalette.SuccessBright;

        public static readonly Avalonia.Media.IBrush RemovedLine =
            StatusPalette.DangerSoft;

        public static readonly Avalonia.Media.IBrush UnchangedLine =
            StatusPalette.Muted;
    }


    /// <summary>
    /// 耗时。宿主给了两端时间戳就用它（同一时钟，跨越传输）；否则退回本机观测。
    /// 只报「观测到的区间」，不声称这是模型思考时间。
    /// </summary>
    private static string DescribeDuration(ToolCallRow row, ulong finishedAtMs)
    {
        double elapsedMs;
        if (row.StartedAtMs > 0 && finishedAtMs >= row.StartedAtMs)
        {
            elapsedMs = finishedAtMs - row.StartedAtMs;
        }
        else if (row.StartedLocalUtc != default)
        {
            elapsedMs = (DateTime.UtcNow - row.StartedLocalUtc).TotalMilliseconds;
        }
        else
        {
            return string.Empty;
        }
        return elapsedMs < 1000
            ? $"{elapsedMs:0}ms"
            : elapsedMs < 60_000
                ? $"{elapsedMs / 1000:0.0}s"
                : $"{elapsedMs / 60_000:0.0}m";
    }


    /// <summary>补丁视图的行数上限：卡片是「看个大概」，不是完整编辑器。</summary>
    private const int MaxDiffLinesShown = 200;


    private static int CountLines(System.Text.Json.JsonElement source, string property)
    {
        if (source.ValueKind != System.Text.Json.JsonValueKind.Object
            || !source.TryGetProperty(property, out var value)
            || value.ValueKind != System.Text.Json.JsonValueKind.String)
        {
            return 0;
        }
        var text = value.GetString();
        if (string.IsNullOrEmpty(text))
        {
            return 0;
        }
        var trimmed = text.TrimEnd('\n', '\r');
        return trimmed.Length == 0 ? 0 : trimmed.Split('\n').Length;
    }


    /// <summary>读取一个类型化的嵌套字段（如 call.name / output.ok）；缺失即 false，不猜测。</summary>
    private static bool TryEventNested(
        System.Text.Json.JsonElement @event,
        string objectName,
        string property,
        out System.Text.Json.JsonElement value)
    {
        value = default;
        return @event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty(objectName, out var nested)
            && nested.ValueKind == System.Text.Json.JsonValueKind.Object
            && nested.TryGetProperty(property, out value);
    }


    /// <summary>读取嵌套对象里的数值字段；缺失按 0 处理（只用于展示计数）。</summary>
    private static long ReadEventNestedLong(System.Text.Json.JsonElement @event, string objectName, string property)
    {
        if (@event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty(objectName, out var nested)
            && nested.ValueKind == System.Text.Json.JsonValueKind.Object)
        {
            return ReadEventLong(nested, property);
        }
        return 0;
    }


    /// <summary>读取事件里的有界数值字段；缺失按 0 处理（只用于展示计数）。</summary>
    private static long ReadEventLong(System.Text.Json.JsonElement @event, string property)
    {
        if (@event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty(property, out var element)
            && element.ValueKind == System.Text.Json.JsonValueKind.Number
            && element.TryGetInt64(out var value))
        {
            return value;
        }
        return 0;
    }


    private static string DescribeRoundsSource(string source) => source switch
    {
        "cli" => "操作者显式设置",
        "kernel_default" => "内核默认",
        _ => source.Length > 0 ? source : "来源未报告",
    };


    /// <summary>把宿主的停止原因翻成一句人话；未知原因原样显示，不猜。</summary>
    private static string DescribeStopReason(string reason) => reason switch
    {
        "model_ready_for_review" => "模型认为自己已给出结论",
        "model_blocked" => "模型报告被阻塞",
        "final_review_limit" => "达到复核上限",
        "decision_budget" => "达到决策预算上限",
        "cumulative_budget" => "达到累计预算上限",
        "deadline" => "达到时限",
        "budget_recovery_required" => "预算需要恢复",
        "completion_repair" => "需要补齐完成证据",
        "authority_boundary" => "触及权限边界",
        _ => reason.Length > 0 ? reason : "未给出原因",
    };


    private static bool TryEventString(System.Text.Json.JsonElement @event, string property, out string value)
    {
        // Typed direct render of a named, string-typed event field.
        if (@event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty(property, out var element)
            && element.ValueKind == System.Text.Json.JsonValueKind.String)
        {
            value = element.GetString() ?? string.Empty;
            return true;
        }
        value = string.Empty;
        return false;
    }


    /// <summary>COST-9 (R3-14): the fixed-size cost accumulators are the
    /// authority; the log rows are a lossy projection. Both the live render
    /// path and the shed-row path feed the SAME accumulators exactly once.
    /// </summary>
    private ulong _lastRoundInputTokens;
    private ulong _lastRoundCachedTokens;
    private ulong _lastRoundOutputTokens;
    private bool _hasRoundUsage;

    /// <summary>
    /// 上下文用量（本机观察）：最近一轮输入 token 是最接近"当前上下文占多长"的指标。
    /// **窗口上限没有契约字段**——不猜，明确写"未报告"。
    /// </summary>
    /// <summary>
    /// 模型身份与窗口上限：来自快照的 effective_config（宿主自报）。
    /// 没有就是「未报告」——不猜、不用摘要反推。
    /// </summary>
    private string _modelId = string.Empty;
    private ulong? _modelContextWindow;

    /// <summary>顶栏模型徽标：有则显示模型名，无则如实说未报告。</summary>
    public string ModelBadgeText => _modelId.Length > 0 ? _modelId : "模型：未报告";

    /// <summary>悬停说明：说清这个徽标的来源与边界。</summary>
    public string ModelBadgeTip => _modelId.Length > 0
        ? $"本轮模型：{_modelId}（由宿主在运行配置里报告）"
        : "模型：宿主未报告（unavailable）——契约缺字段时本机不猜。";

    public string ContextUsageText
    {
        get
        {
            if (!_hasRoundUsage)
            {
                // 窗口已知但还没计量：如实说窗口，不编造占比。
                return _modelContextWindow is { } knownWindow
                    ? $"上下文窗口 {knownWindow}（本轮还没有模型调用计量）"
                    : "未报告（unavailable）：本轮还没有模型调用计量。";
            }
            var head = $"最近一轮输入 {_lastRoundInputTokens} · 累计输入 {_costObservedInput}"
                + (_costObservedCached > 0 ? $"（缓存读 {_costObservedCached}）" : string.Empty)
                + $" · 输出 {_costObservedOutput}";
            if (_modelContextWindow is { } window && window > 0)
            {
                var percent = _lastRoundInputTokens * 100.0 / window;
                return head + $"；窗口 {window}，本轮占 {percent:0.#}%" + CacheHitSuffix();
            }
            return head + "；上下文窗口上限未报告（unavailable）" + CacheHitSuffix();
        }
    }

    /// <summary>
    /// 缓存命中率：每轮 = 本轮缓存读 / 本轮输入；累计 = 累计缓存读 / 累计输入。
    /// 只有真的出现缓存读才算命中率——0 时不显示百分比，避免把"未报告"说成"0% 命中"。
    /// </summary>
    private string CacheHitSuffix()
    {
        if (_costObservedCached == 0 && _lastRoundCachedTokens == 0)
        {
            return string.Empty;
        }
        var roundRate = _lastRoundInputTokens == 0
            ? "—"
            : $"{_lastRoundCachedTokens * 100.0 / _lastRoundInputTokens:0.#}%";
        var totalRate = _costObservedInput == 0
            ? "—"
            : $"{_costObservedCached * 100.0 / _costObservedInput:0.#}%";
        return $"；缓存命中 本轮 {roundRate} · 累计 {totalRate}";
    }

    /// <summary>自检/快照路径：宿主报告模型与窗口时更新这两个事实。</summary>'
    internal void ApplyModelIdentity(string? modelId, ulong? contextWindow)
    {
        _modelId = modelId?.Trim() ?? string.Empty;
        _modelContextWindow = contextWindow is > 0 ? contextWindow : null;
        Raise(nameof(ModelBadgeText));
        Raise(nameof(HasContextPercent));
        Raise(nameof(ContextPercentText));
        Raise(nameof(ContextRingGeometry));
        Raise(nameof(ModelBadgeTip));
        Raise(nameof(ContextUsageText));
        Raise(nameof(IsContextNearLimit));
        Raise(nameof(HasContextPercent));
        Raise(nameof(ContextPercentText));
        Raise(nameof(ContextRingGeometry));
        Raise(nameof(ContextPressureText));
        Raise(nameof(ContextUsageBrush));
    }

    /// <summary>
    /// 有效吞吐：本轮输出 token ÷（结束 − 首字）。
    /// 只在本机同时观测到首字、结束与输出计量时给值；缺一项就说「未报告」。
    /// </summary>
    public string TurnThroughputText
    {
        get
        {
            if (_turnSubmittedAt is null || _turnCompletedAt is not { } end || _firstTokenAt is not { } first)
            {
                return "吞吐：未报告（缺少首字或结束时刻）";
            }
            var span = (end - first).TotalSeconds;
            if (span <= 0 || _lastRoundOutputTokens == 0)
            {
                return "吞吐：未报告（没有输出计量）";
            }
            return $"吞吐：{_lastRoundOutputTokens / span:0.0} tok/s（{_lastRoundOutputTokens} 输出 ÷ {span:0.00}s）";
        }
    }

    /// <summary>最近若干轮的缓存命中率（本机观测，按轮追加，满了丢最旧的）。</summary>
    private readonly Queue<double> _cacheHitHistory = new();

    private const int CacheHistoryLength = 8;

    /// <summary>缓存命中率趋势：最近 N 轮的百分比，用箭头连接。</summary>
    public string CacheTrendText
    {
        get
        {
            if (_cacheHitHistory.Count == 0)
            {
                return "缓存命中趋势：还没有带缓存读的回合。";
            }
            var rates = _cacheHitHistory.Select(rate => $"{rate:0}%");
            return $"缓存命中趋势（最近 {_cacheHitHistory.Count} 轮）：{string.Join(" → ", rates)}";
        }
    }

    // 维护预算配置（来自运行配置；不是压缩事件）。
    private string _maintenanceText = "维护预算：宿主未报告（unavailable）。";

    /// <summary>
    /// 维护/压缩预算：宿主在运行配置里声明的上限。
    /// 注意：契约里**没有压缩事件**，所以这里只能说"预算"，不能说"本轮压缩过几次"。
    /// </summary>
    public string MaintenanceText
    {
        get => _maintenanceText;
        private set => Set(ref _maintenanceText, value);
    }

    /// <summary>
    /// 压缩记录：收到 <c>context_compacted</c> 事件时给出真实次数与折算；
    /// 没收到就如实说「宿主未报告」——不再假定契约缺事件。
    /// </summary>
    public string CompactionVisibilityText => _costCompactions == 0
        ? "压缩记录：宿主未报告（本次会话还没有收到压缩事件）。"
        : $"压缩记录：累计 {_costCompactions} 次（本轮 {_roundCompactions} 次）" +
          (_lastCompactionSummary.Length > 0 ? $"；{_lastCompactionSummary}" : string.Empty);

    internal void ApplyMaintenanceBudget(uint callsPerMaintain, ulong? maxTokens, ulong? timeoutSecs)
    {
        var parts = new List<string> { $"每次最多 {callsPerMaintain} 次调用" };
        parts.Add(maxTokens is { } tokens ? $"令牌上限 {tokens}" : "令牌上限：不限（宿主明确表示无上限）");
        if (timeoutSecs is { } secs)
        {
            parts.Add($"超时 {secs}s");
        }
        MaintenanceText = "维护预算：" + string.Join(" · ", parts);
        ApplyMaintenanceLane(timeoutSecs);
    }

    private string _maintenanceLaneText = "维护车道：未报告";

    /// <summary>
    /// 维护车道是否启用。契约里**没有**显式的「车道已启用」布尔，
    /// 所以这里用 maintenance_timeout_secs 是否存在做**代理判断**，并如实标注。
    /// 车道不启用时压缩根本不会发生——那不是「0 次压缩」。
    /// </summary>
    public string MaintenanceLaneText
    {
        get => _maintenanceLaneText;
        private set => Set(ref _maintenanceLaneText, value);
    }

    /// <summary>车道是否按代理判断为启用（UI 用它决定空态文案）。</summary>
    public bool IsMaintenanceLaneLikelyOn => _maintenanceLaneProxyOn;

    private bool _maintenanceLaneProxyOn;

    private void ApplyMaintenanceLane(ulong? timeoutSecs)
    {
        _maintenanceLaneProxyOn = timeoutSecs is not null;
        Raise(nameof(CompactionEmptyText));
        MaintenanceLaneText = timeoutSecs is { } secs
            ? $"维护车道：已启用（代理判断：有超时配置 {secs}s）；压缩只在这条车道上发生"
            : "维护车道：未启用（代理判断：没有超时配置）；压缩不会发生——这不是「0 次压缩」";
        Raise(nameof(IsMaintenanceLaneLikelyOn));
    }

    /// <summary>本轮上下文占窗口的比例（没有窗口或没有计量时为空）。</summary>
    private double? ContextWindowPercent => _modelContextWindow is { } window && window > 0 && _hasRoundUsage
        ? _lastRoundInputTokens * 100.0 / window
        : null;

    /// <summary>是否有可显示的上下文占用百分比（需要窗口 + 本轮计量）。</summary>
    public bool HasContextPercent => ContextWindowPercent is not null;

    /// <summary>顶栏 chip 文案：上下文已用 N%。</summary>
    public string ContextPercentText => ContextWindowPercent is { } percent
        ? $"上下文已用 {percent:0}%"
        : "上下文用量：未报告";

    /// <summary>
    /// 环形进度：直接用圆弧几何（从 12 点方向顺时针），避免虚线单位换算的坑。
    /// 无百分比时画一个完整的空环。
    /// </summary>
    public Avalonia.Media.Geometry ContextRingGeometry
    {
        get
        {
            const double radius = 4.5;
            var percent = Math.Clamp(ContextWindowPercent ?? 0, 0, 100);
            var center = new Avalonia.Point(5.5, 5.5);
            if (percent >= 99.9)
            {
                return new Avalonia.Media.EllipseGeometry(new Avalonia.Rect(1, 1, 9, 9));
            }
            var start = -Math.PI / 2;
            var sweep = 2 * Math.PI * percent / 100.0;
            var from = new Avalonia.Point(center.X + radius * Math.Cos(start), center.Y + radius * Math.Sin(start));
            var to = new Avalonia.Point(center.X + radius * Math.Cos(start + sweep), center.Y + radius * Math.Sin(start + sweep));
            var figure = new Avalonia.Media.PathFigure
            {
                StartPoint = from,
                IsClosed = false,
                Segments = new Avalonia.Media.PathSegments
                {
                    new Avalonia.Media.ArcSegment
                    {
                        Point = to,
                        Size = new Avalonia.Size(radius, radius),
                        IsLargeArc = percent > 50,
                        SweepDirection = Avalonia.Media.SweepDirection.Clockwise,
                    },
                },
            };
            return new Avalonia.Media.PathGeometry
            {
                Figures = new Avalonia.Media.PathFigures { figure },
            };
        }
    }

    /// <summary>≥80% 视为「接近上限」：只提示，不声称会自动压缩。</summary>
    public bool IsContextNearLimit => ContextWindowPercent is >= 80;

    /// <summary>接近上限时的说明；平时为空。</summary>
    public string ContextPressureText => IsContextNearLimit
        ? $"接近上下文窗口上限（本轮占 {ContextWindowPercent:0.#}%）：建议先收敛任务或换新对话；本机不会自动压缩。"
        : string.Empty;

    /// <summary>用量文字的颜色：接近上限用警示色。</summary>
    public Avalonia.Media.IBrush ContextUsageBrush => IsContextNearLimit
        ? StatusPalette.Warning
        : StatusPalette.Muted;

    /// <summary>自检用：喂一条模型用量事实（正常路径由事件驱动）。</summary>
    internal void ApplyModelUsageForTests(ulong input, ulong output, ulong cached, string role = "main")
        => AccumulateModelUsage(new RuntimeEventEnvelope.ModelUsageFact(input, output, cached, 1, 0, "observed", Role: role));

    private void AccumulateModelUsage(RuntimeEventEnvelope.ModelUsageFact usage)
    {
        if (usage.Role == "main" && usage.IsObserved && (usage.InputTokens > 0 || usage.OutputTokens > 0))
        {
            _lastRoundInputTokens = usage.InputTokens;
            _lastRoundCachedTokens = usage.CachedInputTokens;
            _lastRoundOutputTokens = usage.OutputTokens;
            _hasRoundUsage = true;
            if (usage.InputTokens > 0)
            {
                _cacheHitHistory.Enqueue(usage.CachedInputTokens * 100.0 / usage.InputTokens);
                while (_cacheHitHistory.Count > CacheHistoryLength)
                {
                    _cacheHitHistory.Dequeue();
                }
                Raise(nameof(CacheTrendText));
            }
            Raise(nameof(HasContextPercent));
            Raise(nameof(ContextPercentText));
            Raise(nameof(ContextRingGeometry));
            Raise(nameof(TurnThroughputText));
        }
        switch (usage.UsageIdentity)
        {
            case "observed" when usage.Role == "maintenance":
                _costMaintenanceRounds++;
                _costMaintenanceInput += usage.InputTokens;
                _costMaintenanceOutput += usage.OutputTokens;
                break;
            case "observed" when usage.Role == "evidence_review":
                _costReviewRounds++;
                _costReviewInput += usage.InputTokens;
                _costReviewOutput += usage.OutputTokens;
                break;
            case "observed":
                _costObservedInput += usage.InputTokens;
                _costObservedOutput += usage.OutputTokens;
                _costObservedCached += usage.CachedInputTokens;
                _costObservedRounds++;
                break;
            case "estimated":
                _costEstimatedInput += usage.InputTokens;
                _costEstimatedOutput += usage.OutputTokens;
                _costEstimatedRounds++;
                break;
            default:
                _costUnknownRounds++;
                break;
        }
    }


    /// <summary>COST-9 (R3-14): a shed render row still contributes its cost
    /// fact before it leaves the bounded queue — the account never loses a
    /// billed call to the rendering cap.</summary>
    private void AccumulateCostFactFromShedRow(WorkEventNotification notification)
    {
        var envelope = notification.Envelope;
        switch (notification.EventType)
        {
            case "model_used" when envelope.TryGetModelUsage(out var usage):
                AccumulateModelUsage(usage);
                break;
            case "context_compacted":
                AccumulateCompactionCost(envelope.Event);
                break;
        }
    }


    /// <summary>COST-9 (R3-14): compaction totals accumulate independently
    /// of the (lossy) log rendering — the shed-row path feeds the same
    /// fixed-size accumulators exactly once.</summary>
    private void AccumulateCompactionCost(System.Text.Json.JsonElement @event)
    {
        ulong U64(string name) =>
            @event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty(name, out var element)
            && element.TryGetUInt64(out var value)
                ? value
                : 0UL;
        _costCompactions++;
        _costCompactionInput += U64("input_tokens");
        _costCompactionOutput += U64("output_tokens");
        // 压缩事实真的到达时，界面不再只说「未报告」：给出次数与最近一次的折算。
        _roundCompactions++;
        var reason = @event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty("reason", out var reasonElement)
            && reasonElement.ValueKind == System.Text.Json.JsonValueKind.String
                ? reasonElement.GetString() ?? "?"
                : "?";
        ulong? U64Opt(string name) =>
            @event.ValueKind == System.Text.Json.JsonValueKind.Object
            && @event.TryGetProperty(name, out var element)
            && element.TryGetUInt64(out var value) ? value : (ulong?)null;
        var sourceItemsU = U64("source_items");
        Compactions.Add(new CompactionRowViewModel(
            reason: reason,
            sourceItems: sourceItemsU,
            inputTokens: U64("input_tokens"),
            outputTokens: U64("output_tokens"),
            usageIdentity: @event.ValueKind == System.Text.Json.JsonValueKind.Object
                && @event.TryGetProperty("usage_identity", out var identityEl)
                && identityEl.ValueKind == System.Text.Json.JsonValueKind.String
                    ? identityEl.GetString() ?? "unknown"
                    : "unknown",
            cachedInputTokens: U64Opt("cached_input_tokens"),
            cacheWriteInputTokens: U64Opt("cache_write_input_tokens"),
            cacheMissInputTokens: U64Opt("cache_miss_input_tokens"),
            attempts: (uint)U64("attempts"),
            retries: (uint)U64("retries")));
        _lastCompactionSummary = sourceItemsU > 0
            ? $"最近一次：{sourceItemsU} 项 · {U64("input_tokens")} → {U64("output_tokens")} token（{reason}）"
            : $"最近一次：{U64("input_tokens")} → {U64("output_tokens")} token（{reason}）";
        RebuildVisibleCompactions();
        Raise(nameof(HasCompactions));
        Raise(nameof(CompactionTotalText));
        Raise(nameof(CompactionVisibilityText));
    }

    private string _executionSurfaceText = "执行面：宿主未报告（unavailable）。";

    /// <summary>
    /// 执行面：批次结算、前沿、义务、负事实、作用域关闭。
    /// 只转述计数与类型化枚举，不从这些数字推断"任务做完了"。
    /// </summary>
    public string ExecutionSurfaceText
    {
        get => _executionSurfaceText;
        private set => Set(ref _executionSurfaceText, value);
    }

    internal static string DescribeBatchSettled(
        int requested, int terminal, int succeeded, int failed, int refused, int reused) =>
        $"工具批次：请求 {requested} · 终结 {terminal} · 成功 {succeeded} · 失败 {failed}"
        + $" · 拒绝 {refused} · 复用 {reused}";

    internal static string DescribeFrontier(int actionsSinceAdvance, int actionsSinceDelivery, ulong evidenceRevision) =>
        $"执行前沿：未推进动作 {actionsSinceAdvance} · 未交付推进 {actionsSinceDelivery} · 证据修订 {evidenceRevision}";

    internal static string DescribeNegativeFact(string toolName, string target, string failure) =>
        $"负事实：{toolName} 对 {target} 失败（{failure}）——这是已记录的失败事实，不是空结果";

    internal static string DescribeScopeClosed(string scopeId, int transitions) =>
        $"作用域已关闭：{scopeId}（{transitions} 条生命周期迁移）";

    internal void ApplyBatchSettledForTests(int requested, int terminal, int succeeded, int failed, int refused, int reused)
        => ExecutionSurfaceText = DescribeBatchSettled(requested, terminal, succeeded, failed, refused, reused);

    internal void ApplyFrontierForTests(int actionsSinceAdvance, int actionsSinceDelivery, ulong evidenceRevision)
        => ExecutionSurfaceText = DescribeFrontier(actionsSinceAdvance, actionsSinceDelivery, evidenceRevision);

    internal void ApplyNegativeFactForTests(string toolName, string target, string failure)
        => ExecutionSurfaceText = DescribeNegativeFact(toolName, target, failure);

    internal void ApplyScopeClosedForTests(string scopeId, int transitions)
        => ExecutionSurfaceText = DescribeScopeClosed(scopeId, transitions);

    private string _taskProgressText = "任务进度：宿主未报告（unavailable）。";

    /// <summary>
    /// 任务进度更新：只转述宿主回执（是否被接受、改了哪些字段、新修订号）。
    /// 被拒绝也不能说成功。
    /// </summary>
    public string TaskProgressText
    {
        get => _taskProgressText;
        private set => Set(ref _taskProgressText, value);
    }

    internal static string DescribeTaskProgress(
        string taskId, bool accepted, IReadOnlyList<string> changedFields, string reason)
    {
        var fields = changedFields.Count > 0 ? string.Join("、", changedFields) : "无";
        var head = accepted
            ? $"任务进度已更新：{taskId}（变更字段 {fields}）"
            : $"任务进度被拒绝：{taskId}（{reason}）";
        return head;
    }

    internal void ApplyTaskProgressForTests(string taskId, bool accepted, IReadOnlyList<string> fields, string reason)
        => TaskProgressText = DescribeTaskProgress(taskId, accepted, fields, reason);

    private string _completionText = "完成判定：宿主未报告（unavailable）。";

    /// <summary>完成机会的处置：宿主给什么说什么，本机不判定任务是否完成。</summary>
    public string CompletionText
    {
        get => _completionText;
        private set => Set(ref _completionText, value);
    }

    internal static string DescribeCompletionOpportunity(string disposition, string reason) =>
        reason.Length > 0
            ? $"完成机会：{disposition}（{reason}）"
            : $"完成机会：{disposition}";

    internal void ApplyCompletionForTests(string disposition, string reason)
        => CompletionText = DescribeCompletionOpportunity(disposition, reason);

    private string _gcText = "存储回收：宿主未报告（unavailable）。";

    /// <summary>
    /// 上下文/存储回收：分别报告「驱逐/复活/外置」与「扫描/删除/锚点保护/IO 错误」。
    /// IO 错误必须单独说——那是"没删成"，不是"已经没了"。
    /// </summary>
    public string GcText
    {
        get => _gcText;
        private set => Set(ref _gcText, value);
    }

    internal static string DescribeContextGc(int markedRoots, int resident, int evicted, int reactivated, int externalized) =>
        $"上下文回收：标记根 {markedRoots} · 常驻 {resident} · 驱逐 {evicted} · 复活 {reactivated} · 外置 {externalized}";

    internal static string DescribeStorageGc(int scanned, int deleted, int anchorProtected, int ioErrors)
    {
        var head = $"存储回收：扫描 {scanned} · 删除 {deleted} · 锚点保护 {anchorProtected}";
        return ioErrors > 0
            ? head + $" · IO 错误 {ioErrors}（这些条目被保留，不是已删除）"
            : head;
    }

    internal void ApplyContextGcForTests(int markedRoots, int resident, int evicted, int reactivated, int externalized)
        => GcText = DescribeContextGc(markedRoots, resident, evicted, reactivated, externalized);

    internal void ApplyStorageGcForTests(int scanned, int deleted, int anchorProtected, int ioErrors)
        => GcText = DescribeStorageGc(scanned, deleted, anchorProtected, ioErrors);

    private string _modelRetryText = string.Empty;

    /// <summary>
    /// 模型重试：第几次、等多久。没有重试时为空（不显示比显示 0 更诚实）。
    /// </summary>
    public string ModelRetryText
    {
        get => _modelRetryText;
        private set
        {
            if (Set(ref _modelRetryText, value))
            {
                Raise(nameof(HasModelRetry));
            }
        }
    }

    public bool HasModelRetry => _modelRetryText.Length > 0;

    private string _protocolCacheText = "协议体缓存：宿主未报告（unavailable）。";

    /// <summary>
    /// 协议体缓存命中：命中率只在 eligible>0 时给，
    /// 否则「没有可缓存帧」和「0% 命中」会混为一谈。
    /// </summary>
    public string ProtocolCacheText
    {
        get => _protocolCacheText;
        private set => Set(ref _protocolCacheText, value);
    }

    internal void ApplyModelRetryForTests(uint attempt, ulong delayMs)
        => ModelRetryText = $"模型重试：第 {attempt} 次，等待 {delayMs}ms 后再试。";

    internal void ApplyProtocolCacheForTests(ulong eligible, ulong hit, ulong miss, ulong invalidated)
    {
        if (eligible == 0)
        {
            ProtocolCacheText = $"协议体缓存：本次没有可缓存帧（miss {miss} · 失效 {invalidated}），命中率不适用。";
            return;
        }
        var rate = hit * 100.0 / eligible;
        ProtocolCacheText =
            $"协议体缓存：命中 {hit}/{eligible}（{rate:0.#}%）· miss {miss} · 失效 {invalidated}";
    }

    /// <summary>验收回执行（对应后端 acceptance_receipts_recorded）。</summary>
    public ObservableCollection<string> AcceptanceRows { get; } = new();

    public bool HasAcceptanceRows => AcceptanceRows.Count > 0;

    /// <summary>执行验证通行（对应后端 execution_verification_pass）。</summary>
    public ObservableCollection<string> VerificationRows { get; } = new();

    public bool HasVerificationRows => VerificationRows.Count > 0;

    /// <summary>验收区空态：契约有字段，只是本次还没收到。</summary>
    public string AcceptanceEmptyText =>
        "宿主未报告验收回执（unavailable）：本次会话还没有收到 acceptance_receipts_recorded 事件。"
        + "契约字段齐全（验收项编号 / 覆盖域 / 验证修订），收到后本页直接展示。";

    internal void ApplyAcceptanceForTests(IReadOnlyList<uint> criteria, string domain, ulong verificationRevision)
    {
        var items = criteria.Count > 0 ? string.Join("、", criteria) : "无";
        AcceptanceRows.Add($"验收项 {items} · 覆盖域 {domain} · 验证修订 {verificationRevision}");
        Raise(nameof(HasAcceptanceRows));
    }

    internal void ApplyVerificationForTests(string tool, string kind, string equivalence)
    {
        VerificationRows.Add($"{tool} · {kind} · {equivalence}");
        Raise(nameof(HasVerificationRows));
    }

    /// <summary>压缩条目列表（对应后端 compactions[]），按到达顺序追加。</summary>
    public ObservableCollection<CompactionRowViewModel> Compactions { get; } = new();

    public bool HasCompactions => Compactions.Count > 0;

    /// <summary>折叠时最多显示最近几条（越界只影响展示，不影响合计）。</summary>
    private const int CompactionCollapsedCount = 3;

    private bool _isCompactionExpanded;

    /// <summary>展开/收起全部压缩条目。</summary>
    public bool IsCompactionExpanded
    {
        get => _isCompactionExpanded;
        set
        {
            if (Set(ref _isCompactionExpanded, value))
            {
                RebuildVisibleCompactions();
            }
        }
    }

    /// <summary>当前展示的条目（折叠时只给最近 N 条）。</summary>
    public ObservableCollection<CompactionRowViewModel> VisibleCompactions { get; } = new();

    /// <summary>条目多于折叠阈值时才显示展开按钮。</summary>
    public bool HasCompactionOverflow => Compactions.Count > CompactionCollapsedCount;

    public string CompactionToggleText => _isCompactionExpanded
        ? "收起"
        : $"展开全部 {Compactions.Count} 条";

    private void RebuildVisibleCompactions()
    {
        VisibleCompactions.Clear();
        var source = _isCompactionExpanded || Compactions.Count <= CompactionCollapsedCount
            ? Compactions
            : Compactions.Skip(Math.Max(0, Compactions.Count - CompactionCollapsedCount));
        foreach (var row in source)
        {
            VisibleCompactions.Add(row);
        }
        Raise(nameof(HasCompactionOverflow));
        Raise(nameof(CompactionToggleText));
    }

    /// <summary>自检/探针用：切换展开状态。</summary>
    internal void ToggleCompactionExpanded() => IsCompactionExpanded = !IsCompactionExpanded;

    /// <summary>
    /// 压缩合计：只累加 observed/estimated，unknown 单独计数——
    /// 未知成本不能当成 0 参与求和。
    /// </summary>
    /// <summary>
    /// 压缩区空态：区分「车道未启用 → 压缩不会发生」与「已启用但本次没收到」。
    /// 这两种情况对用户的意义完全不同，不能都说成「没有压缩」。
    /// </summary>
    public string CompactionEmptyText => _maintenanceLaneProxyOn
        ? "压缩记录：维护车道已启用，但本次会话还没有收到压缩事件。"
        : "压缩记录：维护车道未启用，压缩不会发生——这不是「0 次压缩」。";

    public string CompactionTotalText
    {
        get
        {
            if (Compactions.Count == 0)
            {
                return "压缩合计：还没有压缩条目。";
            }
            ulong input = 0, output = 0;
            var unknown = 0;
            foreach (var row in Compactions)
            {
                if (row.IsUnknown)
                {
                    unknown++;
                    continue;
                }
                input += row.InputTokens;
                output += row.OutputTokens;
            }
            var head = $"压缩合计：{Compactions.Count} 条 · {input} → {output} token";
            return unknown > 0
                ? head + $"；其中 {unknown} 条身份未知，未计入合计"
                : head;
        }
    }

    internal void ApplyCompactionRowForTests(string reason, ulong items, ulong input, ulong output, string identity, ulong? cached)
    {
        Compactions.Add(new CompactionRowViewModel(reason, items, input, output, identity, cached, null, null, 1, 0));
        RebuildVisibleCompactions();
        Raise(nameof(HasCompactions));
        Raise(nameof(CompactionTotalText));
    }

    private string _maintenanceReportText = "维护报告：还没有收到（宿主未上报维护 pass）。";

    /// <summary>最近一次维护 pass 的审计事实（trigger + 生命周期计数 + 推迟/预算）。</summary>
    public string MaintenanceReportText
    {
        get => _maintenanceReportText;
        private set => Set(ref _maintenanceReportText, value);
    }

    internal void ApplyMaintenanceReportForTests(string trigger, int promoted, int cooled, int archived, int tombstoned, int deferred, bool budgetExhausted, int truncated)
        => ApplyMaintenanceReport(trigger, promoted, cooled, archived, tombstoned, deferred, budgetExhausted, truncated);

    private void ApplyMaintenanceReport(string trigger, int promoted, int cooled, int archived, int tombstoned, int deferred, bool budgetExhausted, int truncated)
    {
        var head = $"维护报告（{DescribeTrigger(trigger)}）：晋升 {promoted} · 冷却 {cooled} · 归档 {archived} · 语义终结 {tombstoned}";
        var parts = new List<string> { head };
        if (truncated > 0)
        {
            parts.Add($"转移记录已省略 {truncated} 行");
        }
        if (deferred > 0)
        {
            parts.Add($"预算用尽，剩余 {deferred} 项推迟到下次维护");
        }
        if (budgetExhausted)
        {
            parts.Add("压缩预算已耗尽（本 pass）");
        }
        MaintenanceReportText = string.Join("；", parts);
    }

    private static string DescribeTrigger(string trigger) => trigger switch
    {
        "user_input" => "输入后",
        "before_model" => "模型前",
        "after_model" => "模型后",
        "after_tool" => "工具后",
        "focus_changed" => "焦点变更",
        "task_completed" => "任务完成",
        "checkpoint" => "检查点",
        _ => trigger,
    };

    /// <summary>本轮压缩次数（每轮提交时归零）。</summary>
    private int _roundCompactions;

    private string _lastCompactionSummary = string.Empty;

    /// <summary>自检用：不经过 JSON 也能记录一次压缩事实。</summary>
    internal void ApplyCompactionForTests(ulong input, ulong output, ulong sourceItems, string reason)
    {
        _costCompactions++;
        _costCompactionInput += input;
        _costCompactionOutput += output;
        _roundCompactions++;
        _lastCompactionSummary = sourceItems > 0
            ? $"最近一次：{sourceItems} 项 · {input} → {output} token（{reason}）"
            : $"最近一次：{input} → {output} token（{reason}）";
        Raise(nameof(CompactionVisibilityText));
    }


    /// <summary>C4: one summary line whose identity classes are never
    /// merged — observed is the bill, estimated/unknown are visible counts,
    /// and compaction is service-reported cost outside the bill.</summary>
    private string BuildCostSummaryText() =>
        $"成本账目：实测 {_costObservedRounds} 轮（输入 {_costObservedInput} · 输出 {_costObservedOutput}" +
        $" · 缓存读 {_costObservedCached}）" +
        (_costEstimatedRounds > 0
            ? $" · 估算 {_costEstimatedRounds} 轮（输入 {_costEstimatedInput} · 输出 {_costEstimatedOutput}）"
            : string.Empty) +
        (_costUnknownRounds > 0 ? $" · 未知 {_costUnknownRounds} 轮" : string.Empty) +
        (_costMaintenanceRounds > 0
            ? $" · 维护压缩调用 {_costMaintenanceRounds} 轮（输入 {_costMaintenanceInput} · 输出 {_costMaintenanceOutput}）"
            : string.Empty) +
        (_costReviewRounds > 0
            ? $" · 证据复核 {_costReviewRounds} 轮（输入 {_costReviewInput} · 输出 {_costReviewOutput}）"
            : string.Empty) +
        (_costCompactions > 0
            ? $" · 压缩 {_costCompactions} 次（输入 {_costCompactionInput} · 输出 {_costCompactionOutput}，服务端报告，未带实测身份）"
            : string.Empty);


    private void ResetCostAccount()
    {
        _costObservedInput = 0;
        _costObservedOutput = 0;
        _costObservedCached = 0;
        _costObservedRounds = 0;
        _costEstimatedInput = 0;
        _costEstimatedOutput = 0;
        _costEstimatedRounds = 0;
        _costUnknownRounds = 0;
        _costMaintenanceRounds = 0;
        _costMaintenanceInput = 0;
        _costMaintenanceOutput = 0;
        _costReviewRounds = 0;
        _costReviewInput = 0;
        _costReviewOutput = 0;
        _costCompactions = 0;
        _costCompactionInput = 0;
        _costCompactionOutput = 0;
        _costRenderRowsShed = 0;
        CostSummaryText = "成本账目：暂无模型调用。";
        _hasRoundUsage = false;
        _lastRoundInputTokens = 0;
        _lastRoundOutputTokens = 0;
        _lastRoundCachedTokens = 0;
        _cacheHitHistory.Clear();
        _roundCompactions = 0;
        _lastCompactionSummary = string.Empty;
        Compactions.Clear();
        _isCompactionExpanded = false;
        RebuildVisibleCompactions();
        Raise(nameof(IsCompactionExpanded));
        Raise(nameof(HasCompactions));
        Raise(nameof(CompactionTotalText));
        Raise(nameof(CompactionVisibilityText));
        Raise(nameof(CacheTrendText));
        Raise(nameof(TurnThroughputText));
        Raise(nameof(ContextUsageText));
        Raise(nameof(IsContextNearLimit));
        Raise(nameof(HasContextPercent));
        Raise(nameof(ContextPercentText));
        Raise(nameof(ContextRingGeometry));
        Raise(nameof(ContextPressureText));
        Raise(nameof(ContextUsageBrush));
    }


    private void ClearOutstandingSubmit()
    {
        _outstandingSubmitId = null;
        _outstandingSubmitGoal = null;
        _outstandingSubmitAwaitingReceipt = false;
        _outstandingSubmitResolutionReported = false;
    }


    private static string DescribeSteerRejection(WorkSteerRejection? rejection) => rejection switch
    {
        WorkSteerRejection.ExpectedTaskMismatch => "指定的任务不是当前任务",
        WorkSteerRejection.NoActiveTask => "当前没有活动任务（steer 不创建任务，请用发送新建）",
        WorkSteerRejection.QueueFull => "本轮纠偏槽已被占用（等这一槽被执行后再插）",
        _ => "宿主未说明原因",
    };


    /// <summary>
    /// 本轮结束（完成/取消/失败）时补一张改动汇总。三种结束方式都可能有写入，
    /// 所以都要结算，而不是只在成功结束时结算。
    /// </summary>
    private bool _isLightboxOpen;

    private Avalonia.Media.IImage? _lightboxImage;

    private string _lightboxCaption = string.Empty;


    /// <summary>大图浮层是否打开（纯视图状态）。</summary>
    public bool IsLightboxOpen
    {
        get => _isLightboxOpen;
        private set => Set(ref _isLightboxOpen, value);
    }


    public Avalonia.Media.IImage? LightboxImage
    {
        get => _lightboxImage;
        private set => Set(ref _lightboxImage, value);
    }


    public string LightboxCaption
    {
        get => _lightboxCaption;
        private set => Set(ref _lightboxCaption, value);
    }


    /// <summary>点图片打开浮层：只放大已经在本机加载好的那张图，不重新读盘。</summary>
    public void OpenLightbox(ToolCallRow row)
    {
        if (row.PreviewBitmap is null)
        {
            return;
        }
        LightboxImage = row.PreviewBitmap;
        LightboxCaption = row.PreviewCaption.Length > 0 ? row.PreviewCaption : row.Target;
        IsLightboxOpen = true;
    }


    public void CloseLightbox() => IsLightboxOpen = false;


    /// <summary>本机图片预览的体积上限：超过就不解码，避免卡住 UI。</summary>
    private const long MaxImagePreviewBytes = 8 * 1024 * 1024;


    /// <summary>一次会话里自动加载预览的次数上限，避免长会话反复解码图片。</summary>
    private const int MaxAutoPreviews = 30;


    private int _autoPreviewCount;


    /// <summary>能解码的图片扩展名（svg/ico 不在其中，只提示不可预览）。</summary>
    private static readonly string[] PreviewableImageExtensions =
        [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"];


    /// <summary>
    /// 展开/收起工具行的本机图片预览。字节来自本机文件，界面上必须标注来源：
    /// 这不是宿主返回的工件，只是本机对同一路径的读图。
    /// </summary>
    public async Task ToggleImagePreviewAsync(ToolCallRow row)
    {
        if (row.IsPreviewExpanded)
        {
            row.IsPreviewExpanded = false;
            return;
        }
        row.IsExpanded = true;
        await EnsureImagePreviewLoadedAsync(row).ConfigureAwait(true);
    }


    /// <summary>
    /// 只加载、不改变展开状态：自动预览走这条路，于是默认收起时行内显示微缩图，
    /// 展开才看大图——两个状态都能直接看到，不需要先点一次。
    /// </summary>
    public async Task EnsureImagePreviewLoadedAsync(ToolCallRow row)
    {
        if (row.HasPreviewBitmap)
        {
            return;
        }

        var path = ResolveLocalImagePath(row.PreviewSource);
        if (path is null)
        {
            row.PreviewNote = "本机预览：从目标里解析不出文件路径。";
            return;
        }
        var extension = Path.GetExtension(path).ToLowerInvariant();
        if (!PreviewableImageExtensions.Contains(extension))
        {
            row.PreviewNote = $"本机预览：{extension} 不支持在本机解码（可预览 png/jpg/gif/webp/bmp）。";
            return;
        }
        if (!File.Exists(path))
        {
            row.PreviewNote = "本机预览：文件不存在（可能已被移动或删除）。";
            return;
        }
        var length = new FileInfo(path).Length;
        if (length > MaxImagePreviewBytes)
        {
            row.PreviewNote = $"本机预览：文件 {length / 1024 / 1024} MB，超过 {MaxImagePreviewBytes / 1024 / 1024} MB 上限，未解码。";
            return;
        }

        try
        {
            // 先读文件头拿真实尺寸（解码会缩放，缩放后的尺寸不是原图尺寸）。
            var dimensions = await Task.Run(() =>
            {
                using var stream = File.OpenRead(path);
                return Infrastructure.ImageDimensions.TryReadPng(stream);
            }).ConfigureAwait(true);

            var bitmap = await Task.Run(() =>
            {
                using var stream = File.OpenRead(path);
                // 只解码到显示需要的宽度，避免整图占用内存。
                return Avalonia.Media.Imaging.Bitmap.DecodeToWidth(stream, 520);
            }).ConfigureAwait(true);
            row.PreviewBitmap = bitmap;
            // 尺寸只在能从文件头读准时显示；读不到就不写尺寸，不拿解码尺寸冒充原图尺寸。
            var size = dimensions is { } pixels
                ? $"{pixels.Width}×{pixels.Height} · "
                : string.Empty;
            row.PreviewCaption = $"{Path.GetFileName(path)} · {size}{length / 1024} KB · 本机预览";
            row.PreviewNote = $"读自本机文件，不是宿主返回的工件（{length} 字节）";
        }
        catch (Exception failure)
        {
            row.PreviewNote = $"本机预览失败：{failure.GetType().Name}（{failure.Message}）";
        }
    }


    /// <summary>把工具目标解析成本机绝对路径；解析不出返回 null。</summary>
    private string? ResolveLocalImagePath(string target)
    {
        var raw = target.Trim().Trim('"', '\'');
        if (raw.Length == 0)
        {
            return null;
        }
        // 目标可能是纯路径，也可能是整条命令（模型常把路径包在 shell 里）：
        // 先按图片扩展名扫出第一个像路径的片段，扫不到再用原文。
        var candidate = raw;
        var match = System.Text.RegularExpressions.Regex.Match(
            raw,
            @"[^\s'""`()\[\];,]+\.(?:png|jpe?g|gif|webp|bmp)",
            System.Text.RegularExpressions.RegexOptions.IgnoreCase);
        if (match.Success)
        {
            candidate = match.Value;
        }
        try
        {
            return Path.IsPathRooted(candidate)
                ? Path.GetFullPath(candidate)
                : Path.GetFullPath(Path.Combine(_workspaceRoot, candidate));
        }
        catch (Exception)
        {
            return null;
        }
    }


    /// <summary>C2: length of an incomplete trailing UTF-8 sequence in the
    /// window (its bytes stay buffered; only the display holds them back).
    /// Trailing ASCII (and complete sequences) return 0.</summary>
    private static int IncompleteUtf8TailLength(List<byte> buffer)
    {
        var continuations = 0;
        var i = buffer.Count;
        while (i > 0 && continuations < 4 && (buffer[i - 1] & 0xC0) == 0x80)
        {
            i--;
            continuations++;
        }
        if (i == 0)
        {
            return continuations; // no lead byte in the window at all
        }
        var lead = buffer[i - 1];
        var expected =
            (lead & 0xF8) == 0xF0 ? 4 :
            (lead & 0xF0) == 0xE0 ? 3 :
            (lead & 0xE0) == 0xC0 ? 2 : 1;
        return continuations + 1 < expected ? continuations + 1 : 0;
    }


    /// <summary>F07: the current selection ordinal (drill observation).</summary>
    internal long SelectionSequenceForTests => Volatile.Read(ref _selectionSequence);


    /// <summary>Owns the fallback timer handle so disposal stays total even
    /// when no dispatcher was available.</summary>
    private sealed class DispatcherTimerHolder(IDisposable handle) : IDisposable
    {
        public void Dispose() => handle.Dispose();
    }
}
