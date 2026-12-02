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
    private DeltaCoalescer? _deltaCoalescer;

    private sealed record UiEvent(IAgentConnection Connection, WorkEventNotification Item, string Before);
    private sealed record StreamIdentity(string Run, string Turn, string Operation, ulong Generation);
    private sealed class StreamCursor
    {
        public StreamIdentity? Current { get; set; }
        public bool Typed { get; set; }
    }
    private int _queuedDeltaChars;
    private List<UiEvent> _pendingUiEvents = new();

    private StringBuilder _pendingUiDelta = new();


    /// <summary>当前对话对应的任务 id（回放任务也算）；没有对话时为空。</summary>
    public string CurrentTaskId => _transcriptTaskId ?? string.Empty;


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
        CloseUnconfirmedVerificationRows();
        _activeToolGroup = null;
        Transcript.Clear();
        GoalInput = string.Empty;
        // 附件属于上一份草稿：新对话必须一起清掉，否则会带着旧引用发出去。
        ClearAttachments();
        ComposerNote = string.Empty;
        AfterTranscriptAppend();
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
        _activeToolGroup = null;
        CloseUnconfirmedVerificationRows();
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


    public string StatusSummary =>
        $"版本 {AppVersion} · 工作区 {WorkspaceName}\n"
        + $"任务 {Tasks.Count} · 回放 {Transcript.Count} 条";


    /// <summary>
    /// 对话流投影：用户目标、模型正文、工具步骤与系统提示。只做渲染，
    /// 不产出受理/完成/授权事实。
    /// </summary>
    public ObservableCollection<TranscriptRow> Transcript { get; } = new();

    /// <summary>
    /// 视图集合：界面只渲染最近 <see cref="MaxRenderedRows"/> 行，完整历史仍在
    /// <see cref="Transcript"/> 里（搜索、导出、回放都用全量）。这样长会话不会把
    /// 每一行都实例化成控件。
    /// </summary>
    public ObservableCollection<TranscriptRow> TranscriptView { get; } = new();

    /// <summary>界面最多渲染多少行；超出部分收进「更早的历史」。</summary>
    public const int MaxRenderedRows = 4000;

    private int _collapsedRowCount;

    /// <summary>被收起的历史行数（>0 时界面显示提示）。</summary>
    public int CollapsedRowCount
    {
        get => _collapsedRowCount;
        private set
        {
            if (Set(ref _collapsedRowCount, value))
            {
                Raise(nameof(HasCollapsedRows));
                Raise(nameof(CollapsedRowsText));
            }
        }
    }

    public bool HasCollapsedRows => _collapsedRowCount > 0;

    public string CollapsedRowsText
    {
        get
        {
            var later = LaterHiddenCount;
            if (_collapsedRowCount == 0 && later == 0)
            {
                return string.Empty;
            }
            var parts = new List<string>();
            if (_collapsedRowCount > 0)
            {
                parts.Add($"更早的 {_collapsedRowCount} 条已收起");
            }
            if (later > 0)
            {
                parts.Add($"更新的 {later} 条未显示");
            }
            return string.Join("，", parts) + "（仍可搜索；完整历史仍在本地）";
        }
    }

    /// <summary>视图窗口起点的下标（更早有 CollapsedRowCount 行没渲染）。</summary>
    public int ViewStart => _viewStart;

    /// <summary>比当前窗口更新的、未渲染的行数。</summary>
    public int LaterHiddenCount => Math.Max(0, Transcript.Count - _viewStart - TranscriptView.Count);

    private int _viewStart;

    /// <summary>
    /// 把视图窗口移到包含指定行，返回需要滚动到的视图下标。
    /// 搜索跳到已收起的历史时用它，保证命中行真的能被滚动到。
    /// </summary>
    public int EnsureTranscriptRowVisible(int transcriptIndex)
    {
        if (Transcript.Count == 0)
        {
            return -1;
        }
        var target = Math.Clamp(transcriptIndex, 0, Transcript.Count - 1);
        var inWindow = target >= _viewStart && target < _viewStart + TranscriptView.Count;
        if (!inWindow)
        {
            var start = Math.Clamp(target - (MaxRenderedRows / 2), 0, Math.Max(0, Transcript.Count - MaxRenderedRows));
            SyncTranscriptView(start);
            Raise(nameof(LaterHiddenCount));
            Raise(nameof(CollapsedRowsText));
        }
        return target - _viewStart;
    }

    /// <summary>
    /// 重建视图窗口：只保留最近 MaxRenderedRows 行。
    /// 只在超出上限时调用，避免每次追加都重建。
    /// </summary>
    private void SyncTranscriptView() =>
        SyncTranscriptView(Math.Max(0, Transcript.Count - MaxRenderedRows));

    /// <summary>重建视图窗口，起点由调用方决定（默认贴最新）。</summary>
    private void SyncTranscriptView(int start)
    {
        start = Math.Clamp(start, 0, Math.Max(0, Transcript.Count - MaxRenderedRows));
        _viewStart = start;
        TranscriptView.Clear();
        var end = Math.Min(Transcript.Count, start + MaxRenderedRows);
        for (var i = start; i < end; i++)
        {
            TranscriptView.Add(Transcript[i]);
        }
        CollapsedRowCount = start;
    }

    /// <summary>
    /// 行集合是唯一事实源：任何路径（事件、回放、测试注入）加行都要让 HasTranscript 跟上，
    /// 否则 ScrollViewer 会一直隐藏，看起来像「什么都没发生」。
    /// </summary>
    private void HookTranscriptNotifications()
    {
        // 空态「最近改动的文件」来自变更列表：它变了要重算入口是否显示。
        Changes.CollectionChanged += (_, _) =>
        {
            Raise(nameof(ShowRecentFiles));
            Raise(nameof(RecentFiles));
        };
        Transcript.CollectionChanged += (_, _) =>
        {
            Raise(nameof(HasTranscript));
        Raise(nameof(ShowEmptyState));
            Raise(nameof(ShowRecentFiles));
            RefreshTurnPosition();
            // 只在越过上限时重建窗口；平时增量追加走快路径。
            if (Transcript.Count > MaxRenderedRows)
            {
                SyncTranscriptView();
            }
            else if (Transcript.Count > 0)
            {
                TranscriptView.Add(Transcript[^1]);
            }
        };
    }


    public bool HasTranscript => Transcript.Count > 0;

    /// <summary>
    /// 空态首行引导：**没开工作区时必须先说清楚这一点**，
    /// 否则首屏会展示"梳理这个项目"这类建议，而根本没有项目可梳理。
    /// </summary>
    public string EmptyStateLead => HasWorkspace
        ? "描述一个工作目标。提交后原子建立任务，并排队首轮输入。"
        : "还没有选择工作区：可以先选一个文件夹，让 Agent 的读写都落在里面；直接描述目标也可以，但代码类工具没有可读目录。";

    /// <summary>空态建议词是"项目"相关的：没有工作区时不该出现。</summary>
    public bool ShowProjectSuggestions => HasWorkspace;

    /// <summary>
    /// 选中行可复制的正文：用户消息/助手回复取原文，工具行取它的复制文本，
    /// 工具分组把子行拼起来。没有可复制文本时返回空串（不编造占位）。
    /// </summary>
    internal string CopyableTextFor(object? row) => row switch
    {
        UserMessageRow user => user.Text,
        AssistantMessageRow assistant => assistant.CopyText,
        NoticeRow notice => notice.Text,
        ToolCallRow tool => tool.CopyText,
        ToolGroupRow group => string.Join("\n",
            group.Children.Select(child => child.CopyText).Where(text => text.Length > 0)),
        _ => string.Empty,
    };

    /// <summary>
    /// 一键展开/收起全部工具输出（键盘快捷用）。
    /// 有任何一个收起着就全部展开；全都展开着就全部收起。返回受影响的行数。
    /// </summary>
    internal int ToggleAllToolExpansion()
    {
        var toolRows = Transcript.OfType<ToolCallRow>().ToList();
        var groups = Transcript.OfType<ToolGroupRow>().ToList();
        if (toolRows.Count == 0 && groups.Count == 0)
        {
            return 0;
        }

        var anyCollapsed = toolRows.Any(row => !row.IsExpanded) || groups.Any(group => !group.IsExpanded);
        var target = anyCollapsed;
        foreach (var row in toolRows)
        {
            row.IsExpanded = target;
        }
        foreach (var group in groups)
        {
            group.IsExpanded = target;
            foreach (var child in group.Children)
            {
                child.IsExpanded = target;
            }
        }
        return toolRows.Count + groups.Count;
    }

    /// <summary>
    /// 最近一次会话（空态「继续上次」用）：取侧栏投影中第一条真实会话。
    /// 只读已加载的节点，不触发额外查询。
    /// </summary>
    public ConversationItem? LastConversation => ProjectNodes
        .SelectMany(node => node.Conversations)
        .FirstOrDefault(item => item.IsConversationRow);

    public bool HasLastConversation => LastConversation is not null;

    public string LastConversationResumeText
    {
        get
        {
            var last = LastConversation;
            if (last is null)
            {
                return string.Empty;
            }
            var goal = last.Goal.Length > 24 ? last.Goal[..24] + "…" : last.Goal;
            return $"继续上次：{goal}";
        }
    }

    /// <summary>
    /// 最近一条助手回复的正文（键盘快捷复制用）。没有就返回空串。
    /// 只取已渲染的行，不重放事件，也不推测内容。
    /// </summary>
    internal string LastAssistantText() => Transcript
        .OfType<AssistantMessageRow>()
        .LastOrDefault()?.Text ?? string.Empty;

    private bool _isCompactApproval;

    /// <summary>
    /// 矮窗口下审批卡进入紧凑形态：只留标题、风险、目标与两个按钮，
    /// 把「作用范围」和免责说明收起来——否则审批卡会把对话区挤到 80 像素。
    /// </summary>
    public bool IsCompactApproval
    {
        get => _isCompactApproval;
        internal set
        {
            if (Set(ref _isCompactApproval, value))
            {
                Raise(nameof(IsApprovalExpanded));
            }
        }
    }

    private bool _isCompactComposer;

    /// <summary>矮窗口下的紧凑输入区：提示行等非必要文字收起，把高度让给对话。</summary>
    public bool IsCompactComposer
    {
        get => _isCompactComposer;
        internal set
        {
            if (Set(ref _isCompactComposer, value))
            {
                Raise(nameof(IsComposerNoteVisible));
            }
        }
    }

    /// <summary>来源说明是否显示（紧凑时收起）。</summary>
    public bool IsComposerNoteVisible => !_isCompactComposer && HasComposerNote;

    /// <summary>非紧凑形态（XAML 里用它控制长说明的可见性）。</summary>
    public bool IsApprovalExpanded => !_isCompactApproval;

    private bool _isEmptyStateSuppressed;

    /// <summary>
    /// 空态（「想做点什么？」那一块）是否显示。
    /// 窗口太矮时收起：它比剩余空间高，硬塞会被裁成半行文字，看起来像坏了。
    /// </summary>
    public bool ShowEmptyState => !HasTranscript && !_isEmptyStateSuppressed;

    /// <summary>由视图在尺寸变化时调用：窗口高度不足时收起空态。</summary>
    internal void SetEmptyStateSuppressed(bool suppressed)
    {
        if (_isEmptyStateSuppressed == suppressed)
        {
            return;
        }
        _isEmptyStateSuppressed = suppressed;
        Raise(nameof(ShowEmptyState));
    }

    /// <summary>
    /// 回合起点索引：每条用户消息开一个回合。
    /// 回合是**界面上的分组概念**，不是任务或回合的权威定义——权威在宿主。
    /// </summary>
    public IReadOnlyList<int> TurnStarts
    {
        get
        {
            var starts = new List<int>();
            for (var index = 0; index < Transcript.Count; index++)
            {
                if (Transcript[index] is UserMessageRow)
                {
                    starts.Add(index);
                }
            }
            return starts;
        }
    }

    public int TurnCount => TurnStarts.Count;

    private int _currentTurn = 1;

    /// <summary>当前显示的是第几个回合（从 1 开始）。仅反映滚动定位，不代表任务状态。</summary>
    public int CurrentTurn
    {
        get => _currentTurn;
        private set
        {
            var clamped = TurnCount == 0 ? 1 : Math.Clamp(value, 1, TurnCount);
            if (Set(ref _currentTurn, clamped))
            {
                Raise(nameof(TurnPositionText));
                Raise(nameof(CanPrevTurn));
                Raise(nameof(CanNextTurn));
            }
        }
    }

    public string TurnPositionText => TurnCount == 0 ? "回合 —" : $"回合 {CurrentTurn}/{TurnCount}";

    public bool CanPrevTurn => TurnCount > 1 && CurrentTurn > 1;

    public bool CanNextTurn => TurnCount > 1 && CurrentTurn < TurnCount;

    /// <summary>
    /// 某一行属于第几个回合（1 起）：取「最后一个起点不大于该行」的回合。
    /// 纯函数，便于自检；行号越界时夹到首/末回合。
    /// </summary>
    internal int TurnForRowIndex(int rowIndex)
    {
        var starts = TurnStarts;
        if (starts.Count == 0)
        {
            return 0;
        }
        var turn = 0;
        for (var index = 0; index < starts.Count; index++)
        {
            if (starts[index] <= rowIndex)
            {
                turn = index + 1;
            }
        }
        return turn == 0 ? 1 : turn;
    }

    /// <summary>滚动时更新「当前回合」：只改显示位置，不触发跳转。</summary>
    internal void UpdateTurnForRowIndex(int rowIndex)
    {
        if (rowIndex < 0 || TurnCount == 0)
        {
            return;
        }
        CurrentTurn = TurnForRowIndex(rowIndex);
    }

    /// <summary>跳到指定回合（1 起）：定位到该回合的第一行。</summary>
    internal int JumpToTurn(int turn)
    {
        var starts = TurnStarts;
        if (starts.Count == 0)
        {
            return -1;
        }
        CurrentTurn = Math.Clamp(turn, 1, starts.Count);
        return starts[CurrentTurn - 1];
    }

    internal void MoveTurn(int delta) => JumpToTurn(CurrentTurn + delta);

    /// <summary>转录变化后重算回合计数（新回合可能刚出现）。</summary>
    internal void RefreshTurnPosition()
    {
        Raise(nameof(TurnCount));
        Raise(nameof(TurnPositionText));
        Raise(nameof(CanPrevTurn));
        Raise(nameof(CanNextTurn));
        if (TurnCount > 0 && CurrentTurn > TurnCount)
        {
            CurrentTurn = TurnCount;
        }
    }



    /// <summary>渲染层订阅它做自动滚动；视图不解析事件内容。</summary>
    public event EventHandler? TranscriptChanged;


    private ToolCallRow? _activeToolRow;

    private string? _transcriptTaskId;


    private CancellationTokenSource? _transcriptSaveCts;


    private void AfterTranscriptAppend()
    {
        Raise(nameof(HasTranscript));
        Raise(nameof(ShowEmptyState));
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
        _activeToolGroup = null;
        CloseUnconfirmedVerificationRows();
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


    /// <summary>
    /// 追加一条用户消息。initialDelivery 是**本机已观察到的事实**：
    /// 消息已受理/已送达，但还没收到宿主的 user_message_accepted——
    /// 后续事件会把这行替换成 applied/consumed/archived。
    /// 以前这里留空，用户发完看不出"到底送进去了没有"。
    /// </summary>
    internal void AppendUserRow(string text, string initialDelivery = "")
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
        var row = new UserMessageRow { Text = text, DeliveryText = initialDelivery };
        AddTranscriptRow(row);
        // 记住这一行：后续 user_message_accepted 的 applied/consumed 贴回这里。
        _pendingGoalRow = row;
        AfterTranscriptAppend();
    }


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


    private AssistantMessageRow EnsureAssistantRow()
    {
        if (_activeAssistantRow is null)
        {
            // 首个 assistant 行创建 = 首个增量到达（本机观测的首字时刻）。
        _firstTokenAt ??= DateTime.UtcNow;
        Raise(nameof(TurnTimingText));
        _activeAssistantRow = new AssistantMessageRow();
            AddTranscriptRow(_activeAssistantRow);
            Raise(nameof(HasTranscript));
        Raise(nameof(ShowEmptyState));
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


    private (ToolCallRow Row, ToolGroupRow Group) OpenToolRow(string name, string target, bool awaitingVerification = false)
    {
        CloseAssistantRow();
        var callName = name.Length == 0 ? "tool" : name;
        var kind = ToolGroupRow.Classify(callName, target);

        // 连续同类调用并入同一组；种类变化或中途有正文就新起一组。
        var group = _activeToolGroup;
        if (group is null || group.Kind != kind)
        {
            group = _activeToolGroup = new ToolGroupRow { Kind = kind };
            AddTranscriptRow(group);
        }

        var row = new ToolCallRow
        {
            Name = callName,
            Target = target,
            State = awaitingVerification ? "待确认调度" : "运行中",
        };
        group.Children.Add(row);
        group.Refresh();
        if (!awaitingVerification)
        {
            _activeToolRow = row;
        }
        AfterTranscriptAppend();
        return (row, group);
    }


    /// <summary>R14 drill observation: pending delta chars awaiting the UI,
    /// capped at the source by the output budget.</summary>
    internal int PendingUiDeltaCharsForTests
    {
        get { lock (_handoffGate) { return _pendingUiDelta.Length; } }
    }


    private void StartEventPump(IAgentConnection connection)
    {
        _deltaCoalescer?.Dispose();
        // R14: the coalescer's flush feeds the SINGLE bounded UI drain (below)
        // instead of a fresh Post per flush, so a stalled UI cannot build an
        // unbounded callback backlog over time.
        var coalescer = _deltaCoalescer = new DeltaCoalescer(
            text => EnqueueDeltaForUi(connection, text),
            flushCharBudget: 256);
        _eventPump = Task.Run(async () =>
        {
            try
            {
                await PumpEventsAsync(connection, coalescer, _lifetime.Token).ConfigureAwait(false);
            }
            finally
            {
                Interlocked.Exchange(ref _pumpRunning, 0);
            }
        });
    }


    /// <summary>自检探针：到达 RelayToUi 的通知数。</summary>
    internal int SelfCheckRelayed;


    /// <summary>R14: the coalescer's flush feeds the SAME single-flight drain
    /// instead of a fresh per-flush Post, and the pending delta text is capped
    /// at the source by the output budget — a paused UI accumulates at most
    /// <see cref="MaxPendingDeltaChars"/> of text (drop-oldest) behind one
    /// pending callback.</summary>
    private void EnqueueDeltaForUi(IAgentConnection connection, string text)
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
            if (!ReferenceEquals(connection, _connection)) return;
            _deltaEraConnection = connection;
            _pendingUiDelta.Append(text);
            for (var i = 0; _queuedDeltaChars + _pendingUiDelta.Length > MaxPendingDeltaChars
                && _queuedDeltaChars > 0 && i < _pendingUiEvents.Count; i++)
            {
                var item = _pendingUiEvents[i];
                _queuedDeltaChars -= item.Before.Length;
                _pendingUiEvents[i] = item with { Before = string.Empty };
            }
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


    private void FlushTurnChanges()
    {
        CloseUnconfirmedVerificationRows();
        if (_turnStartedAt is not { } turnStartedAt)
        {
            return;
        }
        _turnStartedAt = null;
        _ = AppendTurnChangesAsync(turnStartedAt);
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

}

