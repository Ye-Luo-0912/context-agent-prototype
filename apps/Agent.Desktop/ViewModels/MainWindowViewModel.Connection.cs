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
    private static readonly string[] TransportLabels =
    {
        "真实宿主（默认端点）",
        "Windows Named Pipe",
        "Unix Socket",
        "布局预览（非执行器）",
    };


    private IAgentConnection? _connection;

    private Task? _eventPump;


    /// <summary>R14: explicit bounds on the pump→UI handoff, applied at the
    /// SOURCE. At most one drain callback is ever posted to the dispatcher,
    /// and the batched delta text is capped by the output budget, so a
    /// slow/paused UI holds a bounded backlog — never one callback per
    /// arrival.</summary>
    private const int MaxPendingUiItems = 64;

    /// <summary>F07: the connection instance the currently buffered delta
    /// text was produced by. The delta buffer has no per-item stamp (it is one
    /// coalesced string), so the era is tracked alongside it: a queued drain
    /// flushes the text only while THIS connection is still the live one, and
    /// <see cref="DisconnectCoreAsync"/> drops the buffer outright. Without
    /// this, a delta buffered under a retired connection was appended to the
    /// output panel with no era check at all.</summary>
    private IAgentConnection? _deltaEraConnection;

    /// <summary>F13: connection era. Every await that ends in ApplySnapshot
    /// captures the era it started under; a result from a previous era (or a
    /// disconnected one) is dropped, never applied.</summary>
    private int _generation;


    /// <summary>F13: snapshot refresh single-flight.</summary>
    private int _refreshInFlight;


    /// <summary>A submit whose server-side outcome is unknown keeps its
    /// client_request_id here so a retry of the same goal is idempotent.
    /// GUI-3/F06: the pair is resolved ONLY by the exact-request ledger query
    /// (<c>work.submit_result</c>) — the snapshot's task list is never
    /// consulted, because a same-goal task is not evidence about this request
    /// id. The goal is kept solely to compute the query's payload digest; it
    /// never takes part in any matching.</summary>
    private string? _outstandingSubmitId;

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


    private bool _isConnected;

    private string _endpoint = AgentTransports.DefaultEndpoint();
    private string? _operatorSessionEndpoint;
    private string? _observedFocusId;
    internal string? ObservedActiveTaskId => _observedFocusId;

    private int _transportIndex = (int)TransportKind.RealHost;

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
        TransportIndex = (int)TransportKind.RealHost;
        Endpoint = OperatingSystem.IsWindows()
            ? AgentHostLauncher.PipeNameFor(target)
            : AgentTransports.DefaultSocketPathFor(target);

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
        ResetDraftForWorkspaceSwitch();
        RefreshRecentProjects();
        RefreshLocalHostText();
        return $"已切换到 {ProjectStore.NameOf(target)}";
    }

    public async Task<string> ConnectOperatorSessionAsync(string profilePath, string session)
    {
        var workspace = WorkspaceRoot;
        var launch = await Task.Run(() =>
        {
            var ok = AgentHostLauncher.TryStartOperatorSession(
                workspace, profilePath, session, out var endpoint, out var reason);
            return (ok, endpoint, reason);
        });
        if (!launch.ok)
        {
            return launch.reason;
        }

        await DisconnectAsync();
        TransportIndex = (int)TransportKind.RealHost;
        Endpoint = launch.endpoint;
        _operatorSessionEndpoint = launch.endpoint;
        _observedFocusId = null;
        if (!await TryConnectSilentlyAsync())
        {
            return "未能读取命名会话的宿主快照";
        }
        RefreshLocalHostText();
        return _observedFocusId is null
            ? $"已连接会话 {session}，当前没有活动任务"
            : $"已连接会话 {session}，可使用「继续」接续活动任务";
    }


    private void TickFallbackRefresh()
    {
        if (AutoRefresh && IsConnected)
        {
            _ = RefreshSnapshotCoreAsync(silent: true);
        }
    }


    public ICommand ConnectCommand { get; }

    public ICommand DisconnectCommand { get; }

    public ICommand RefreshCommand { get; }

    // C3 read-only review commands (B3 routes).

    private List<TaskSnapshotEntry> _snapshotTasks = [];

    /// <summary>由本应用启动、当前仍存活的本地宿主数量（诊断信息，不含外部启动的）。</summary>
    public string LocalHostText => $"{AgentHostLauncher.ActiveCount} 个（本应用启动）";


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


    public string CurrentTransportLabel =>
        TransportIndex >= 0 && TransportIndex < Transports.Count ? Transports[TransportIndex] : "unknown";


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


    public bool IsConnected
    {
        get => _isConnected;
        private set
        {
            if (Set(ref _isConnected, value))
            {
                SetConnectionLabel(value ? "已连接" : "未连接");
                AsyncCommands.RaiseCanExecute();
                Raise(nameof(SubmitBlockReason));
                Raise(nameof(CanSubmit));
                Raise(nameof(PrimaryActionToolTip));
                Raise(nameof(HostStateText));
                Raise(nameof(ConnectionDotBrush));
                RefreshStaleDrawerPlaceholders();
            }
        }
    }

    /// <summary>侧栏底部的宿主连接态文案（设计稿 B8）。</summary>
    public string HostStateText => IsConnected ? "本地宿主已连接" : "本地宿主未连接";

    /// <summary>连接态圆点：连接=成功色，未连接=灰。</summary>
    public Avalonia.Media.IBrush ConnectionDotBrush => IsConnected
        ? StatusPalette.SuccessBright
        : StatusPalette.Muted;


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


    /// <summary>Honest execution state rendered only from typed snapshot
    /// fields; before the first snapshot it says so.</summary>
    public string RunStateText { get => _runStateText; private set => Set(ref _runStateText, value); }


    /// <summary>GUI-3: the cancel request's phase and its honest text —
    /// "requested" from the moment the frame is sent, upgraded only by typed
    /// facts (ack / snapshot), never by hope.</summary>
    private CancelRequestPhase _cancelPhase = CancelRequestPhase.Idle;

    /// <summary>GUI-3: while a cancel is in flight its outcome is owned by the
    /// in-flight request; snapshots must not re-derive the phase under it.</summary>
    private int _cancelInFlight;


    /// <summary>The snapshot carries no plan/open-loops projection yet — the
    /// panel says so instead of reconstructing one from event prose.</summary>
    public string PlanText { get => _planText; private set => Set(ref _planText, value); }


    /// <summary>G2 banner: resync / connection-loss state, never silently hidden.</summary>
    public string BannerText
    {
        get => _bannerText;
        private set
        {
            var previous = _bannerText;
            if (!Set(ref _bannerText, value))
            {
                return;
            }
            // 只有"从无到有"或"文案变了"才重新计时：
            // 重连会反复设置同一条提示，若每次都重置，TTL 永远到不了（横幅就再也不消失）。
            if (value.Length == 0)
            {
                _bannerSetAtUtc = null;
            }
            else if (previous.Length == 0)
            {
                // 只有"从无到有"才计时。重连会每隔几秒重新声明一次提示，
                // 若换文案也重置，TTL 永远到不了——横幅就再也不消失了。
                _bannerSetAtUtc = DateTime.UtcNow;
                BannerSetAtResets++;
            }
            Raise(nameof(HasBannerText));
        }
    }

    /// <summary>横幅是否有内容：没有内容时不占垂直空间。</summary>
    public bool HasBannerText => _bannerText.Length > 0;

    /// <summary>自检用：把横幅设成指定文本（正常路径由重连/缺口逻辑设置）。</summary>
    internal void SetBannerForTests(string text) => BannerText = text;

    /// <summary>横幅出现的时间；用于判断是否已经停留够久。</summary>
    private DateTime? _bannerSetAtUtc;

    /// <summary>横幅停留时长：这类提示是瞬时的，一直挂着会白占窄窗口的高度。</summary>
    internal static readonly TimeSpan BannerTtl = TimeSpan.FromSeconds(8);

    /// <summary>
    /// 清掉停留超时的横幅。由视图的每秒计时器调用。
    /// 只清「提示类」横幅（BannerText）；栅栏/权限这类需要用户处理的信息不在此列。
    /// </summary>
    /// <summary>自检用：清扫被调用次数（判断"没人调"还是"调了没清"）。</summary>
    internal int BannerSweepCalls { get; private set; }

    /// <summary>自检用：横幅计时被重置的次数（判断是不是有东西在反复刷新）。</summary>
    internal int BannerSetAtResets { get; private set; }

    /// <summary>
    /// 瞬时提示（重连/缺口这类"已发生一次"的事实）改走 toast：
    /// 横幅留给需要用户处理的持续状态（例如恢复栅栏），否则顶部会一直挂两条，
    /// 既占高度又让人分不清哪条要处理。
    /// </summary>
    internal event Action<string>? TransientNoticeRequested;

    internal void NotifyTransient(string message)
    {
        if (message.Length == 0)
        {
            return;
        }
        TransientNoticeRequested?.Invoke(message);
        AppendLog(message);
    }

    /// <summary>自检用：验证"瞬时提示走事件、不写横幅"。</summary>
    internal void NotifyTransientForTests(string message) => NotifyTransient(message);

    internal void SweepStaleBanner(DateTime nowUtc)
    {
        BannerSweepCalls++;
        if (_bannerText.Length == 0 || _bannerSetAtUtc is not { } setAt)
        {
            return;
        }
        if (nowUtc - setAt >= BannerTtl)
        {
            BannerText = string.Empty;
        }
    }

    private string _authorityFenceText = string.Empty;

    /// <summary>
    /// 快照 continue_readiness 里的「为什么不能提交/继续」。宿主明确拒过的原因才写在这里，
    /// 免得上层把它当成普通提示而误以为可以提交。
    /// </summary>
    public string AuthorityFenceText
    {
        get => _authorityFenceText;
        private set
        {
            if (Set(ref _authorityFenceText, value))
            {
                Raise(nameof(HasAuthorityFenceText));
                Raise(nameof(SubmitBlockReason));
                Raise(nameof(CanSubmit));
                Raise(nameof(PrimaryActionToolTip));
            }
        }
    }

    public bool HasAuthorityFenceText => _authorityFenceText.Length > 0;

    /// <summary>
    /// 应用快照给出的「不能提交/继续」原因。
    /// 从「有原因」变成「没有原因」时补一条提示：否则用户只看到横幅消失，
    /// 不知道自己是不是又能提交了（第 6 轮做了"禁了要说明"，这里补上"解禁也要说明"）。
    /// </summary>
    internal void ApplyAuthorityFence(string reason)
    {
        var wasBlocked = _authorityFenceText.Length > 0;
        AuthorityFenceText = reason;
        if (wasBlocked && reason.Length == 0)
        {
            AppendNotice(
                "恢复栅栏已解除：宿主快照不再报告阻塞原因，现在可以提交。",
                NoticeKind.Progress);
        }
    }

    /// <summary>
    /// 把宿主给的 continue_readiness 原因翻成一句人话。只描述宿主已声明的事实，
    /// 不推断恢复进度。返回空串表示没有阻挡。
    /// </summary>
    internal static string DescribeContinueBlock(WorkContinueReason? reason) => reason switch
    {
        WorkContinueReason.RecoveryRequired =>
            "工作区授权处于恢复栅栏：新的提交会被宿主拒绝，需要先完成恢复。",
        WorkContinueReason.CleanupInFlight =>
            "宿主正在清理上一轮：提交会等待清理结束后再处理。",
        WorkContinueReason.DirectiveMayBeTruncated =>
            "保留的指令可能被截断：宿主拒绝继续，避免重放半个指令。",
        _ => string.Empty,
    };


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
        foreach (var key in new[] { "recipe_id", "path", "file", "pattern", "query", "reference", "goal" })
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


    /// <summary>Lifecycle drill seam: applies one snapshot exactly like the
    /// live paths do, so row/command stability is observable deterministically.</summary>
    internal void ApplySnapshotForTests(WorkSnapshotResponse snapshot) => ApplySnapshot(snapshot);


    /// <summary>Restore-walkthrough drill observation: connection-loss
    /// observations counted for the current connection era.</summary>
    internal int ReconnectFailuresForTests => _reconnectFailures;


    /// <summary>Lifecycle drill seam: runs the single-flight refresh path so
    /// a drill can hold a stub's answer open across a disconnect.</summary>
    internal Task RefreshOnceForTestsAsync() => RefreshSnapshotCoreAsync(silent: false);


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


    /// <summary>
    /// F13-era guard: true only while the captured generation is still the
    /// live one AND the connection that served the read is still
    /// installed — a read from a replaced or disconnected era is dropped.
    /// </summary>
    private bool IsCurrentEra(int generation, IAgentConnection connection) =>
        generation == Volatile.Read(ref _generation) && ReferenceEquals(_connection, connection);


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


    public async Task DisconnectAsync() => await DisconnectCoreAsync();

    /// <summary>
    /// 把输入框内容翻成 work.restore 的 artifact 参数：
    /// 空/空白 → null（让宿主挑最新完整检查点）；否则原样（只去首尾空白）。
    /// 不猜路径、不回退、不"找不到就用最新的"——那是静默改语义。
    /// </summary>
    internal static string? ResolveRestoreArtifact(string input)
    {
        var trimmed = input.Trim();
        return trimmed.Length == 0 ? null : trimmed;
    }

    private string _restoreArtifactInput = string.Empty;

    /// <summary>
    /// 指定要恢复的检查点工件名。留空 = 让宿主挑最新的完整检查点
    /// （后端把 null 定义为"最新可校验的那份"，不是"随便挑一个"）。
    /// </summary>
    public string RestoreArtifactInput
    {
        get => _restoreArtifactInput;
        set => Set(ref _restoreArtifactInput, value);
    }

    private string _taskLifecycleText = string.Empty;

    /// <summary>
    /// 激活/挂起的结果。只转述宿主回执：被谁顶替、是否本来就在该任务上、
    /// 挂起是「已经挂起」还是「没有活动任务」，都不合并成一句"成功"。
    /// </summary>
    public string TaskLifecycleText
    {
        get => _taskLifecycleText;
        private set
        {
            if (Set(ref _taskLifecycleText, value))
            {
                Raise(nameof(HasTaskLifecycleStatus));
            }
        }
    }

    public bool HasTaskLifecycleStatus => _taskLifecycleText.Length > 0;

    internal void SetTaskLifecycleForTests(string text) => TaskLifecycleText = text;

    /// <summary>激活当前选中的任务；未知或已完成的任务会被宿主拒绝。</summary>
    private async Task ActivateSelectedTaskAsync()
    {
        var connection = _connection;
        var taskId = SelectedTask?.TaskId;
        if (connection is null || string.IsNullOrEmpty(taskId))
        {
            return;
        }
        try
        {
            var receipt = await connection.ActivateTaskAsync(taskId, _lifetime.Token).ConfigureAwait(true);
            TaskLifecycleText = receipt.AlreadyActive
                ? $"激活：{receipt.TaskId} 本来就在活动位上，没有变化。"
                : receipt.PreviouslyActive is { Length: > 0 } displaced
                    ? $"激活：{receipt.TaskId}；原先活动的 {displaced} 已让位。"
                    : $"激活：{receipt.TaskId}。";
        }
        catch (Exception failure)
        {
            TaskLifecycleText = $"激活失败：{failure.Message}";
            return;
        }
        await RefreshSnapshotNowAsync().ConfigureAwait(true);
    }

    /// <summary>挂起任务。挂起不是完成——回应里不会出现任何完成语义。</summary>
    private async Task SuspendTaskAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        try
        {
            var receipt = await connection.SuspendTaskAsync(null, _lifetime.Token).ConfigureAwait(true);
            TaskLifecycleText = receipt.Disposition switch
            {
                WorkSuspendDisposition.Suspended => $"已挂起：{receipt.TaskId}（挂起不是完成）。",
                WorkSuspendDisposition.ExpectedTaskMismatch => "指定的任务不是当前活动任务，没有挂起任何东西。",
                WorkSuspendDisposition.NoActiveTask => "当前没有活动任务可挂起。",
                _ => $"挂起结果：{receipt.Disposition}（宿主未给出更具体的说明）。",
            };
        }
        catch (Exception failure)
        {
            TaskLifecycleText = $"挂起失败：{failure.Message}";
            return;
        }
        await RefreshSnapshotNowAsync().ConfigureAwait(true);
    }

    private string _recoveryStatusText = string.Empty;

    /// <summary>
    /// 恢复/检查点的结果。只转述宿主的类型化回执：
    /// 成功要带工件名与检查点版本，降级要如实说哪些证据不可读。
    /// </summary>
    public string RecoveryStatusText
    {
        get => _recoveryStatusText;
        private set
        {
            if (Set(ref _recoveryStatusText, value))
            {
                Raise(nameof(HasRecoveryStatus));
            }
        }
    }

    public bool HasRecoveryStatus => _recoveryStatusText.Length > 0;

    /// <summary>自检用：直接写入一条恢复结果文案。</summary>
    internal void SetRecoveryStatusForTests(string text) => RecoveryStatusText = text;

    /// <summary>
    /// 恢复最新可校验检查点。artifact 传 null = 让宿主挑最新的完整快照，
    /// 不猜路径、不指定版本。成功后会刷新快照，因为栅栏状态由快照决定。
    /// </summary>
    private async Task RestoreAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        WorkRestoreResponse receipt;
        try
        {
            var requested = ResolveRestoreArtifact(RestoreArtifactInput) ?? string.Empty;
            receipt = await connection.RestoreAsync(
                requested.Length == 0 ? null : requested,
                _lifetime.Token).ConfigureAwait(true);
        }
        catch (AgentUnknownOutcomeException unknown)
        {
            RecoveryStatusText = $"恢复结果未知：连接在请求期间断开（{unknown.Failure.Message}）。请刷新快照核对。";
            return;
        }
        catch (Exception failure)
        {
            RecoveryStatusText = $"恢复失败：{failure.Message}";
            return;
        }
        var degraded = receipt.EvidenceDegraded.Count;
        RecoveryStatusText = DescribeRestore(receipt.Artifact, receipt.CheckpointVersion, degraded);
        AppendNotice(RecoveryStatusText, NoticeKind.Progress);
        await RefreshSnapshotNowAsync().ConfigureAwait(true);
    }

    /// <summary>
    /// 恢复结果的文案。降级必须写在成功句子里，不能只说"成功"——
    /// 那是把「部分证据读不到」藏起来。
    /// </summary>
    internal static string DescribeRestore(string artifact, uint checkpointVersion, int degradedEvidence) =>
        degradedEvidence > 0
            ? $"恢复完成：工件 {artifact}（检查点 v{checkpointVersion}）；"
              + $"有 {degradedEvidence} 项上级证据不可读，部分历史可能缺失。"
            : $"恢复完成：工件 {artifact}（检查点 v{checkpointVersion}）。";

    /// <summary>
    /// 立即捕获一个正式检查点。返回的工件名可以再交给恢复使用；
    /// payload_bytes/tasks 是尺寸事实，不代表任务完成。
    /// </summary>
    private async Task CheckpointAsync()
    {
        var connection = _connection;
        if (connection is null)
        {
            return;
        }
        WorkCheckpointResponse receipt;
        try
        {
            receipt = await connection.CheckpointAsync(_lifetime.Token).ConfigureAwait(true);
        }
        catch (AgentUnknownOutcomeException unknown)
        {
            RecoveryStatusText = $"检查点结果未知：连接在请求期间断开（{unknown.Failure.Message}）。";
            return;
        }
        catch (Exception failure)
        {
            RecoveryStatusText = $"创建检查点失败：{failure.Message}";
            return;
        }
        RecoveryStatusText =
            $"检查点已创建：工件 {receipt.Artifact}（v{receipt.CheckpointVersion}，"
            + $"{receipt.PayloadBytes} 字节，{receipt.Tasks} 个任务行）。";
        AppendNotice(RecoveryStatusText, NoticeKind.Progress);
    }

}
