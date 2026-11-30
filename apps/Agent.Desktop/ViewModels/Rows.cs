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
    public IBrush StatusBrush { get; init; } = StatusPalette.MutedSoft;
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
    /// <summary>主题切换后刷新本类笔刷。</summary>
    internal void RefreshThemeBrushes()
        => PropertyChanged?.Invoke(this, new System.ComponentModel.PropertyChangedEventArgs(nameof(DeltaBrush)));

    public string Path { get; init; } = string.Empty;

    public IReadOnlyList<ChangeRowViewModel> Items { get; init; } = [];

    /// <summary>组内累计字节增减；为 0 时不显示。</summary>
    public long TotalDeltaBytes { get; init; }

    public string DeltaText => TotalDeltaBytes == 0 ? string.Empty : $"{(TotalDeltaBytes > 0 ? "+" : "")}{TotalDeltaBytes}B";

    public bool HasDelta => TotalDeltaBytes != 0;

    public string CountText => $"{Items.Count} 次";

    public Avalonia.Media.IBrush DeltaBrush => TotalDeltaBytes > 0
        ? StatusPalette.SuccessBright
        : StatusPalette.DangerSoft;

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
/// <summary>工件正文的一行：行号 + 文本（设计稿 C3）。</summary>
public sealed record ArtifactLineViewModel(int Number, string Text)
{
    public string NumberText => Number.ToString(System.Globalization.CultureInfo.InvariantCulture);
}

public sealed record DiffLineViewModel(
    string Text,
    string Sign,
    string OldNumber,
    string NewNumber,
    Avalonia.Media.IBrush Brush)
{
    public string NumberText => OldNumber.Length == 0 ? "      " + NewNumber : OldNumber;

    /// <summary>双行号：老行号与行号分开显示（设计稿 C2）。</summary>
    public string OldGutter => OldNumber;

    public string NewGutter => NewNumber;

    /// <summary>增行绿底、删行红底、上下文透明；底色比文字色更淡。</summary>
    public Avalonia.Media.IBrush BackgroundBrush => Sign switch
    {
        "+" => StatusPalette.DiffAddedSurface,
        "-" => StatusPalette.DiffRemovedSurface,
        _ => Avalonia.Media.Brushes.Transparent,
    };
}

public sealed class ChangeRowViewModel : ObservableObject
{
    internal void RefreshThemeBrushes() => Raise(nameof(DeltaBrush));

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
        var text when text.StartsWith('+') => StatusPalette.SuccessBright,
        var text when text.StartsWith('-') => StatusPalette.DangerSoft,
        _ => StatusPalette.Muted,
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
public sealed class ContextItemRowViewModel : ObservableObject
{
    /// <summary>主题切换后刷新本类笔刷（StatusPalette 依赖当前主题）。</summary>
    internal void RefreshThemeBrushes() => Raise(nameof(FreshnessBrush));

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
            ? StatusPalette.Info
            : StatusPalette.MutedDim;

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

    public string CallName
    {
        get => _callName;
        private set
        {
            if (Set(ref _callName, value))
            {
                Raise(nameof(Title));
                Raise(nameof(ToolLine));
            }
        }
    }

    /// <summary>自检用：只设置工具名以验证标题分派。</summary>
    internal static ApprovalItemViewModel ForTitleTest(string callName)
    {
        var noop = new RelayCommand(() => Task.CompletedTask);
        return new ApprovalItemViewModel("test-request", noop, noop) { CallNameForTests = callName };
    }

    internal string CallNameForTests { init => CallName = value; }

    public string RiskLine { get => _riskLine; private set => Set(ref _riskLine, value); }

    public string TargetLine { get => _targetLine; private set => Set(ref _targetLine, value); }

    /// <summary>审计用的原始风险/目标文本（不带展示前缀）。</summary>
    public string RiskText { get; private set; } = string.Empty;

    public string TargetText { get; private set; } = string.Empty;

    /// <summary>
    /// 审批卡标题用「允许…？」的句式（设计稿 B6），按工具类别分派。
    /// 类别只从工具名判断，不推断风险等级——风险另有宿主标注。
    /// </summary>
    public string Title => CallName.ToLowerInvariant() switch
    {
        var name when name.Contains("edit") || name.Contains("write") || name.Contains("patch")
            => "允许修改文件？",
        var name when name.Contains("shell") || name.Contains("exec") || name.Contains("run") || name.Contains("bash")
            => "允许执行命令？",
        var name when name.Contains("read") || name.Contains("list") || name.Contains("glob") || name.Contains("grep")
            => "允许读取文件？",
        var name when name.Contains("web") || name.Contains("fetch") || name.Contains("search")
            => "允许联网获取？",
        _ => "允许这次操作？",
    };

    /// <summary>工具名单独一行，标题只放问句。</summary>
    public string ToolLine => $"工具 {CallName}";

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
            : "目标：未报告（审批请求未携带路径/命令事实）";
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
        ? StatusPalette.Warning
        : StatusPalette.Success;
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

    /// <summary>
    /// 构造时订阅集合变化：`HasConversations` / `IsEmpty` 都绑在界面上，
    /// 往已有节点里加会话时必须通知，否则空态或列表可见性会停在旧值。
    /// （本项目已因同类"缺通知"踩过三次。）
    /// </summary>
    public ProjectNode()
    {
        Conversations.CollectionChanged += (_, _) =>
        {
            Raise(nameof(HasConversations));
            Raise(nameof(IsEmpty));
        };
    }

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

/// <summary>
/// 一条压缩事实（对应后端 <c>ContextCompaction</c>）。
/// 身份三态不能混算：observed 是实测（0 是事实）、estimated 是运行时估算、
/// unknown 是调用失败（成本不可知，绝不当 0）。
/// </summary>
public sealed class CompactionRowViewModel : ObservableObject
{
    public CompactionRowViewModel(
        string reason,
        ulong sourceItems,
        ulong inputTokens,
        ulong outputTokens,
        string usageIdentity,
        ulong? cachedInputTokens,
        ulong? cacheWriteInputTokens,
        ulong? cacheMissInputTokens,
        uint attempts,
        uint retries)
    {
        ReasonText = reason switch
        {
            "episode_rotation" => "episode 轮换",
            "task_completed" => "任务完成",
            "rolling_fold" => "滚动折叠",
            _ => reason,
        };
        SummaryText = sourceItems > 0
            ? $"{sourceItems} 项 → 1 条摘要 · {inputTokens} → {outputTokens} token"
            : $"{inputTokens} → {outputTokens} token";
        IdentityText = usageIdentity switch
        {
            "observed" => "实测",
            "estimated" => "估算",
            "unknown" => "未知",
            _ => "未报告",
        };
        IdentityBrush = usageIdentity switch
        {
            "observed" => StatusPalette.Success,
            "estimated" => StatusPalette.Warning,
            "unknown" => StatusPalette.Danger,
            _ => StatusPalette.Muted,
        };
        // 未报告（None）与 0 是两件事：None 显示「未报告」，Some(0) 显示 0。
        CachedText = cachedInputTokens is { } cached ? $"缓存读 {cached}" : "缓存读 未报告";
        DetailText = $"attempts {attempts} · retries {retries}"
            + (cacheWriteInputTokens is { } write ? $" · cache write {write}" : string.Empty)
            + (cacheMissInputTokens is { } miss ? $" · cache miss {miss}" : string.Empty);
        IsUnknown = usageIdentity == "unknown";
        InputTokens = inputTokens;
        OutputTokens = outputTokens;
        // 到达时刻用本机时钟：不是宿主时间戳，UI 上如实标注。
        ArrivedAt = DateTime.Now.ToString("HH:mm:ss");
    }

    public string ReasonText { get; }
    public string SummaryText { get; }
    /// <summary>原始 token 数（合计用，不解析展示文案）。</summary>
    public ulong InputTokens { get; }
    public ulong OutputTokens { get; }
    public string IdentityText { get; }
    public IBrush IdentityBrush { get; }
    public string CachedText { get; }
    public string DetailText { get; }
    public bool IsUnknown { get; }
    /// <summary>到达时刻（本机时钟，不是宿主时间戳）。</summary>
    public string ArrivedAt { get; }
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
