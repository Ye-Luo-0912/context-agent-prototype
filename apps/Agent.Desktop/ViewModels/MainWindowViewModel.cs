using System.Collections.ObjectModel;
using System.IO;
using System.Text;
using System.Windows.Input;
using Avalonia.Media;
using FocusAgent.Client;
using FocusAgent.Desktop.Fixture;
using FocusAgent.Desktop.Infrastructure;

namespace FocusAgent.Desktop.ViewModels;

public sealed class TaskItemViewModel
{
    public string TaskId { get; init; } = string.Empty;
    public string Goal { get; init; } = string.Empty;
    public string StatusLine { get; init; } = string.Empty;
    public IBrush StatusBrush { get; init; } = new SolidColorBrush(Color.Parse("#8A9099"));
    public string ActivityText { get; init; } = string.Empty;
    public DateTime? LastActivity { get; init; }

    public static TaskItemViewModel From(TaskSnapshotEntry entry, bool isFocused, DateTime? lastActivity = null) => new()
    {
        TaskId = entry.TaskId,
        Goal = entry.Goal,
        ActivityText = Infrastructure.TimeText.Relative(lastActivity),
        LastActivity = lastActivity,
        StatusLine = StatusText(entry.Status) + (isFocused ? " · 焦点" : string.Empty),
        StatusBrush = new SolidColorBrush(Color.Parse(entry.Status switch
        {
            TaskSnapshotStatus.Active when isFocused => "#7C8CFF",
            TaskSnapshotStatus.Active => "#5FB67A",
            TaskSnapshotStatus.Suspended => "#C9A85E",
            TaskSnapshotStatus.Completed => "#8A9099",
            _ => "#8A9099",
        })),
    };

    private static string StatusText(TaskSnapshotStatus status) => status switch
    {
        TaskSnapshotStatus.Active => "活动",
        TaskSnapshotStatus.Suspended => "已挂起",
        TaskSnapshotStatus.Completed => "已完成（操作员接受语义随 P2 类型化字段区分）",
        _ => status.ToString(),
    };
}

/// <summary>
/// C3: one change-journal row (B3 <c>work.changes</c>). Renders only the
/// typed fields the server sent — the journal's internal <c>old_content</c>
/// never travels, so nothing here is prose-inferred or reconstructed.
/// </summary>
public sealed class ChangeGroupViewModel
{
    public string Path { get; init; } = string.Empty;

    public IReadOnlyList<ChangeRowViewModel> Items { get; init; } = [];

    /// <summary>组内累计字节增减；为 0 时不显示。</summary>
    public long TotalDeltaBytes { get; init; }

    public string DeltaText => TotalDeltaBytes == 0 ? string.Empty : $"{(TotalDeltaBytes > 0 ? "+" : "")}{TotalDeltaBytes}B";

    public bool HasDelta => TotalDeltaBytes != 0;

    public string CountText => $"{Items.Count} 次";

    public Avalonia.Media.IBrush DeltaBrush => TotalDeltaBytes > 0
        ? new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#8FD6A3"))
        : new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#E8A0A0"));

    private bool _isExpanded = true;

    /// <summary>组默认展开：分组是为了少滚动，不是为了多一次点击。</summary>
    public bool IsExpanded
    {
        get => _isExpanded;
        set
        {
            if (_isExpanded == value)
            {
                return;
            }
            _isExpanded = value;
            PropertyChanged?.Invoke(this, new System.ComponentModel.PropertyChangedEventArgs(nameof(IsExpanded)));
            PropertyChanged?.Invoke(this, new System.ComponentModel.PropertyChangedEventArgs(nameof(Glyph)));
        }
    }

    public string Glyph => IsExpanded ? "⌃" : "⌄";

    public event System.ComponentModel.PropertyChangedEventHandler? PropertyChanged;
}

/// <summary>一行 diff 的展示单元。</summary>
public sealed record DiffLineViewModel(
    string Text,
    string Sign,
    string OldNumber,
    string NewNumber,
    Avalonia.Media.IBrush Brush)
{
    public string NumberText => OldNumber.Length == 0 ? "      " + NewNumber : OldNumber;
}

public sealed class ChangeRowViewModel : ObservableObject
{
    /// <summary>宿主给出的「旧内容」工件引用；没有就不能展示 diff。</summary>
    public string OldArtifactRef { get; init; } = string.Empty;

    public bool HasOldArtifact => OldArtifactRef.Length > 0;

    private bool _isExpanded;

    /// <summary>这条变更的 diff 是否展开。</summary>
    public bool IsExpanded
    {
        get => _isExpanded;
        set
        {
            if (Set(ref _isExpanded, value))
            {
                Raise(nameof(DiffGlyph));
            }
        }
    }

    public string DiffGlyph => IsExpanded ? "⌃" : "⌄";

    private string _diffStatus = "尚未读取 diff。";

    /// <summary>diff 的来源与状态；必须说清旧内容来自宿主、新内容读自本机。</summary>
    public string DiffStatus
    {
        get => _diffStatus;
        set => Set(ref _diffStatus, value);
    }

    private bool _isDiffLoaded;

    public bool IsDiffLoaded
    {
        get => _isDiffLoaded;
        set => Set(ref _isDiffLoaded, value);
    }

    /// <summary>逐行 diff；只有展开并读取成功后才会有内容。</summary>
    public System.Collections.ObjectModel.ObservableCollection<DiffLineViewModel> DiffLines { get; } = [];

    public bool HasDiffLines => DiffLines.Count > 0;

    public void ReplaceDiff(IEnumerable<DiffLineViewModel> lines)
    {
        DiffLines.Clear();
        foreach (var line in lines)
        {
            DiffLines.Add(line);
        }
        Raise(nameof(HasDiffLines));
    }

    public string KindText { get; init; } = string.Empty;

    /// <summary>完整一行（保留给搜索/复制/悬停）。</summary>
    public string Line { get; init; } = string.Empty;

    /// <summary>结构化列：路径、动作、字节变化、时间。</summary>
    public string Path { get; init; } = string.Empty;

    public string ActionText { get; init; } = string.Empty;

    public string DeltaText { get; init; } = string.Empty;

    public string TimeText { get; init; } = string.Empty;

    /// <summary>事务号短形式，完整值在悬停里。</summary>
    public string TxShort { get; init; } = string.Empty;

    public bool HasPath => Path.Length > 0;

    public Avalonia.Media.IBrush DeltaBrush => DeltaText switch
    {
        var text when text.StartsWith('+') => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#8FD6A3")),
        var text when text.StartsWith('-') => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#E8A0A0")),
        _ => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#9AA0A8")),
    };

    /// <summary>一次变更的字节增减；只有能确定 before/after 的两类才计。</summary>
    public static long DeltaBytes(ChangeSummary change) =>
        change.Kind is ChangeSummaryKind.MutationPrepared
            or ChangeSummaryKind.DirectoryPrepared
            or ChangeSummaryKind.MutationCommitted
            or ChangeSummaryKind.DirectoryCommitted
            ? (long)change.BytesAfter - (long)change.BytesBefore
            : 0;

    public static ChangeRowViewModel From(ChangeSummary change)
    {
        var kind = KindTextFor(change.Kind);
        var line = change.Kind switch
        {
            ChangeSummaryKind.MutationPrepared or ChangeSummaryKind.DirectoryPrepared =>
                $"{change.Tool}·{change.Path}（{change.BytesBefore}→{change.BytesAfter} 字节，prepared）",
            ChangeSummaryKind.MutationCommitted or ChangeSummaryKind.DirectoryCommitted =>
                $"提交 {change.TxId}：{change.Path ?? change.EntryIdentity ?? "（缺路径）"}",
            ChangeSummaryKind.MutationRolledBack or ChangeSummaryKind.DirectoryRolledBack =>
                $"回滚 {change.TxId}：{change.Reason ?? "（无原因说明）"}",
            _ => $"变更 {change.TxId}",
        };
        // 字节差只在两端都可信时给出：prepared 的 before/after 是真实文件尺寸。
        var delta = DeltaBytes(change);
        var deltaText = delta == 0 ? string.Empty : $"{(delta > 0 ? "+" : "")}{delta}B";
        var time = change.TimestampMs == 0
            ? string.Empty
            : DateTimeOffset.FromUnixTimeMilliseconds((long)change.TimestampMs).ToLocalTime().ToString("HH:mm");
        return new ChangeRowViewModel
        {
            KindText = kind,
            Line = line,
            Path = change.Path ?? change.EntryIdentity ?? string.Empty,
            ActionText = change.Action ?? (change.Tool ?? string.Empty),
            DeltaText = deltaText,
            TimeText = time,
            TxShort = change.TxId.Length > 8 ? change.TxId[..8] : change.TxId,
            OldArtifactRef = change.OldContentArtifact ?? string.Empty,
        };
    }

    private static string KindTextFor(ChangeSummaryKind kind) => kind switch
    {
        ChangeSummaryKind.MutationPrepared => "修改·准备",
        ChangeSummaryKind.MutationCommitted => "修改·已提交",
        ChangeSummaryKind.MutationRolledBack => "修改·已回滚",
        ChangeSummaryKind.DirectoryPrepared => "目录·准备",
        ChangeSummaryKind.DirectoryCommitted => "目录·已提交",
        ChangeSummaryKind.DirectoryRolledBack => "目录·已回滚",
        _ => kind.ToString(),
    };
}

/// <summary>
/// C3: one read-only context row (B3 <c>work.context</c>). Shows the
/// summary's own bounded fields (id, kind label, importance, source); the
/// type-tagged engine dimensions stay raw labels — the client routes and
/// bounds context, it never re-interprets engine internals or attention.
/// </summary>
public sealed class ContextItemRowViewModel
{
    public string Id { get; init; } = string.Empty;
    public string KindLabel { get; init; } = string.Empty;
    public string Line { get; init; } = string.Empty;

    /// <summary>C4: freshness/residency tag rendered from the PLATFORM-2
    /// typed fields. A missing field (legacy server) renders as unknown —
    /// never guessed from kind or prose.</summary>
    public string FreshnessLabel { get; init; } = string.Empty;

    /// <summary>结构化列：范围与关注度分开显示，行不再挤成一串。</summary>
    public string ScopeLabel { get; init; } = string.Empty;

    public string AttentionLabel { get; init; } = string.Empty;

    public string SourceLabel { get; init; } = string.Empty;

    /// <summary>本轮已发送的项用强调色，其余中性。</summary>
    public Avalonia.Media.IBrush FreshnessBrush =>
        FreshnessLabel.Contains("本轮已发送", StringComparison.Ordinal)
            ? new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#7C8CFF"))
            : new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#7A8089"));

    public static ContextItemRowViewModel From(ContextItemSummary item)
    {
        var kind = item.Kind.ValueKind == System.Text.Json.JsonValueKind.String
            ? item.Kind.GetString() ?? "?"
            : "?";
        var source = string.IsNullOrEmpty(item.Source) ? "（无来源标注）" : item.Source;
        var freshness = Freshness(item);
        var scope = item.Scope.ValueKind == System.Text.Json.JsonValueKind.String
            ? item.Scope.GetString() ?? string.Empty
            : string.Empty;
        return new ContextItemRowViewModel
        {
            Id = item.Id,
            KindLabel = kind,
            FreshnessLabel = freshness,
            ScopeLabel = string.IsNullOrEmpty(item.ScopeId) ? scope : $"{scope}/{item.ScopeId}",
            AttentionLabel = $"重要性 {item.Importance:0.##}",
            SourceLabel = source,
            Line = $"{source} · 重要性 {item.Importance:0.##} · {freshness}",
        };
    }

    /// <summary>C4: the four-state freshness fact — actually sent this turn,
    /// resident (available but not in the latest surface), stored
    /// (pointer-only without a fetch), or unknown when the server predates
    /// the typed fields. warm/cold read as stored: neither is the working
    /// set.</summary>
    internal static string Freshness(ContextItemSummary item)
    {
        if (string.IsNullOrEmpty(item.Residency))
        {
            return "新鲜度未知";
        }
        return item.Residency switch
        {
            "resident" when item.SelectedCurrentTurn is true => "驻留 · 本轮已发送",
            "resident" => "驻留（未在最新表面）",
            "warm" => "暖缓冲（正文可取回）",
            "cold" or "external" => "存储中（仅摘要指针）",
            _ => "新鲜度未知",
        };
    }
}

/// <summary>
/// N4/F13: one pending approval's stable row. The row is created ONCE per
/// server request id and updated in place from typed snapshot facts — its
/// Allow/Deny commands are registered exactly once for the row's lifetime
/// and released with it. Fields the snapshot does not carry are shown as
/// unavailable; nothing is inferred from tool output or prose.
/// </summary>
public sealed class ApprovalItemViewModel : ObservableObject
{
    private string _callName = string.Empty;
    private string _riskLine = string.Empty;
    private string _targetLine = string.Empty;

    public ApprovalItemViewModel(string requestId, RelayCommand allowCommand, RelayCommand denyCommand)
    {
        RequestId = requestId;
        AllowCommand = allowCommand;
        DenyCommand = denyCommand;
    }

    public string RequestId { get; }

    public string CallName { get => _callName; private set { if (Set(ref _callName, value)) Raise(nameof(Title)); } }

    public string RiskLine { get => _riskLine; private set => Set(ref _riskLine, value); }

    public string TargetLine { get => _targetLine; private set => Set(ref _targetLine, value); }

    /// <summary>审计用的原始风险/目标文本（不带展示前缀）。</summary>
    public string RiskText { get; private set; } = string.Empty;

    public string TargetText { get; private set; } = string.Empty;

    public string Title => $"权限请求：{CallName}";

    public string RequestIdShort => RequestId.Length > 8 ? RequestId[..8] : RequestId;

    public string RequestIdLine => $"请求 {RequestIdShort}";

    /// <summary>桌面端只能逐次决定，不能建立长期授权；这句话必须显示。</summary>
    public string ScopeLine => "作用范围：本次调用；不建立长期授权，最终授权在宿主 Core。";

    public RelayCommand AllowCommand { get; }

    public RelayCommand DenyCommand { get; }

    /// <summary>Applies one typed snapshot entry. <see cref="ApprovalRisk"/>
    /// is the gate's own declaration; the target summary is the server's
    /// bounded projection — when absent, the row says so instead of guessing.
    /// </summary>
    public void UpdateFrom(PendingApprovalSnapshot entry)
    {
        CallName = entry.CallName;
        string riskText;
        if (entry.Risk == ApprovalRisk.WorkspaceWrite)
        {
            riskText = "工作区写入";
        }
        else if (entry.Risk == ApprovalRisk.ProcessExecution)
        {
            riskText = "进程执行";
        }
        else
        {
            riskText = entry.Risk.ToString();
        }
        RiskText = riskText;
        RiskLine = $"风险：{riskText}（服务端 gate 标注）";
        TargetText = entry.TargetSummary ?? string.Empty;
        TargetLine = entry.TargetSummary is { Length: > 0 } target
            ? $"目标：{target}"
            : "目标：不可用（审批请求未携带路径/命令事实）";
    }
}

/// <summary>最近项目条目：只用于左栏展示与切换。</summary>
public sealed record ProjectItem(string Name, string Path, bool Pinned = false);

/// <summary>全局搜索的一条结果（本机数据）。</summary>
public sealed record GlobalSearchHit(
    string ProjectPath,
    string ProjectName,
    string TaskId,
    string Title,
    string TimeLabel,
    string? Note,
    string MatchReason)
{
    public bool HasNote => !string.IsNullOrWhiteSpace(Note);

    public string ReasonText => $"命中：{MatchReason}";
}

/// <summary>权限审计的一行（本机记录）。</summary>
public sealed record ApprovalAuditRow(
    string TimeLabel,
    string CallName,
    string Risk,
    string Target,
    string Decision,
    string Mode)
{
    public bool IsDenied => Decision == "拒绝";

    /// <summary>决定用色：允许=绿、拒绝=琥珀；纯展示。</summary>
    public Avalonia.Media.IBrush DecisionBrush => IsDenied
        ? new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#C9A85E"))
        : new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#5FB67A"));
}

/// <summary>
/// 侧栏的一个项目节点：当前项目或最近项目。任务来自快照，对话来自本机索引，
/// 两者分开呈现——任务不是本机历史，历史也不代表当前状态。
/// </summary>
public sealed class ProjectNode : ObservableObject
{
    private bool _isExpanded = true;

    public required string Name { get; init; }

    public required string Path { get; init; }

    public bool IsCurrent { get; init; }

    public bool IsPinned { get; init; }

    public bool IsExpanded
    {
        get => _isExpanded;
        set
        {
            if (Set(ref _isExpanded, value))
            {
                Raise(nameof(Glyph));
            }
        }
    }

    public string Glyph => _isExpanded ? "▾" : "▸";

    public System.Collections.ObjectModel.ObservableCollection<TaskItemViewModel> Tasks { get; } = [];

    public System.Collections.ObjectModel.ObservableCollection<ConversationItem> Conversations { get; } = [];

    public bool HasConversations => Conversations.Count > 0;

    /// <summary>展开后没有任何对话时显示空态。</summary>
    public bool IsEmpty => !HasConversations;

    public string EmptyText => "暂无聊天";

    /// <summary>当前项目标注「当前」，其他项目显示路径。</summary>
    public string Subtitle => IsCurrent ? "当前项目" : Path;
}

/// <summary>其他项目里的一次对话（本机历史索引投影）。</summary>
public sealed record ConversationItem(
    string TaskId,
    string Goal,
    string TimeLabel,
    string ProjectPath,
    string? Note = null,
    string? ThreadId = null,
    string? ProjectName = null,
    bool ShowProject = false,
    bool IsCurrent = false,
    bool IsGroupHeader = false,
    string HeaderText = "")
{
    public bool HasNote => !string.IsNullOrWhiteSpace(Note);

    /// <summary>会话列表里的日期分组头（今天 / 昨天 / 更早）。</summary>
    public bool IsConversationRow => !IsGroupHeader;

    /// <summary>跨项目那一行才显示项目名：同一项目节点里再写一遍是噪音。</summary>
    public bool HasProjectLabel => ShowProject && !string.IsNullOrWhiteSpace(ProjectName);

    /// <summary>当前正在看的对话给一个点，其余不标（不臆造未读）。</summary>
    public bool ShowCurrentMarker => IsCurrent;
}

/// <summary>其他项目分组：名称、路径与最近几次对话。</summary>
public sealed class ProjectSummary
{
    public string Name { get; init; } = string.Empty;
    public string Path { get; init; } = string.Empty;
    public bool Pinned { get; init; }
    public IReadOnlyList<ConversationItem> Conversations { get; init; } = [];
    public bool HasConversations => Conversations.Count > 0;
}

public enum TransportKind
{
    /// <summary>The real platform host on its default local endpoint — the
    /// same derivation agent-host binds (N4). This is the default channel.</summary>
    RealHost = 0,
    WindowsNamedPipe = 1,
    UnixSocket = 2,
    /// <summary>Explicit layout preview over the fixture connection. NOT an
    /// executor and never the default.</summary>
    LayoutPreview = 3,
}

/// <summary>GUI-3: the cancel surface's honest phase. <see cref="Requested"/>
/// means the cancel request was SENT — not that the turn stopped; only a
/// typed ack (<c>TurnCancelAckStatus.Cancelled</c>) proves the barrier, a
/// <c>NoActiveTurn</c> ack is a fact (not a failure), and an undetermined
/// outcome keeps the side-effect warning until a trusted snapshot
/// re-derives the state.</summary>
public enum CancelRequestPhase
{
    Idle,
    Requested,
    Cancelled,
    NoActiveTurn,
    CommitInProgress,
    Unknown,
}

public sealed class MainWindowViewModel : ObservableObject, IAsyncDisposable
{
    private static readonly string[] TransportLabels =
    {
        "真实宿主（默认端点）",
        "Windows Named Pipe",
        "Unix Socket",
        "布局预览（非执行器）",
    };

    /// <summary>G3: bounded retained data — the lists never grow past these.</summary>
    private const int MaxRenderedTasks = 200;
    /// <summary>N4: output retention bounds, drilled by the lifecycle tests.</summary>
    internal const int MaxOutputLines = 400;
    internal const int MaxOutputBytes = 64 * 1024;

    private readonly IUiDispatcher _ui;
    private readonly CancellationTokenSource _lifetime = new();
    private IAgentConnection? _connection;
    private DeltaCoalescer? _deltaCoalescer;
    private Task? _eventPump;

    /// <summary>R14: explicit bounds on the pump→UI handoff, applied at the
    /// SOURCE. At most one drain callback is ever posted to the dispatcher,
    /// and the batched delta text is capped by the output budget, so a
    /// slow/paused UI holds a bounded backlog — never one callback per
    /// arrival.</summary>
    private const int MaxPendingUiItems = 64;
    private const int MaxPendingDeltaChars = MaxOutputBytes;

    private readonly object _handoffGate = new();
    private List<(IAgentConnection Connection, WorkEventNotification Item)> _pendingUiEvents = new();
    private StringBuilder _pendingUiDelta = new();

    /// <summary>F07: the connection instance the currently buffered delta
    /// text was produced by. The delta buffer has no per-item stamp (it is one
    /// coalesced string), so the era is tracked alongside it: a queued drain
    /// flushes the text only while THIS connection is still the live one, and
    /// <see cref="DisconnectCoreAsync"/> drops the buffer outright. Without
    /// this, a delta buffered under a retired connection was appended to the
    /// output panel with no era check at all.</summary>
    private IAgentConnection? _deltaEraConnection;
    private bool _uiDrainPosted;

    /// <summary>F13: connection era. Every await that ends in ApplySnapshot
    /// captures the era it started under; a result from a previous era (or a
    /// disconnected one) is dropped, never applied.</summary>
    private int _generation;

    /// <summary>F13: snapshot refresh single-flight.</summary>
    private int _refreshInFlight;

    /// <summary>Event-driven refresh coalescing: at most one queued refresh.</summary>
    private int _refreshQueued;

    private int _disposed;

    /// <summary>F13: stable approval rows keyed by the server's request id.</summary>
    private readonly Dictionary<string, ApprovalItemViewModel> _approvalRows = new();

    /// <summary>A submit whose server-side outcome is unknown keeps its
    /// client_request_id here so a retry of the same goal is idempotent.
    /// GUI-3/F06: the pair is resolved ONLY by the exact-request ledger query
    /// (<c>work.submit_result</c>) — the snapshot's task list is never
    /// consulted, because a same-goal task is not evidence about this request
    /// id. The goal is kept solely to compute the query's payload digest; it
    /// never takes part in any matching.</summary>
    private string? _outstandingSubmitId;
    private string? _outstandingSubmitGoal;

    /// <summary>R07: true while the outstanding submit is still awaiting its
    /// receipt (Pending); false once the receipt is lost or unknown, so the
    /// ledger query may resolve the key from facts. A PENDING submit must
    /// never be resolved by a concurrent refresh — that is what keeps a
    /// same-goal retry on the SAME client_request_id instead of a new
    /// admission.</summary>
    private bool _outstandingSubmitAwaitingReceipt;

    /// <summary>GUI-3/F06: single-flight for the ledger resolution query —
    /// every applied snapshot re-asks while a key is outstanding, and at most
    /// one query is in flight at any time.</summary>
    private int _submitResultQueryInFlight;

    /// <summary>GUI-3/F06: the indeterminate (Unknown/Expired/failed) verdict
    /// for the CURRENT outstanding id has been reported once. Definitive
    /// verdicts always report (they release the key, so they happen at most
    /// once per id); repeating "still unknown" on every snapshot would only
    /// bury the output panel.</summary>
    private bool _outstandingSubmitResolutionReported;

    /// <summary>Connection-loss observations for the CURRENT connection
    /// era (UI-thread confined). Zeroed on every successful rebuild and
    /// on disconnect; the banner uses it to separate a transient drop
    /// from a host that stays gone.</summary>
    private int _reconnectFailures;

    private readonly StringBuilder _outputBuilder = new();
    private readonly DispatcherTimerHolder _fallbackTimer;


    private bool _isConnected;
    private string _goalInput = string.Empty;
    private string _endpoint = AgentTransports.DefaultEndpoint();
    private int _transportIndex = (int)TransportKind.RealHost;
    private ulong _watermark;
    private string _focusText = "—";
    private string _focusTitle = "新对话";
    private string _runStateText = "运行状态：快照未获取（unavailable）。";
    private string _runStateBadge = "未知";
    private string _planText = "计划 / open loops：未读取任务锚点（unavailable）。";

    private bool _turnRunning;
    private bool _isEventStreamEnded;

    /// <summary>事件流反复结束时的自动重建次数上限，避免无限重连。</summary>
    private const int MaxStreamEndRebuilds = 3;

    private int _streamEndRebuilds;

    /// <summary>
    /// 事件流是否已经结束（但连接对象还在）。为 true 时界面必须停止暗示「实时」：
    /// 顶栏会显示降级，刷新快照才可能恢复。
    /// </summary>
    public bool IsEventStreamEnded
    {
        get => _isEventStreamEnded;
        private set
        {
            if (Set(ref _isEventStreamEnded, value))
            {
                Raise(nameof(ConnectionLabel));
            }
        }
    }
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
            }
        }
    }

    /// <summary>输入框下方的动作说明：运行中说明这次输入会插进当前回合。</summary>
    public string SubmitHintText => TurnRunning
        ? "运行中：「发送」= 插入指令到当前回合（不是新任务）"
        : "「继续」沿当前指令；新目标永远是新任务";
    private string _bannerText = string.Empty;
    private string _workspaceRoot = string.Empty;

    /// <summary>宿主绑定的工作区根（快照里的 canonical 投影）；空表示尚未拿到快照。</summary>
    public string WorkspaceRoot
    {
        get => _workspaceRoot;
        private set
        {
            if (Set(ref _workspaceRoot, value))
            {
                Raise(nameof(WorkspaceName));
                Raise(nameof(HasWorkspace));
                Raise(nameof(WorkspaceDisplay));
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

    /// <summary>
    /// 侧栏「项目」标题上的待批准徽标文案。
    ///
    /// 只反映快照的待批准请求数量——契约里的 PendingApprovalSnapshot 不含任务归属，
    /// 所以这里不把它摊到某个会话行上，避免编造归属。
    /// </summary>
    public string PendingBadgeText => PendingApprovalCount > 0
        ? $"{PendingApprovalCount} 待批准"
        : string.Empty;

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
    }

    /// <summary>折叠/展开一个项目节点。</summary>
    public void ToggleProjectNode(ProjectNode node) => node.IsExpanded = !node.IsExpanded;

    /// <summary>当前对话对应的任务 id（回放任务也算）；没有对话时为空。</summary>
    public string CurrentTaskId => _transcriptTaskId ?? string.Empty;

    public bool HasCurrentTask => CurrentTaskId.Length > 0;

    /// <summary>当前对话的目标文本：优先快照焦点目标，其次首条用户行。</summary>
    public string CurrentTaskGoal
    {
        get
        {
            if (_focusGoal is { Length: > 0 } focus)
            {
                return focus;
            }
            return Transcript.OfType<UserMessageRow>().FirstOrDefault()?.Text ?? string.Empty;
        }
    }

    /// <summary>某任务已保存的本机备注（没有返回空串）。</summary>
    public string NoteForTask(string taskId) =>
        LocalHistory.FirstOrDefault(item => item.TaskId == taskId)?.Note ?? string.Empty;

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
        ? new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#5FB67A"))
        : new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#7A8089"));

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

    /// <summary>清空指定项目的历史索引（不动回放缓存与服务端任务）。</summary>
    public void ClearProjectHistory(string path)
    {
        ProjectHistoryStore.Forget(path);
        RefreshLocalHistory();
        RefreshProjectHistory();
        AppendLog($"已清空项目历史索引：{path}");
    }

    /// <summary>置顶/取消置顶一个最近项目；只影响本机排序，不改变任何服务端事实。</summary>
    public void SetProjectPinned(string path, bool pinned)
    {
        ProjectStore.SetPinned(path, pinned);
        RefreshRecentProjects();
        RefreshProjectHistory();
    }

    /// <summary>
    /// 切换工作区：先试连已有宿主，没有再按工作区派生管道名拉起一个。
    /// 返回一句给用户看的结果，不隐去失败原因。
    /// </summary>
    public async Task<string> SwitchWorkspaceAsync(string path)
    {
        string target;
        try
        {
            target = Path.GetFullPath(path).TrimEnd('\\', '/');
        }
        catch (Exception failure)
        {
            return $"路径无效：{failure.Message}";
        }
        if (!Directory.Exists(target))
        {
            return "目录不存在";
        }
        if (IsConnected
            && string.Equals(_workspaceRoot.TrimEnd('\\', '/'), target, StringComparison.OrdinalIgnoreCase))
        {
            return "已在该工作区";
        }

        await DisconnectAsync();
        Endpoint = AgentHostLauncher.PipeNameFor(target);
        TransportIndex = (int)TransportKind.RealHost;

        var connected = await TryConnectSilentlyAsync();
        if (!connected)
        {
            if (!AgentHostLauncher.TryStart(target, Endpoint, out var message))
            {
                return message;
            }
            connected = await TryConnectSilentlyAsync();
        }
        if (!connected)
        {
            return "连接失败：宿主未就绪";
        }

        ProjectStore.Touch(target);
        RefreshRecentProjects();
        RefreshLocalHostText();
        return $"已切换到 {ProjectStore.NameOf(target)}";
    }

    public void RemoveRecentProject(string path)
    {
        ProjectStore.Remove(path);
        RefreshRecentProjects();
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

    private TaskItemViewModel? _selectedTask;
    private string _taskDetailText = "任务详情：未选择任务（unavailable）。";
    private bool _hasTaskDetail;
    private string _detailTaskId = string.Empty;
    private string _detailGoal = string.Empty;
    private string _detailStatusText = string.Empty;
    private string _detailInterpretation = string.Empty;
    private string _detailNextAction = string.Empty;

    /// <summary>详情面板是否已有结构化数据；没有时只显示一句可靠的状态说明。</summary>
    public bool HasTaskDetail
    {
        get => _hasTaskDetail;
        private set => Set(ref _hasTaskDetail, value);
    }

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
    private string _changesStatusText = "变更日志：未读取（unavailable）。";
    private string _artifactReference = string.Empty;
    private string _artifactText = "工件：未读取（unavailable）。只显示服务端有界返回的正文。";
    private string _contextStatusText = "只读 Context：未读取（unavailable）。";
    private string _contextPulseText = "上下文脉搏：尚未收到 context_prepared。";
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
    // C4: compaction cost (context_compacted). The event carries NO usage
    // identity, so its counters are service-reported numbers kept OUTSIDE
    // the observed model bill — never upgraded into "measured" by the GUI.
    private int _costCompactions;
    private ulong _costCompactionInput;
    private ulong _costCompactionOutput;
    private string _costSummaryText = "成本账目：暂无模型调用。";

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

    private readonly List<byte> _artifactWindow = new();
    private string? _artifactSessionReference;
    private ulong _artifactWindowStart;
    private int _artifactReadInFlight;

    public MainWindowViewModel(IUiDispatcher? uiDispatcher = null)
        : this(uiDispatcher, UiPreferences.Load())
    {
    }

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
        ContinueCommand = AsyncCommands.Add(
            () => ContinueAsync(),
            () => IsConnected,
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

    private void TickFallbackRefresh()
    {
        if (AutoRefresh && IsConnected)
        {
            _ = RefreshSnapshotCoreAsync(silent: true);
        }
    }

    private AsyncCommandGroup AsyncCommands { get; }

    public ICommand ConnectCommand { get; }
    public ICommand DisconnectCommand { get; }
    public ICommand SubmitCommand { get; }
    public ICommand ContinueCommand { get; }
    public ICommand CancelCommand { get; }
    public ICommand RefreshCommand { get; }

    // C3 read-only review commands (B3 routes).
    public ICommand RefreshChangesCommand { get; }
    public ICommand ReadArtifactCommand { get; }
    public ICommand RefreshContextCommand { get; }

    // C2 (GUI-2): artifact paging commands (PLATFORM-2 continuation cursor).
    public ICommand NextArtifactPageCommand { get; }
    public ICommand ReadArtifactTailCommand { get; }

    public ObservableCollection<TaskItemViewModel> Tasks { get; } = [];


    private List<TaskSnapshotEntry> _snapshotTasks = [];
    private string? _focusTaskId;

    private bool _stopHostsOnExit = true;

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

    private int _permissionMode;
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
                UiPreferences.Save(_isInspectorOpen, _inspectorTabIndex, _inspectorWidth, value);
            }
        }
    }

    public string PermissionModeText => _permissionMode switch
    {
        1 => "帮我批准",
        2 => "完全访问",
        _ => "请求批准",
    };

    public IReadOnlyList<string> PermissionModes { get; } =
        ["请求批准（每次询问）", "帮我批准（工作区写入自动允许）", "完全访问（全部自动允许）"];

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
            }
        }
    }

    public bool HasPendingApprovals => _pendingApprovalCount > 0;

    public string PendingApprovalText => $"待审批 {_pendingApprovalCount}";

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

    /// <summary>
    /// 「新对话」清空的是本机视图，不是服务端任务：提交前保持在空白页，
    /// 不因为快照焦点变化把旧对话重新贴回来。
    /// </summary>
    public void StartNewConversation()
    {
        _turnProducedText = false;
        _activeThreadId = null;
        FlushTranscriptSave();
        _composingNewConversation = true;
        _transcriptTaskId = null;
        ExitReplayOnly();
        _activeAssistantRow = null;
        _activeToolRow = null;
        Transcript.Clear();
        GoalInput = string.Empty;
        AfterTranscriptAppend();
    }

    /// <summary>新审批出现时请求视图把审批区滚到可见（只影响滚动，不改事实）。</summary>
    public event EventHandler? ApprovalAppeared;

    private bool _isInspectorOpen;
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

    /// <summary>重算命中：行级匹配（正文、工具摘要、通知），不解析渲染标记。</summary>
    private void RecomputeSearch()
    {
        foreach (var row in Transcript)
        {
            row.IsSearchHit = false;
            row.IsCurrentSearchHit = false;
        }
        _searchHits.Clear();
        _searchIndex = -1;

        var query = _searchQuery.Trim();
        if (query.Length > 0)
        {
            for (var i = 0; i < Transcript.Count; i++)
            {
                if (Transcript[i].SearchText.Contains(query, StringComparison.OrdinalIgnoreCase))
                {
                    _searchHits.Add(i);
                }
            }
        }

        if (_searchHits.Count > 0)
        {
            _searchIndex = 0;
            ApplySearchHighlight();
            SearchNavigateRequested?.Invoke(this, _searchHits[0]);
        }
        Raise(nameof(SearchStatusText));
    }

    private void ApplySearchHighlight()
    {
        foreach (var index in _searchHits)
        {
            Transcript[index].IsSearchHit = true;
        }
        for (var i = 0; i < _searchHits.Count; i++)
        {
            Transcript[_searchHits[i]].IsCurrentSearchHit = i == _searchIndex;
        }
        Raise(nameof(SearchStatusText));
    }

    /// <summary>本机权限审计（最近 200 条），只记录审批应答本身。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ApprovalAuditRow> ApprovalAudit { get; } = [];

    public bool HasApprovalAudit => ApprovalAudit.Count > 0;

    public string ApprovalAuditText => $"共 {ApprovalAudit.Count} 条（本机记录）";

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
        Raise(nameof(ApprovalAuditText));
    }

    private static string RiskTextOf(string risk) => risk switch
    {
        "WorkspaceWrite" => "工作区写入",
        "ProcessExecution" => "进程执行",
        _ => risk,
    };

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

    /// <summary>由本应用启动、当前仍存活的本地宿主数量（诊断信息，不含外部启动的）。</summary>
    public string LocalHostText => $"本地宿主：{AgentHostLauncher.ActiveCount} 个（本应用启动）";

    public void RefreshLocalHostText() => Raise(nameof(LocalHostText));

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

    private void RefreshLocalHistory()
    {
        if (_workspaceRoot.Length == 0)
        {
            LocalHistory.ReplaceWith([]);
            return;
        }

        // 侧栏列的是「会话线程」，不是单个任务：一次对话里的多轮任务归成一行。
        var threads = ThreadStore.ForWorkspace(_workspaceRoot)
            .OrderByDescending(thread => thread.LastActivityUtc)
            .Take(8)
            .ToArray();
        var items = new List<ConversationItem>();
        string? currentGroup = null;
        foreach (var thread in threads)
        {
            // 日期分组只在跨天时插入一次，同一天内连续排列。
            var group = DateGroupOf(thread.LastActivityUtc.ToLocalTime());
            if (group != currentGroup)
            {
                currentGroup = group;
                items.Add(new ConversationItem(string.Empty, string.Empty, string.Empty, _workspaceRoot,
                    IsGroupHeader: true, HeaderText: group));
            }
            {
                var lastTaskId = thread.TaskIds.Count > 0 ? thread.TaskIds[^1] : string.Empty;
                var note = lastTaskId.Length > 0
                    ? ProjectHistoryStore.Recent(_workspaceRoot, 40)
                        .FirstOrDefault(entry => string.Equals(entry.TaskId, lastTaskId, StringComparison.Ordinal))?.Note
                    : null;
                items.Add(new ConversationItem(
                    lastTaskId,
                    thread.Title,
                    Infrastructure.TimeText.Relative(thread.LastActivityUtc.ToLocalTime()),
                    _workspaceRoot,
                    note,
                    thread.ThreadId,
                    WorkspaceName,
                    ShowProject: false,
                    IsCurrent: string.Equals(thread.ThreadId, _transcriptTaskId, StringComparison.Ordinal)));
            }
        }
        LocalHistory.ReplaceWith(items);
    }

    /// <summary>把会话行按日期分组，插入分组头。</summary>
    private static List<ConversationItem> WithDateGroups(
        IEnumerable<(ConversationItem Item, DateTime Activity)> rows)
    {
        var list = new List<ConversationItem>();
        string? current = null;
        foreach (var (item, activity) in rows)
        {
            var group = DateGroupOf(activity);
            if (group != current)
            {
                current = group;
                list.Add(new ConversationItem(
                    string.Empty, string.Empty, string.Empty, item.ProjectPath,
                    IsGroupHeader: true, HeaderText: group));
            }
            list.Add(item);
        }
        return list;
    }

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
        ? new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#C9A85E"))
        : new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#9AA0A8"));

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

    /// <summary>导出本机历史与备注为 JSON 文本；只读，不改动任何数据。</summary>
    public string BuildHistoryExport()
    {
        var snapshot = ProjectHistoryStore.SnapshotAll();
        var payload = new
        {
            exportedAtUtc = DateTime.UtcNow,
            kind = "focus-agent.local-history",
            note = "本机历史索引与备注；不是服务端权威历史，也不代表任务完成。",
            projects = snapshot.Select(pair => new
            {
                workspace = pair.Key,
                conversations = pair.Value.Select(item => new
                {
                    taskId = item.TaskId,
                    goal = item.Goal,
                    status = item.Status,
                    lastSeenUtc = item.LastSeenUtc,
                    note = item.Note,
                }),
            }),
        };
        return System.Text.Json.JsonSerializer.Serialize(
            payload,
            new System.Text.Json.JsonSerializerOptions { WriteIndented = true });
    }

    /// <summary>给一次历史对话写本机备注；只改本机索引，不动服务端目标。</summary>
    public void SetHistoryNote(string taskId, string? note, string? projectPath = null)
    {
        ProjectHistoryStore.SetNote(projectPath ?? _workspaceRoot, taskId, note);
        RefreshLocalHistory();
        RefreshProjectHistory();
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

    /// <summary>打开本项目的一条历史对话（只读回放，不创建任务）。</summary>
    public void OpenLocalReplay(string taskId) => ShowReplayOnly(taskId);

    /// <summary>其他项目（非当前工作区）及其最近对话；只来自本机历史索引。</summary>
    public System.Collections.ObjectModel.ObservableCollection<ProjectSummary> OtherProjects { get; } = [];



    private string? _pendingSelectTaskId;
    private string? _replayOnlyTaskId;

    /// <summary>当前对话是否只是本机回放（服务端已无该任务）。</summary>
    public bool IsReplayOnly { get; private set; }

    private void ShowReplayOnly(string taskId)
    {
        // 回放缓存按线程保存：任务 id 要先解析到所属线程再取文件。
        var thread = ThreadStore.ForTask(taskId);
        var key = thread?.ThreadId ?? taskId;
        var rows = TranscriptStore.Load(key);

        if (rows.Count == 0)
        {
            AppendNotice("该对话不在服务端任务列表中，且本机没有可回放的内容。");
            return;
        }
        FlushTranscriptSave();
        Transcript.Clear();
        _activeAssistantRow = null;
        _activeToolRow = null;
        Transcript.Add(new NoticeRow
        {
            Text = "本机回放：服务端当前没有该任务，以下内容来自本机缓存，不代表当前状态。",
        });
        var skippedLeadingDivider = false;
        foreach (var row in rows)
        {
            // 旧版本可能把回放横幅写进了缓存：加载时过滤掉，避免叠加。
            if (row is NoticeRow notice && notice.Text.StartsWith("本机回放：", StringComparison.Ordinal))
            {
                continue;
            }
            // 缓存开头的日期分隔由下面的 EnsureLeadingDayDivider 统一补，
            // 这里跳过它，否则横幅前后会各出现一个「今天」。
            if (!skippedLeadingDivider && row is DayDividerRow && Transcript.Count == 1)
            {
                skippedLeadingDivider = true;
                continue;
            }
            Transcript.Add(row);
        }
        CollapseAdjacentDayDividers();
        EnsureLeadingDayDivider();
        _activeThreadId = thread?.ThreadId;
        _transcriptTaskId = key;
        _replayOnlyTaskId = key;
        RaiseCurrentTask();
        IsReplayOnly = true;
        AfterTranscriptAppend();
    }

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
            if (Set(ref _isInspectorOpen, value))
            {
                UiPreferences.Save(value, _inspectorTabIndex, _inspectorWidth, _permissionMode);
            }
        }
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

    /// <summary>状态面板用的只读事实：版本、传输、端点与计数。</summary>
    public string AppVersion => typeof(MainWindowViewModel).Assembly.GetName().Version?.ToString(3) ?? "dev";

    public string StatusSummary =>
        $"版本 {AppVersion} · 工作区 {WorkspaceName}\n"
        + $"任务 {Tasks.Count} · 回放 {Transcript.Count} 条";

    public string CurrentTransportLabel =>
        TransportIndex >= 0 && TransportIndex < Transports.Count ? Transports[TransportIndex] : "unknown";

    private string? _focusGoal;

    /// <summary>清空本机回放缓存：服务端任务、Core 事实与工作区都不受影响。</summary>
    public ICommand ClearReplayCommand { get; }

    private void ClearLocalReplay()
    {
        TranscriptStore.ClearAll();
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
    public ObservableCollection<ContextItemRowViewModel> ContextItems { get; } = [];

    public IReadOnlyList<string> Transports => TransportLabels;

    public int TransportIndex
    {
        get => _transportIndex;
        set
        {
            if (Set(ref _transportIndex, value))
            {
                Endpoint = (TransportKind)value switch
                {
                    TransportKind.WindowsNamedPipe => AgentTransports.DefaultPipeName,
                    TransportKind.UnixSocket => AgentTransports.DefaultSocketPathFor(Environment.CurrentDirectory),
                    _ => AgentTransports.DefaultEndpoint(),
                };
            }
        }
    }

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
            }
        }
    }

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

    private string _artifactSummary = "工件：未读取（unavailable）。";

    /// <summary>结构化摘要：引用 / 大小 / 窗口范围 / 是否到末尾。</summary>
    public string ArtifactSummary { get => _artifactSummary; private set => Set(ref _artifactSummary, value); }

    private string _artifactSizeText = string.Empty;

    /// <summary>大小与已读窗口区间。</summary>
    public string ArtifactSizeText { get => _artifactSizeText; private set => Set(ref _artifactSizeText, value); }

    private string _artifactBody = string.Empty;

    /// <summary>正文（只显示服务端有界返回的字节解码结果）。</summary>
    public string ArtifactBody => _artifactBody;

    /// <summary>还有后续页时给出下一页起点，否则说明已到末尾。</summary>
    public string ArtifactNextText => ArtifactNextOffset is { } next
        ? $"还有后续 · 下一页从字节 {next} 开始"
        : "已到文件末尾（eof）";

    public bool HasArtifactBody => _artifactBody.Length > 0;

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
                Raise(nameof(ArtifactNextText));
            }
        }
    }

    /// <summary>C3: status line of the read-only context panel.</summary>
    public string ContextStatusText { get => _contextStatusText; private set => Set(ref _contextStatusText, value); }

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


    public bool IsConnected
    {
        get => _isConnected;
        private set
        {
            if (Set(ref _isConnected, value))
            {
                SetConnectionLabel(value ? "已连接" : "未连接");
                AsyncCommands.RaiseCanExecute();
            }
        }
    }

    private string _connectionBaseLabel = "未连接";

    /// <summary>
    /// 顶栏连接文案。连接还在但事件流已断时，这里必须说清楚，
    /// 否则「已连接」会让人以为还能实时看到进展。
    /// </summary>
    public string ConnectionLabel =>
        IsEventStreamEnded && _connectionBaseLabel.Length > 0
            ? _connectionBaseLabel + "（事件流已断）"
            : _connectionBaseLabel;

    private void SetConnectionLabel(string value)
    {
        _connectionBaseLabel = value;
        Raise(nameof(ConnectionLabel));
    }

    public ulong Watermark { get => _watermark; private set => Set(ref _watermark, value); }

    public string FocusText { get => _focusText; private set => Set(ref _focusText, value); }

    /// <summary>顶栏标题：用户目标本身，不带 anchor/修订等内部术语。</summary>
    public string FocusTitle { get => _focusTitle; private set => Set(ref _focusTitle, value); }

    /// <summary>Honest execution state rendered only from typed snapshot
    /// fields; before the first snapshot it says so.</summary>
    public string RunStateText { get => _runStateText; private set => Set(ref _runStateText, value); }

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
        "已完成" => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#5FB67A")),
        "已启动" => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#7C8CFF")),
        _ => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#7A8089")),
    };

    /// <summary>GUI-3: the cancel request's phase and its honest text —
    /// "requested" from the moment the frame is sent, upgraded only by typed
    /// facts (ack / snapshot), never by hope.</summary>
    private CancelRequestPhase _cancelPhase = CancelRequestPhase.Idle;
    private string _cancelStateText = "尚未发出取消请求。";

    public CancelRequestPhase CancelPhase { get => _cancelPhase; private set => Set(ref _cancelPhase, value); }

    public string CancelStateText { get => _cancelStateText; private set => Set(ref _cancelStateText, value); }

    private void SetCancelPhase(CancelRequestPhase phase, string text)
    {
        CancelPhase = phase;
        CancelStateText = text;
    }

    /// <summary>GUI-3: while a cancel is in flight its outcome is owned by the
    /// in-flight request; snapshots must not re-derive the phase under it.</summary>
    private int _cancelInFlight;

    /// <summary>The snapshot carries no plan/open-loops projection yet — the
    /// panel says so instead of reconstructing one from event prose.</summary>
    public string PlanText { get => _planText; private set => Set(ref _planText, value); }

    /// <summary>G2 banner: resync / connection-loss state, never silently hidden.</summary>
    public string BannerText { get => _bannerText; private set => Set(ref _bannerText, value); }

    public string OutputText { get => _outputText; private set => Set(ref _outputText, value); }

    /// <summary>
    /// 对话流投影：用户目标、模型正文、工具步骤与系统提示。只做渲染，
    /// 不产出受理/完成/授权事实。
    /// </summary>
    public ObservableCollection<TranscriptRow> Transcript { get; } = new();

    public bool HasTranscript => Transcript.Count > 0;

    /// <summary>渲染层订阅它做自动滚动；视图不解析事件内容。</summary>
    public event EventHandler? TranscriptChanged;

    private bool _isPinnedToBottom = true;

    /// <summary>用户停在底部时才跟随新内容；向上翻阅读历史时不抢滚动。</summary>
    public bool IsPinnedToBottom
    {
        get => _isPinnedToBottom;
        set => Set(ref _isPinnedToBottom, value);
    }

    private AssistantMessageRow? _activeAssistantRow;
    private ToolCallRow? _activeToolRow;
    private string? _transcriptTaskId;

    /// <summary>
    /// 当前会话线程 id。线程是客户端的分组概念：一个线程里可以有多个任务
    /// （每次 submit 都是新任务），它们显示在同一条对话里。
    /// </summary>
    private string? _activeThreadId;
    private CancellationTokenSource? _transcriptSaveCts;

    private void AfterTranscriptAppend()
    {
        Raise(nameof(HasTranscript));
        Raise(nameof(StatusSummary));
        if (IsSearchOpen)
        {
            RecomputeSearch();
        }
        TranscriptChanged?.Invoke(this, EventArgs.Empty);
        ScheduleTranscriptSave();
    }

    /// <summary>
    /// 焦点任务切换时换页：先把当前投影落盘，再载入目标任务的本地回放。
    /// 回放只是本机观察到的渲染数据，不改变任何权威事实。
    /// </summary>
    private void SwitchTranscriptTask(string? focusId, string? focusGoal)
    {
        // 对话以「线程」为单位：一个线程可能含多轮任务。快照焦点是任务，
        // 这里先解析它所属的线程，再决定要不要换对话。
        var thread = focusId is null ? null : ThreadStore.ForTask(focusId);
        if (thread is null
            && focusId is not null
            && _workspaceRoot.Length > 0
            // 下面这个保护很关键：只有当本机既没有该任务的线程、也没有该任务自己的
            // 回放缓存时，才补建线程。否则打开一条旧对话会顺手建出一个空线程，
            // 把真正的历史挤到下面去。
            && !TranscriptStore.Has(focusId)
            && ThreadStore.ForWorkspace(_workspaceRoot)
                .All(existing => !existing.TaskIds.Contains(focusId, StringComparer.Ordinal)))
        {
            // 客户端之外创建的任务也要有自己的对话行，否则它无处可看。
            thread = ThreadStore.Create(
                _workspaceRoot,
                (focusGoal ?? string.Empty).Trim(),
                focusId);
        }
        var key = thread?.ThreadId ?? focusId;

        if (string.Equals(key, _transcriptTaskId, StringComparison.Ordinal))
        {
            // 同一线程内的下一轮：不换对话，直接把焦点目标更新一下。
            _focusGoal = focusGoal ?? _focusGoal;
            RaiseCurrentTask();
            return;
        }
        FlushTranscriptSave();
        _activeThreadId = thread?.ThreadId;
        _transcriptTaskId = key;
        _focusGoal = focusGoal;
        RaiseCurrentTask();
        Transcript.Clear();
        _activeAssistantRow = null;
        _activeToolRow = null;
        if (focusId is not null)
        {
            foreach (var row in TranscriptStore.Load(focusId))
            {
                Transcript.Add(row);
            }
            // 本客户端之外的入口创建的任务没有用户行：用快照里的目标补上，
            // 保证回放至少能看到「这次要做什么」。目标文本来自快照，不是编造。
            // 首行可能是日期分隔，不能据此判断「没有用户行」。
            var firstContent = Transcript.FirstOrDefault(row => row is not DayDividerRow);
            if (firstContent is not UserMessageRow)
            {
                var goal = (focusGoal ?? string.Empty).Trim();
                if (goal.Length > 0)
                {
                    var index = Transcript.Count > 0 && Transcript[0] is DayDividerRow ? 1 : 0;
                    Transcript.Insert(index, new UserMessageRow { Text = goal });
                }
            }
            CollapseAdjacentDayDividers();
            EnsureLeadingDayDivider();
        }
        AfterTranscriptAppend();
    }

    private void ScheduleTranscriptSave()
    {
        var taskId = _transcriptTaskId;
        // 回放内容不属于本任务的真实回放：写回去会污染缓存并产生重复横幅。
        if (taskId is null || Transcript.Count == 0 || _replayOnlyTaskId is not null)
        {
            return;
        }
        var rows = Transcript.ToList();
        _transcriptSaveCts?.Cancel();
        var cts = new CancellationTokenSource();
        _transcriptSaveCts = cts;
        _ = Task.Run(async () =>
        {
            try
            {
                await Task.Delay(700, cts.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return;
            }
            TranscriptStore.Save(taskId, rows);
        });
    }

    private void FlushTranscriptSave()
    {
        if (_replayOnlyTaskId is not null)
        {
            return;
        }
        var taskId = _transcriptTaskId;
        if (taskId is null || Transcript.Count == 0)
        {
            return;
        }
        _transcriptSaveCts?.Cancel();
        TranscriptStore.Save(taskId, Transcript.ToList());
    }

    private void AppendUserRow(string text)
    {
        if (text.Length == 0)
        {
            return;
        }
        // 竞态保护：快照可能先把快照目标补成用户行（SwitchTranscriptTask），
        // 随后受理回执再追加一次就会重复；紧邻同文视为同一行。
        if (Transcript.Count > 0
            && Transcript[^1] is UserMessageRow last
            && string.Equals(last.Text, text, StringComparison.Ordinal))
        {
            return;
        }
        // 用户提交即开启新回合：清空「本回合是否产出正文」的判定。
        _turnProducedText = false;
        _activeToolGroup = null;
        _turnStartedAt = DateTime.Now;
        var row = new UserMessageRow { Text = text };
        AddTranscriptRow(row);
        // 记住这一行：后续 user_message_accepted 的 applied/consumed 贴回这里。
        _pendingGoalRow = row;
        AfterTranscriptAppend();
    }

    /// <summary>本回合的用户提交时间；没有它就不给用时数字。</summary>
    private DateTime? _turnStartedAt;

    /// <summary>
    /// 追加一行的唯一入口：跨天时先插入日期分隔行。
    /// 日期来自本机观察时间，不引入服务端没有的时间事实。
    /// </summary>
    private void AddTranscriptRow(TranscriptRow row)
    {
        var lastDate = Transcript.Count == 0 ? (DateTime?)null : Transcript[^1].At.Date;
        if (lastDate is null || lastDate != row.At.Date)
        {
            Transcript.Add(new DayDividerRow
            {
                Label = DescribeDay(row.At),
                At = row.At,
            });
        }
        Transcript.Add(row);
    }

    /// <summary>
    /// 保证对话流以日期分隔开头。回放/快照路径是批量插入行，不会逐行走
    /// AddTranscriptRow，这里补一次，避免历史对话顶部没有日期。
    /// </summary>
    private void EnsureLeadingDayDivider()
    {
        if (Transcript.Count == 0 || Transcript[0] is DayDividerRow)
        {
            return;
        }
        Transcript.Insert(0, new DayDividerRow
        {
            Label = DescribeDay(Transcript[0].At),
            At = Transcript[0].At,
        });
    }

    /// <summary>
    /// 折叠相邻的日期分隔行。回放横幅与缓存里的分隔可能落在同一天，
    /// 不折叠就会出现连续两个「今天」。
    /// </summary>
    private void CollapseAdjacentDayDividers()
    {
        for (var i = Transcript.Count - 1; i > 0; i--)
        {
            if (Transcript[i] is DayDividerRow && Transcript[i - 1] is DayDividerRow)
            {
                Transcript.RemoveAt(i);
            }
        }
    }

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

    /// <summary>
    /// 追加回合结束胶囊。只有存在用户提交时间时才显示用时；
    /// 结果措辞描述「本轮」，不声称任务完成。
    /// </summary>
    private void AppendTurnSummary(string outcome, bool failed, bool cancelled)
    {
        var now = DateTime.Now;
        string duration;
        if (_turnStartedAt is { } start)
        {
            var elapsed = now - start;
            // 负值或离谱的跨度说明本机时钟不可信：宁可不给数字。
            if (elapsed > TimeSpan.Zero && elapsed < TimeSpan.FromHours(24))
            {
                duration = FormatDuration(elapsed);
            }
            else
            {
                duration = string.Empty;
            }
        }
        else
        {
            duration = string.Empty;
        }

        // 没有可用的起始时间时仍然要给出结束态：只显示「本轮结束」不显示数字。
        // 以前这里整行跳过，于是回合一结束画面什么都不出现，看起来像卡住了。
        AddTranscriptRow(new TurnSummaryRow
        {
            DurationText = duration,
            OutcomeText = outcome,
            IsFailed = failed,
            IsCancelled = cancelled,
            At = now,
        });
        // 起始时间留给紧随其后的 FlushTurnChanges 结算改动，不在这里清空。
        AfterTranscriptAppend();
    }

    private NoticeRow? AppendNotice(string text) => AppendNotice(text, NoticeKind.Info);

    private NoticeRow? AppendNotice(string text, NoticeKind kind)
    {
        if (text.Length == 0)
        {
            return null;
        }
        _activeToolGroup = null;
        var row = new NoticeRow { Text = text, Kind = kind };
        AddTranscriptRow(row);
        AfterTranscriptAppend();
        return row;
    }

    /// <summary>本轮是否已经产出过正文（用于「结束但无正文」的判定）。</summary>
    private bool _turnProducedText;

    private AssistantMessageRow EnsureAssistantRow()
    {
        if (_activeAssistantRow is null)
        {
            _activeAssistantRow = new AssistantMessageRow();
            AddTranscriptRow(_activeAssistantRow);
            Raise(nameof(HasTranscript));
        }
        return _activeAssistantRow;
    }

    private void AppendAssistantDelta(string delta)
    {
        if (delta.Length == 0)
        {
            return;
        }
        // 模型说话了：之后的工具调用属于新的连续段，不再并入上一组。
        _activeToolGroup = null;
        EnsureAssistantRow().Append(delta);
        _turnProducedText = true;
        TranscriptChanged?.Invoke(this, EventArgs.Empty);
        ScheduleTranscriptSave();
    }

    private void CloseAssistantRow()
    {
        if (_activeAssistantRow is null)
        {
            return;
        }
        _activeAssistantRow.IsStreaming = false;
        _activeAssistantRow = null;
    }

    /// <summary>当前仍在追加的同类工具组；遇到正文、通知或换回合就断开。</summary>
    private ToolGroupRow? _activeToolGroup;


    private void OpenToolRow(string name, string target)
    {
        CloseAssistantRow();
        var callName = name.Length == 0 ? "tool" : name;
        var kind = ToolGroupRow.Classify(callName, target);

        // 连续同类调用并入同一组；种类变化或中途有正文就新起一组。
        if (_activeToolGroup is null || _activeToolGroup.Kind != kind)
        {
            _activeToolGroup = new ToolGroupRow { Kind = kind };
            AddTranscriptRow(_activeToolGroup);
        }

        var row = new ToolCallRow
        {
            Name = callName,
            Target = target,
        };
        _activeToolGroup.Children.Add(row);
        _activeToolGroup.Refresh();
        _activeToolRow = row;
        AfterTranscriptAppend();
    }

    /// <summary>
    /// 从类型化参数里取一个可读目标：路径优先，其次命令/模式。只渲染参数，
    /// 不推断工具效果；取不到就留空。
    /// </summary>
    private static string DescribeToolTarget(System.Text.Json.JsonElement arguments)
    {
        if (arguments.ValueKind != System.Text.Json.JsonValueKind.Object)
        {
            return string.Empty;
        }
        foreach (var key in new[] { "path", "file", "pattern", "query", "reference", "goal" })
        {
            if (arguments.TryGetProperty(key, out var value)
                && value.ValueKind == System.Text.Json.JsonValueKind.String)
            {
                return Bound(value.GetString());
            }
        }
        // edit.patch 的路径在 files[] 里，没有顶层 path。
        if (arguments.TryGetProperty("files", out var files)
            && files.ValueKind == System.Text.Json.JsonValueKind.Array)
        {
            var paths = new List<string>();
            foreach (var file in files.EnumerateArray())
            {
                if (paths.Count >= 3)
                {
                    break;
                }
                if (file.ValueKind == System.Text.Json.JsonValueKind.Object
                    && file.TryGetProperty("path", out var pathValue)
                    && pathValue.ValueKind == System.Text.Json.JsonValueKind.String)
                {
                    paths.Add(pathValue.GetString() ?? string.Empty);
                }
            }
            if (paths.Count > 0)
            {
                return Bound(string.Join(", ", paths));
            }
        }
        if (arguments.TryGetProperty("argv", out var argv)
            && argv.ValueKind == System.Text.Json.JsonValueKind.Array)
        {
            var parts = new List<string>();
            foreach (var item in argv.EnumerateArray())
            {
                if (parts.Count >= 3)
                {
                    break;
                }
                if (item.ValueKind == System.Text.Json.JsonValueKind.String)
                {
                    parts.Add(item.GetString() ?? string.Empty);
                }
            }
            return Bound(string.Join(' ', parts));
        }
        if (arguments.TryGetProperty("command", out var command)
            && command.ValueKind == System.Text.Json.JsonValueKind.String)
        {
            return Bound(command.GetString());
        }
        return string.Empty;

        static string Bound(string? text)
        {
            var trimmed = (text ?? string.Empty).Replace('\n', ' ').Trim();
            return trimmed.Length <= 90 ? trimmed : trimmed[..90] + "…";
        }
    }

    private void CloseToolRow(
        bool ok,
        string detail,
        string modelContent = "",
        string artifactRef = "",
        string editStat = "")
    {
        if (_activeToolRow is null)
        {
            return;
        }
        _activeToolRow.State = ok ? "完成" : "失败";
        _activeToolRow.IsFailed = !ok;
        if (detail.Length > 0)
        {
            _activeToolRow.Detail = detail;
        }
        // 正文/工件/增量都来自 host 的类型化输出，缺失就保持空，不补造。
        if (modelContent.Length > 0)
        {
            _activeToolRow.ModelContent = modelContent;
        }
        if (artifactRef.Length > 0)
        {
            _activeToolRow.ArtifactRef = artifactRef;
        }
        if (editStat.Length > 0)
        {
            _activeToolRow.EditStat = editStat;
        }
        _activeToolRow = null;
        _activeToolGroup?.Refresh();
        TranscriptChanged?.Invoke(this, EventArgs.Empty);
        ScheduleTranscriptSave();
    }


    /// <summary>F13: registered command count — lifecycle drill observation,
    /// not a UI state.</summary>
    internal int RegisteredCommandCount => AsyncCommands.Count;

    /// <summary>Lifecycle drill seam: applies one snapshot exactly like the
    /// live paths do, so row/command stability is observable deterministically.</summary>
    internal void ApplySnapshotForTests(WorkSnapshotResponse snapshot) => ApplySnapshot(snapshot);

    /// <summary>Restore-walkthrough drill observation: connection-loss
    /// observations counted for the current connection era.</summary>
    internal int ReconnectFailuresForTests => _reconnectFailures;

    /// <summary>Lifecycle drill seam: runs the single-flight refresh path so
    /// a drill can hold a stub's answer open across a disconnect.</summary>
    internal Task RefreshOnceForTestsAsync() => RefreshSnapshotCoreAsync(silent: false);

    /// <summary>Pending-approval rows currently held (drill observation).</summary>
    internal IReadOnlyCollection<string> PendingApprovalRequestIdsForTests => _approvalRows.Keys.ToList();

    /// <summary>Integration drill seam: installs a real (or drill) connection
    /// through the same path production connect takes — event pump included —
    /// so the scripted-host chain exercises the live wiring.</summary>
    internal async Task ConnectForTestsAsync(IAgentConnection connection)
    {
        await DisconnectCoreAsync();
        _connection = connection;
        Interlocked.Increment(ref _generation);
        IsConnected = true;
        StartEventPump(connection);
    }

    /// <summary>Restore-walkthrough drill seam: installs a REAL
    /// <see cref="ResumableSession"/> wired exactly like the production
    /// connect path (resync banner, loss counter, event pump), over a
    /// caller-supplied transport factory — so reconnect/resync behavior is
    /// drillable against scripted hosts.</summary>
    internal Task ConnectSessionForTestsAsync(Func<Task<Stream>> connectFactory)
        => ConnectResumableSessionAsync(connectFactory);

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

    /// <summary>Bound drill seam: writes through the same bounded output
    /// path the events and receipts use.</summary>
    internal void AppendOutputForTests(string line) => AppendOutput(line);

    /// <summary>C2 drill seam: writes through the bounded log path.</summary>
    internal void AppendLogForTests(string line) => AppendLog(line);

    /// <summary>R14 drill observation: pending delta chars awaiting the UI,
    /// capped at the source by the output budget.</summary>
    internal int PendingUiDeltaCharsForTests
    {
        get { lock (_handoffGate) { return _pendingUiDelta.Length; } }
    }

    /// <summary>R14 drill observation: whether one bounded UI drain is posted
    /// (single-flight — at most one pending callback exists at a time).</summary>
    internal bool PendingUiDrainPostedForTests
    {
        get { lock (_handoffGate) { return _uiDrainPosted; } }
    }

    private void AppendOutput(string line) => OutputText = AppendBoundedLine(_outputBuilder, line);

    // -----------------------------------------------------------------------
    // C2 (GUI-2): 输出正文与运行日志分离。OutputText is the MODEL's own
    // content (streamed deltas only); LogText is the workbench's operational
    // record (receipts, failures, accounting). A log line is never presented
    // as the task's result, and the result panel is never padded with
    // operational prose.
    // -----------------------------------------------------------------------

    /// <summary>C2: bounded operational log (receipts/failures/accounting),
    /// same retention bounds as the output panel.</summary>
    private readonly StringBuilder _logBuilder = new();
    private string _logText = string.Empty;

    public string LogText { get => _logText; private set => Set(ref _logText, value); }

    private void AppendLog(string line)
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
            if (Set(ref _logErrorsOnly, value))
            {
                RebuildVisibleLog();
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

    /// <summary>
    /// F05: the transport the production connect actually builds. The
    /// <see cref="TransportKind.RealHost"/> default is PLATFORM-AWARE — it
    /// asks the SDK for the local transport of THIS OS (named pipe on
    /// Windows, workspace-scoped UDS on Unix) instead of falling through to
    /// the Windows pipe and throwing <c>PlatformNotSupportedException</c> on
    /// Linux. The two explicit kinds keep the user's typed endpoint verbatim,
    /// and the pipe kind still fails closed off Windows (it never pretends
    /// the custom endpoint is a socket).
    /// </summary>
    internal IAgentTransport BuildTransport() => BuildTransport(
        (TransportKind)TransportIndex, Endpoint, OperatingSystem.IsWindows());

    /// <summary>
    /// F05: the platform-aware decision, factored from OS detection so the
    /// non-Windows branch is testable on any host — the defect this pins
    /// (RealHost → Windows pipe) only misbehaves off Windows, so the drill
    /// must be able to drive that branch regardless of where the tests run.
    /// </summary>
    internal static IAgentTransport BuildTransport(
        TransportKind kind, string endpoint, bool isWindows) => kind switch
    {
        TransportKind.WindowsNamedPipe => new NamedPipeTransport(endpoint),
        TransportKind.UnixSocket => new UnixDomainSocketTransport(endpoint),
        // RealHost (default): honor the configured endpoint so a per-workspace
        // host on its derived pipe is reachable; the default endpoint is what
        // Endpoint starts as, so the external-host path is unchanged.
        _ => isWindows
            ? new NamedPipeTransport(endpoint)
            : new UnixDomainSocketTransport(endpoint),
    };

    private async Task ConnectAsync()
    {
        await DisconnectCoreAsync();
        // 上一代断连时写入的取消态文案不属于这一代：连接建立时清掉，
        // 否则状态行会一直挂着「已断开」而顶栏显示「已连接」。
        SetCancelPhase(CancelRequestPhase.Idle, "尚未发出取消请求。");
        IsEventStreamEnded = false;
        _streamEndRebuilds = 0;
        if ((TransportKind)TransportIndex == TransportKind.LayoutPreview)
        {
            // Explicit, clearly-labeled layout preview: drives bindings only,
            // never pretends to execute work.
            var fixture = new FixtureAgentConnection();
            _connection = fixture;
            IsConnected = true;
            SetConnectionLabel("已连接（布局预览，非执行器）");
            BannerText = "布局预览：仅驱动界面布局，不是执行器，不代表任何真实任务状态。默认通道是真实宿主。";
            StartEventPump(fixture);
            ApplySnapshot(await fixture.SnapshotAsync());
            return;
        }
        await ConnectResumableSessionAsync(() => BuildTransport().ConnectAsync(_lifetime.Token));
    }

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
            BannerText = "已从快照重建（重连）。挂起的审批以服务器快照为准，不会自动通过。";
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
            BannerText = _reconnectFailures == 1
                ? "连接丢失。挂起的审批不会自动通过；正在重连并从快照重建。"
                : $"连接丢失：已观测到 {_reconnectFailures} 次连接失败（最近：{BoundBannerDetail(failure.Message)}）。"
                    + "宿主可能已停止；宿主恢复后将自动从快照重建。挂起的审批不会自动通过。";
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

    /// <summary>One bounded fact inside the banner: failures' own messages
    /// are untrusted length-wise, so only a prefix is shown.</summary>
    private static string BoundBannerDetail(string message)
    {
        message = message.ReplaceLineEndings(" ");
        return message.Length <= 160 ? message : message[..160] + "…";
    }

    /// <summary>N4: one background consumer reads the typed event stream of
    /// the connected session and merges its work onto the UI thread. The
    /// client's bounded queue already protects approval/terminal facts; the
    /// pump only renders and refreshes, it never drops facts.</summary>
    /// <summary>事件泵是否在跑（1=在跑）。重连/重建时用它判断要不要续泵。</summary>
    private int _pumpRunning;

    private void StartEventPump(IAgentConnection connection)
    {
        _deltaCoalescer?.Dispose();
        // R14: the coalescer's flush feeds the SINGLE bounded UI drain (below)
        // instead of a fresh Post per flush, so a stalled UI cannot build an
        // unbounded callback backlog over time.
        _deltaCoalescer = new DeltaCoalescer(
            EnqueueDeltaForUi,
            flushCharBudget: 256);
        _eventPump = Task.Run(async () =>
        {
            try
            {
                await PumpEventsAsync(connection, _lifetime.Token).ConfigureAwait(false);
            }
            finally
            {
                Interlocked.Exchange(ref _pumpRunning, 0);
            }
        });
    }

    private async Task PumpEventsAsync(IAgentConnection connection, CancellationToken token)
    {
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
                            RelayToUi(connection, notification);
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

    /// <summary>
    /// R14: the BOUNDED handoff from the event pump to the UI thread. A
    /// notification never posts one callback of its own: deltas accumulate in
    /// the coalescer and every other event lands in a small pending batch, and
    /// at most ONE drain callback is posted to the dispatcher at a time. A
    /// stalled UI therefore holds a bounded backlog (one callback + a text
    /// buffer capped by the output budget at the source) — never one callback
    /// per arrival. Durable events schedule the already single-flight
    /// coalesced snapshot refresh HERE, so a render dropped under backpressure
    /// never loses state: recovery is the snapshot, not a status line.
    /// </summary>
    /// <summary>自检探针：事件泵实际取出的通知数。</summary>
    internal int SelfCheckPumpConsumed;

    /// <summary>自检探针：到达 RelayToUi 的通知数。</summary>
    internal int SelfCheckRelayed;

    /// <summary>自检探针：真正进到分派方法的通知数。</summary>
    internal int SelfCheckHandled;

    private void RelayToUi(IAgentConnection connection, WorkEventNotification notification)
    {
        Interlocked.Increment(ref SelfCheckRelayed);
        if (!notification.IsLiveOnlyProgress)
        {
            // State is recovered by the snapshot, decoupled from the render.
            ScheduleSnapshotRefresh();
        }
        if (notification.EventType == "model_delta")
        {
            if (TryEventString(notification.Envelope.Event, "delta", out var delta) && delta.Length > 0)
            {
                _deltaCoalescer?.Append(delta);
            }
            return;
        }
        var shedCostFact = false;
        lock (_handoffGate)
        {
            if (_pendingUiEvents.Count >= MaxPendingUiItems)
            {
                // COST-9 (R3-14): a shed render row's COST FACTS are
                // accumulated before the row leaves the bounded queue — the
                // totals stay exact even though the log rendering is lossy.
                // Rendering is a read-only projection of these accumulators,
                // never their authority.
                var shed = _pendingUiEvents[0].Item;
                _pendingUiEvents.RemoveAt(0);
                _costRenderRowsShed++;
                AccumulateCostFactFromShedRow(shed);
                shedCostFact = true;
            }
            _pendingUiEvents.Add((connection, notification));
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
            _ui.Post(() => CostSummaryText = BuildCostSummaryText());
        }
    }

    /// <summary>R14: the coalescer's flush feeds the SAME single-flight drain
    /// instead of a fresh per-flush Post, and the pending delta text is capped
    /// at the source by the output budget — a paused UI accumulates at most
    /// <see cref="MaxPendingDeltaChars"/> of text (drop-oldest) behind one
    /// pending callback.</summary>
    private void EnqueueDeltaForUi(string text)
    {
        if (text.Length == 0)
        {
            return;
        }
        lock (_handoffGate)
        {
            // F07: stamp the buffer with the connection that produced it, so
            // a drain that runs after a disconnect/rebuild cannot flush a
            // retired era's prose into the new session's panel.
            _deltaEraConnection = _connection;
            _pendingUiDelta.Append(text);
            if (_pendingUiDelta.Length > MaxPendingDeltaChars)
            {
                // Source cap: keep the newest text in budget (progress is
                // newest-wins by contract); the oldest delta is shed here,
                // before it ever queued for the UI.
                _pendingUiDelta.Remove(0, _pendingUiDelta.Length - MaxPendingDeltaChars);
            }
            if (!_uiDrainPosted)
            {
                _uiDrainPosted = true;
                _ui.Post(DrainPendingUiEvents);
            }
        }
    }

    /// <summary>
    /// R14: the single UI-side drain. Runs on the UI thread in stream order;
    /// flushes pending delta text through the existing bounded
    /// <see cref="AppendOutput"/> and renders each pending event, then
    /// re-posts only if new work arrived while draining (otherwise it clears
    /// the posted flag). At most one such callback exists at a time.
    /// </summary>
    private void DrainPendingUiEvents()
    {
        string deltaText;
        List<(IAgentConnection Connection, WorkEventNotification Item)> batch;
        lock (_handoffGate)
        {
            deltaText = _pendingUiDelta.ToString();
            _pendingUiDelta = new StringBuilder();
            batch = _pendingUiEvents;
            _pendingUiEvents = new List<(IAgentConnection Connection, WorkEventNotification Item)>();
        }
        // F07: the pending buffered work is ERA-SCOPED. DisconnectCoreAsync
        // clears both buffers, so anything captured here belongs to a live
        // handoff; the per-event loop re-checks the connection instance anyway,
        // and each delta already carries its own connection stamp when queued
        // (see EnqueueDeltaForUi), so a retired era's prose can never paint the
        // new session's output panel.
        try
        {
            if (deltaText.Length > 0 && _deltaEraConnection is { } deltaEra
                && ReferenceEquals(_connection, deltaEra))
            {
                AppendOutput(deltaText);
                AppendAssistantDelta(deltaText);
            }
            foreach (var (connection, notification) in batch)
            {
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
            case "model_delta":
                if (TryEventString(envelope.Event, "delta", out var delta) && delta.Length > 0)
                {
                    _deltaCoalescer?.Append(delta);
                }
                break;
            case "assistant_message":
                _deltaCoalescer?.Flush();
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
                OpenToolRow(startedName, DescribeToolTarget(callArgs));
                if (_activeToolRow is { } startedRow)
                {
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
                if (_activeToolRow is { } closingRow)
                {
                    closingRow.DurationText = DescribeDuration(closingRow, envelope.TimestampMs);
                }
                // 正文/工件/增量都来自 host 的类型化输出：展开就能看到「模型当时看到的东西」。
                var finishedImageRow = _activeToolRow;
                CloseToolRow(
                    reported ? ok : true,
                    summary.Length > 1200 ? summary[..1200] : summary,
                    modelContent.Length > 8192 ? modelContent[..8192] : modelContent,
                    artifactRef,
                    editStat);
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
            new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#8FD6A3"));

        public static readonly Avalonia.Media.IBrush RemovedLine =
            new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#E8A0A0"));

        public static readonly Avalonia.Media.IBrush UnchangedLine =
            new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#9AA0A8"));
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

    /// <summary>
    /// 运行中的工具行每秒刷新一次耗时。只用本机时钟，且只影响显示；
    /// 真正的耗时在 tool_finished 时用宿主时间戳覆盖。
    /// </summary>
    public void TickRunningToolDuration()
    {
        if (_activeToolRow is not { } row || row.StartedLocalUtc == default)
        {
            return;
        }
        var elapsedMs = (DateTime.UtcNow - row.StartedLocalUtc).TotalMilliseconds;
        row.DurationText = elapsedMs < 1000
            ? $"{elapsedMs:0}ms"
            : elapsedMs < 60_000
                ? $"{elapsedMs / 1000:0.0}s"
                : $"{elapsedMs / 60_000:0.0}m";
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

    /// <summary>
    /// 把补丁参数展开成逐行视图。只用 hunk 的 old/new，不读文件、不做文本比对：
    /// 显示的就是模型这次提交的改动。
    /// </summary>
    private static void FillDiffLines(ToolCallRow row, System.Text.Json.JsonElement arguments)
    {
        if (arguments.ValueKind != System.Text.Json.JsonValueKind.Object)
        {
            return;
        }
        var lines = row.DiffLines as List<DiffLine>;
        if (lines is null)
        {
            return;
        }
        lines.Clear();

        void Push(string? text, DiffLineKind kind)
        {
            if (lines.Count >= MaxDiffLinesShown || string.IsNullOrEmpty(text))
            {
                return;
            }
            foreach (var line in text.TrimEnd('\n', '\r').Split('\n'))
            {
                if (lines.Count >= MaxDiffLinesShown)
                {
                    return;
                }
                var trimmed = line.TrimEnd('\r');
                lines.Add(new DiffLine
                {
                    Text = trimmed.Length > 240 ? trimmed[..240] + "…" : trimmed,
                    Kind = kind,
                });
            }
        }

        // edit.patch: files[].hunks[]{old,new}
        if (arguments.TryGetProperty("files", out var files)
            && files.ValueKind == System.Text.Json.JsonValueKind.Array)
        {
            foreach (var file in files.EnumerateArray())
            {
                if (file.ValueKind != System.Text.Json.JsonValueKind.Object)
                {
                    continue;
                }
                if (!file.TryGetProperty("hunks", out var hunks)
                    || hunks.ValueKind != System.Text.Json.JsonValueKind.Array)
                {
                    continue;
                }
                foreach (var hunk in hunks.EnumerateArray())
                {
                    if (hunk.ValueKind != System.Text.Json.JsonValueKind.Object)
                    {
                        continue;
                    }
                    if (hunk.TryGetProperty("old", out var oldValue)
                        && oldValue.ValueKind == System.Text.Json.JsonValueKind.String)
                    {
                        Push(oldValue.GetString(), DiffLineKind.Removed);
                    }
                    if (hunk.TryGetProperty("new", out var newValue)
                        && newValue.ValueKind == System.Text.Json.JsonValueKind.String)
                    {
                        Push(newValue.GetString(), DiffLineKind.Added);
                    }
                }
            }
        }
        else
        {
            // append/replace/write：old 是删除，text/content/new 是新增
            if (arguments.TryGetProperty("old", out var oldOnly))
            {
                Push(oldOnly.GetString(), DiffLineKind.Removed);
            }
            foreach (var key in new[] { "new", "text", "content" })
            {
                if (arguments.TryGetProperty(key, out var added)
                    && added.ValueKind == System.Text.Json.JsonValueKind.String)
                {
                    Push(added.GetString(), DiffLineKind.Added);
                }
            }
        }

        row.LineAdded = lines.Count(line => line.Kind == DiffLineKind.Added);
        row.LineRemoved = lines.Count(line => line.Kind == DiffLineKind.Removed);
        if (row.LineAdded > 0 || row.LineRemoved > 0)
        {
            row.LineStat = $"+{row.LineAdded} -{row.LineRemoved}";
        }
        row.NotifyDiffFilled();
    }

    /// <summary>
    /// 从模型提交的补丁参数里数增删行。这是补丁本身的真实行数，
    /// 不是本机重新读文件做的 diff，也不做任何推断。
    /// </summary>
    private static (int Added, int Removed) CountPatchLines(System.Text.Json.JsonElement arguments)
    {
        if (arguments.ValueKind != System.Text.Json.JsonValueKind.Object)
        {
            return (0, 0);
        }
        var added = 0;
        var removed = 0;

        // edit.patch: files[].hunks[]{old,new}
        if (arguments.TryGetProperty("files", out var files)
            && files.ValueKind == System.Text.Json.JsonValueKind.Array)
        {
            foreach (var file in files.EnumerateArray())
            {
                if (file.ValueKind != System.Text.Json.JsonValueKind.Object)
                {
                    continue;
                }
                if (!file.TryGetProperty("hunks", out var hunks)
                    || hunks.ValueKind != System.Text.Json.JsonValueKind.Array)
                {
                    continue;
                }
                foreach (var hunk in hunks.EnumerateArray())
                {
                    if (hunk.ValueKind != System.Text.Json.JsonValueKind.Object)
                    {
                        continue;
                    }
                    added += CountLines(hunk, "new");
                    removed += CountLines(hunk, "old");
                }
            }
            return (added, removed);
        }

        // edit.append: {text} / edit.replace: {old,new} / fs.write: {content}
        added += CountLines(arguments, "text") + CountLines(arguments, "content") + CountLines(arguments, "new");
        removed += CountLines(arguments, "old");
        return (added, removed);
    }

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

    /// <summary>
    /// 从 host 的 metadata 里取出编辑增量。契约给的是字节与 hunk 数，就照这些显示，
    /// 绝不换算成「+N 行」——那是编造。
    /// </summary>
    private static string DescribeEditStat(string toolName, System.Text.Json.JsonElement metadata)
    {
        if (metadata.ValueKind != System.Text.Json.JsonValueKind.Object)
        {
            return string.Empty;
        }
        // edit.patch：files[] 里每项有 bytes_before/bytes_after/hunks
        if (metadata.TryGetProperty("files", out var files)
            && files.ValueKind == System.Text.Json.JsonValueKind.Array
            && files.GetArrayLength() > 0)
        {
            var parts = new List<string>();
            foreach (var file in files.EnumerateArray())
            {
                if (file.ValueKind != System.Text.Json.JsonValueKind.Object)
                {
                    continue;
                }
                var path = file.TryGetProperty("path", out var pathElement) && pathElement.ValueKind == System.Text.Json.JsonValueKind.String
                    ? pathElement.GetString() ?? "?"
                    : "?";
                var before = ReadEventLong(file, "bytes_before");
                var after = ReadEventLong(file, "bytes_after");
                var hunks = ReadEventLong(file, "hunks");
                var delta = after - before;
                parts.Add($"{path} {(delta >= 0 ? "+" : "")}{delta}B · {hunks} hunk");
            }
            return string.Join(" · ", parts);
        }
        // edit.append：appended_bytes
        if (metadata.TryGetProperty("appended_bytes", out _))
        {
            return $"+{ReadEventLong(metadata, "appended_bytes")}B（追加）· 总计 {ReadEventLong(metadata, "total_bytes")}B";
        }
        // fs.read：读取窗口（行范围 + 字节），不能说成写入
        if (toolName.Contains("read", StringComparison.OrdinalIgnoreCase))
        {
            var start = ReadEventLong(metadata, "start_line");
            var end = ReadEventLong(metadata, "end_line");
            var lines = ReadEventLong(metadata, "line_count");
            var bytes = ReadEventLong(metadata, "bytes");
            var range = start > 0 || end > 0 ? $"第 {start}-{end} 行 / 共 {lines} 行" : $"共 {lines} 行";
            return $"{range} · {bytes}B";
        }
        if (toolName.Contains("list", StringComparison.OrdinalIgnoreCase))
        {
            return $"{ReadEventLong(metadata, "entry_count")} 项";
        }
        // fs.write：整篇写入
        if (metadata.TryGetProperty("bytes", out _) && metadata.TryGetProperty("path", out _))
        {
            return $"写入 {ReadEventLong(metadata, "bytes")}B · {ReadEventLong(metadata, "line_count")} 行";
        }
        return string.Empty;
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
        var laneNote = usage.Role == "maintenance" ? "维护压缩调用" : "主调用";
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

    /// <summary>COST-9 (R3-14): the fixed-size cost accumulators are the
    /// authority; the log rows are a lossy projection. Both the live render
    /// path and the shed-row path feed the SAME accumulators exactly once.
    /// </summary>
    private void AccumulateModelUsage(RuntimeEventEnvelope.ModelUsageFact usage)
    {
        switch (usage.UsageIdentity)
        {
            case "observed" when usage.Role == "maintenance":
                _costMaintenanceRounds++;
                _costMaintenanceInput += usage.InputTokens;
                _costMaintenanceOutput += usage.OutputTokens;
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
        _costCompactions = 0;
        _costCompactionInput = 0;
        _costCompactionOutput = 0;
        _costRenderRowsShed = 0;
        CostSummaryText = "成本账目：暂无模型调用。";
    }

    /// <summary>Coalesced, event-driven snapshot refresh: many arriving
    /// events collapse into at most one queued refresh, and any event that
    /// lands during a refresh schedules exactly one catch-up.</summary>
    private void ScheduleSnapshotRefresh()
    {
        if (Interlocked.CompareExchange(ref _refreshQueued, 1, 0) != 0)
        {
            return;
        }
        _ui.Post(() => _ = RunQueuedRefreshAsync());
    }

    private async Task RunQueuedRefreshAsync()
    {
        if (Volatile.Read(ref _refreshQueued) != 0)
        {
            await RefreshSnapshotCoreAsync(silent: true);
        }
    }

    private Task RefreshSnapshotNowAsync()
    {
        if (_connection is null)
        {
            return Task.CompletedTask;
        }
        return RefreshSnapshotCoreAsync(silent: false);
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
        if (!_composingNewConversation && _replayOnlyTaskId is null)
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
            BannerText = "事件流出现缺口（resync_required）：显示状态已由本快照整体重建。";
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

    private void ClearOutstandingSubmit()
    {
        _outstandingSubmitId = null;
        _outstandingSubmitGoal = null;
        _outstandingSubmitAwaitingReceipt = false;
        // 受理后清空输入框：否则下一次输入会接在旧文本后面。
        GoalInput = string.Empty;
        _outstandingSubmitResolutionReported = false;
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

    private async Task SubmitAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        var goal = GoalInput.Trim();
        if (goal.Length == 0)
        {
            return;
        }
        if (TurnRunning)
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
        ClearOutstandingSubmit();        AppendLog($"已受理：task {receipt.TaskId}（{receipt.Disposition}）。受理 ≠ 完成，完成以快照与事件为准。");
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
            AppendUserRow(goal);
        }
        GoalInput = string.Empty;
        await RefreshSnapshotCoreAsync(silent: true);
    }

    /// <summary>GUI-3: continue re-drives the run's ACTIVE task — the wire
    /// carries no task binding — so the receipt is compared with the
    /// operator's selection and any difference is stated plainly. Nothing
    /// here starts another task or switches the selection behind the
    /// operator's back.</summary>
    /// <summary>
    /// 把一句话插进正在运行的回合。契约的 steer 有一个「纠偏槽」：
    /// Applied=已由新回合承接，Queued=进入当前回合的槽位待执行，Rejected=没被采纳。
    /// 三种都如实显示，不把「已提交」说成「已生效」。
    /// </summary>
    private async Task SteerAsync(IAgentConnection connection, string instruction)
    {
        var era = CaptureRequestEra();
        WorkSteerResponse receipt;
        try
        {
            receipt = await connection.SteerAsync(instruction, _focusTaskId, _lifetime.Token);
        }
        catch (Exception failure)
        {
            if (IsRequestCurrent(era, connection) && !_lifetime.IsCancellationRequested)
            {
                AppendLog($"插入指令失败：{failure.Message}");
                AppendNotice($"指令没有送达：{failure.Message}", NoticeKind.Failed);
            }
            return;
        }
        if (!IsRequestCurrent(era, connection))
        {
            return;
        }
        switch (receipt.Disposition)
        {
            case WorkSteerDisposition.Applied:
            case WorkSteerDisposition.Queued:
                AppendUserRow(instruction);
                GoalInput = string.Empty;
                // 状态提示交给 user_message_accepted 的 lifecycle 事件驱动：
                // 回执这里再写一条就会和事件行重复，且回执不携带后续状态。
                AppendLog($"steer {receipt.Disposition} task={receipt.TaskId}");
                break;
            default:
                AppendNotice(
                    $"指令未被采纳：{DescribeSteerRejection(receipt.Rejection)}。内容是空的，没有产生任何效果。",
                    NoticeKind.Failed);
                break;
        }
    }

    private static string DescribeSteerRejection(WorkSteerRejection? rejection) => rejection switch
    {
        WorkSteerRejection.ExpectedTaskMismatch => "指定的任务不是当前任务",
        WorkSteerRejection.NoActiveTask => "当前没有活动任务（steer 不创建任务，请用发送新建）",
        WorkSteerRejection.QueueFull => "本轮纠偏槽已被占用（等这一槽被执行后再插）",
        _ => "宿主未说明原因",
    };

    private async Task ContinueAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        var selectedTaskId = SelectedTask?.TaskId;
        WorkContinueResponse receipt;
        try
        {
            // The GUI continues the ACTIVE task (F5's expectation field is for a
            // caller that means "only this task"); the panel already states that
            // continue follows the active task rather than the selection.
            receipt = await connection.ContinueAsync(cancellationToken: _lifetime.Token);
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
        var line = $"已继续活动任务 {receipt.TaskId}（沿用该任务当前指令；受理 ≠ 完成，以快照与事件为准）。";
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
            TaskDetailText = "任务详情：未连接（unavailable）。";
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

    /// <summary>
    /// 自检用：直接设置工件续页游标。工件正文只能靠宿主返回才有，
    /// 自检不连宿主，但「有没有下一页」这类判断逻辑仍然值得守。
    /// </summary>
    internal void SetArtifactCursorForSelfCheck(ulong? nextOffset) => ArtifactNextOffset = nextOffset;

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

    /// <summary>
    /// 事件流被干净关闭后重建会话。通道是一次性的，救不回来，只能新建；
    /// 重建成功后新事件才会继续到达。
    /// </summary>
    private async Task RebuildAfterStreamEndAsync()
    {
        try
        {
            await Task.Delay(500, _lifetime.Token);
        }
        catch (OperationCanceledException)
        {
            return;
        }
        if (_lifetime.IsCancellationRequested)
        {
            return;
        }
        if (ConnectCommand.CanExecute(null))
        {
            ConnectCommand.Execute(null);
        }
    }

    private void FlushTurnChanges()
    {
        if (_turnStartedAt is not { } turnStartedAt)
        {
            return;
        }
        _turnStartedAt = null;
        _ = AppendTurnChangesAsync(turnStartedAt);
    }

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
            ChangesStatusText = "变更日志：未连接（unavailable）。";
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
            ArtifactText = "工件：未连接（unavailable）。";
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
            ArtifactText = "工件：未连接（unavailable）。";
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
        Raise(nameof(ArtifactNextText));
        AsyncCommands.RaiseCanExecute();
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

    /// <summary>C3: refreshes the read-only context summary over the B3
    /// <c>work.context</c> read (bounded).</summary>
    private async Task RefreshContextAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            ContextStatusText = "只读 Context：未连接（unavailable）。";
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
    /// F13-era guard: true only while the captured generation is still the
    /// live one AND the connection that served the read is still
    /// installed — a read from a replaced or disconnected era is dropped.
    /// </summary>
    private bool IsCurrentEra(int generation, IAgentConnection connection) =>
        generation == Volatile.Read(ref _generation) && ReferenceEquals(_connection, connection);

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

    /// <summary>F07: capture the fencing token for a read-only request issued
    /// right now. <paramref name="selection"/> is the ordinal a
    /// selection-bound read was issued for, or 0 for an unbound read.</summary>
    private RequestEra CaptureRequestEra(long selection = 0) =>
        new(selection);

    /// <summary>F07: whether a captured request's panel update may still be
    /// applied. Evaluated on every visible state write of a read path —
    /// success, catch and finally alike.</summary>
    private bool IsRequestCurrent(RequestEra era, IAgentConnection connection) =>
        IsCurrentEra(Volatile.Read(ref _generation), connection)
        && (era.Selection == 0 || era.Selection == Volatile.Read(ref _selectionSequence));

    /// <summary>F07: the current selection ordinal (drill observation).</summary>
    internal long SelectionSequenceForTests => Volatile.Read(ref _selectionSequence);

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

    public async Task DisconnectAsync() => await DisconnectCoreAsync();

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
        TaskDetailText = "任务详情：未连接（unavailable）。";
        ClearTaskDetail();
        Changes.ReplaceWith([]);
        ChangeGroups.ReplaceWith([]);
        ChangesStatusText = "变更日志：未连接（unavailable）。";
        ArtifactText = "工件：未连接（unavailable）。";
        // C2: the paging session belongs to the retired era — window, cursor
        // and identity all reset, so nothing leaks into the next connection.
        _artifactWindow.Clear();
        _artifactSessionReference = null;
        _artifactNextOffset = null;
        ArtifactNextOffset = null;
        ContextItems.ReplaceWith([]);
        ContextStatusText = "只读 Context：未连接（unavailable）。";
        AsyncCommands.RaiseCanExecute();
    }

    /// <summary>Window close: cancels the lifetime (stopping the event pump
    /// and the fallback timer), releases the connection, and clears every
    /// pending wait. Idempotent.</summary>
    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0)
        {
            return;
        }
        await _lifetime.CancelAsync().ConfigureAwait(false);
        FlushTranscriptSave();
        _fallbackTimer.Dispose();
        await DisconnectCoreAsync().ConfigureAwait(false);
        if (_eventPump is { } pump)
        {
            try
            {
                await pump.WaitAsync(TimeSpan.FromSeconds(2)).ConfigureAwait(false);
            }
            catch
            {
                // The pump ends with the cancelled lifetime or the completed
                // event stream; its exit is bounded, not load-bearing here.
            }
        }
        _lifetime.Dispose();
    }

    /// <summary>Owns the fallback timer handle so disposal stays total even
    /// when no dispatcher was available.</summary>
    private sealed class DispatcherTimerHolder(IDisposable handle) : IDisposable
    {
        public void Dispose() => handle.Dispose();
    }
}

/// <summary>一条本机日志。等级只影响配色与过滤，不改变文本。</summary>
public sealed class LogLine
{
    public required string Text { get; init; }

    public LogLevel Level => Classify(Text);

    public static LogLevel Classify(string text)
    {
        if (text.Contains("失败", StringComparison.Ordinal)
            || text.Contains("错误", StringComparison.Ordinal)
            || text.Contains("结束：", StringComparison.Ordinal)
            || text.Contains("error", StringComparison.OrdinalIgnoreCase)
            || text.Contains("failed", StringComparison.OrdinalIgnoreCase))
        {
            return LogLevel.Error;
        }
        if (text.Contains("警告", StringComparison.Ordinal)
            || text.Contains("降级", StringComparison.Ordinal)
            || text.Contains("丢失", StringComparison.Ordinal)
            || text.Contains("warn", StringComparison.OrdinalIgnoreCase))
        {
            return LogLevel.Warn;
        }
        return LogLevel.Info;
    }

    public Avalonia.Media.IBrush Foreground => Level switch
    {
        LogLevel.Error => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#E8A0A0")),
        LogLevel.Warn => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#C9A85E")),
        _ => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#9AA0A8")),
    };
}

public enum LogLevel
{
    Info,
    Warn,
    Error,
}