using System;
using System.Collections.Generic;
using System.Text.Json;
using System.Threading;
using System.Threading.Channels;
using System.Threading.Tasks;
using FocusAgent.Client;
using FocusAgent.Desktop.Infrastructure;

namespace FocusAgent.Desktop.SelfCheck;

/// <summary>
/// 自检用的 UI 调度器：同步执行。自检不跑消息循环，所以 Post 必须立刻落地，
/// 否则断言永远看不到「事件已经上屏」。
/// </summary>
internal sealed class QueuedUiDispatcher : IUiDispatcher
{
    private readonly Queue<Action> _queue = new();
    private bool _draining;

    /// <summary>真实 UI 线程是「排到后面再跑」，自检也排队，由外部显式泵。</summary>
    public void Post(Action action)
    {
        lock (_queue)
        {
            _queue.Enqueue(action);
        }
    }

    /// <summary>把当前排到的回调全部跑完（含它们再排的回调）。</summary>
    public int Drain()
    {
        if (_draining)
        {
            return 0;
        }
        _draining = true;
        var ran = 0;
        try
        {
            while (true)
            {
                Action next;
                lock (_queue)
                {
                    if (_queue.Count == 0)
                    {
                        break;
                    }
                    next = _queue.Dequeue();
                }
                next();
                ran++;
            }
        }
        finally
        {
            _draining = false;
        }
        return ran;
    }

    public IDisposable StartPeriodicTimer(TimeSpan interval, Action tick) => new Noop();
}

internal sealed class Noop : IDisposable
{
    public void Dispose()
    {
    }
}

/// <summary>
/// 自检用的脚本化连接：只实现事件流与快照，其余方法一律抛
/// <see cref="NotSupportedException"/>——自检从不假装执行工作。
/// 队列可以被主动替换，用来复现「会话换了新队列」的情形。
/// </summary>
internal sealed class ScriptedConnection : IAgentConnection
{
    private Channel<WorkEventNotification> _channel = Channel.CreateUnbounded<WorkEventNotification>();

    public bool IsConnected { get; private set; } = true;

    public ChannelReader<WorkEventNotification> Events => _channel.Reader;

    /// <summary>替换事件队列并关闭旧的，模拟会话溢出重建时的队列更换。</summary>
    public ChannelReader<WorkEventNotification> SwapQueue()
    {
        var previous = _channel;
        _channel = Channel.CreateUnbounded<WorkEventNotification>();
        previous.Writer.TryComplete();
        return _channel.Reader;
    }

    /// <summary>投递一条事件；<paramref name="eventJson"/> 是 event 对象本身。</summary>
    public void Push(ulong seq, string eventJson)
    {
        using var document = JsonDocument.Parse(
            $"{{\"run_id\":\"self-check\",\"seq\":{seq},\"timestamp_ms\":{seq},\"event\":{eventJson}}}");
        _channel.Writer.TryWrite(new WorkEventNotification
        {
            Envelope = new RuntimeEventEnvelope
            {
                RunId = "self-check",
                Seq = seq,
                TimestampMs = seq,
                Event = document.RootElement.GetProperty("event").Clone(),
            },
        });
    }

    /// <summary>
    /// 自检里快照永不返回：每条非实时事件都会触发一次快照刷新，而一个「空快照」
    /// 会把刚渲染的会话清空（没有焦点/任务就回放成空白），断言就永远看到 0 行。
    /// 自检不验证快照应用，所以这里让刷新挂着——它不影响事件上屏的断言。
    /// </summary>
    public Task<WorkSnapshotResponse> SnapshotAsync(CancellationToken cancellationToken = default)
        => new TaskCompletionSource<WorkSnapshotResponse>().Task;

    public ValueTask DisposeAsync()
    {
        IsConnected = false;
        _channel.Writer.TryComplete();
        return ValueTask.CompletedTask;
    }

    private static NotSupportedException Unsupported([System.Runtime.CompilerServices.CallerMemberName] string member = "")
        => new($"自检连接不执行 {member}：自检不假装执行工作。");

    public Task<WorkSubmitResponse> SubmitWorkAsync(string goal, string clientRequestId, CancellationToken cancellationToken = default)
        => Task.FromResult(new WorkSubmitResponse
        {
            Disposition = WorkSubmitDisposition.Accepted,
            TaskId = "00000000-0000-4000-8000-000000000001",
        });

    public Task<WorkContinueResponse> ContinueAsync(string? expectedTaskId = null, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkCancelResponse> CancelCurrentTurnAsync(string? expectedTaskId = null, string? expectedTurnId = null, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkSteerResponse> SteerAsync(string instruction, string? expectedTaskId = null, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkActivateResponse> ActivateTaskAsync(string taskId, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkSuspendResponse> SuspendTaskAsync(string? expectedTaskId = null, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkCheckpointResponse> CheckpointAsync(CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkRestoreResponse> RestoreAsync(string? artifact = null, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkSubscribeResponse> SubscribeAsync(ulong? replayAfterSeq = null, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<ApprovalRespondResponse> RespondApprovalAsync(string requestId, ApprovalDecision decision, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkTaskDetailResponse> TaskDetailAsync(string taskId, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkTaskCompletionResponse> TaskCompletionAsync(string taskId, CancellationToken cancellationToken = default)
        => throw Unsupported();

    /// <summary>自检要报告的变更日志；默认空，表示宿主没有改动。</summary>
    public IReadOnlyList<ChangeSummary> ChangesToReport { get; set; } = [];

    public Task<WorkChangesResponse> ReadChangesAsync(int? limit = null, string? afterTx = null, CancellationToken cancellationToken = default)
        => Task.FromResult(new WorkChangesResponse { Changes = ChangesToReport });

    /// <summary>
    /// 自检用：返回一段固定的工件正文，用来验证「完整输出读到卡片内」这条路径。
    /// 默认返回 null 表示不提供工件（仍走 Unsupported 的行为）。
    /// </summary>
    public string? ArtifactTextBody { get; set; }

    public Task<WorkArtifactResponse> ReadArtifactAsync(
        string reference, uint? maxBytes = null, ulong? offset = null, CancellationToken cancellationToken = default)
    {
        if (ArtifactTextBody is null)
        {
            throw Unsupported();
        }
        var bytes = System.Text.Encoding.UTF8.GetBytes(ArtifactTextBody);
        return Task.FromResult(new WorkArtifactResponse
        {
            SizeBytes = (ulong)bytes.Length,
            Offset = 0,
            Truncated = false,
            NextOffset = null,
            ContentBase64 = Convert.ToBase64String(bytes),
        });
    }

    public Task<WorkContextResponse> ReadContextAsync(uint? limit = null, CancellationToken cancellationToken = default)
        => throw Unsupported();

    public Task<WorkSubmitResultResponse> SubmitResultAsync(string clientRequestId, string? payloadDigest = null, CancellationToken cancellationToken = default)
        => throw Unsupported();
}

/// <summary>单条断言的结果：失败必须带期望与实际，不能只说「失败」。</summary>
internal sealed record SelfCheckResult(string Name, bool Passed, string Detail, string Group = "");

/// <summary>自检断言的收集器。</summary>
internal sealed class SelfCheckReport
{
    private readonly List<SelfCheckResult> _results = [];

    public IReadOnlyList<SelfCheckResult> Results => _results;

    public bool AllPassed => _results.TrueForAll(result => result.Passed);

    /// <summary>
    /// 断言名重复检查。批量插入脚本用不唯一的锚点会把同一段断言塞进多个测试方法，
    /// 名字重复是这种情况最直接的信号（本项目已踩过两次）。
    /// </summary>
    public IReadOnlyList<string> DuplicateNames => _results
        .GroupBy(result => result.Name, StringComparer.Ordinal)
        .Where(group => group.Count() > 1)
        .Select(group => $"{group.Key} x{group.Count()}")
        .ToList();

    /// <summary>当前正在跑的检查名；用于把断言分组统计。</summary>
    public string CurrentGroup { get; set; } = "（未分组）";

    public void Pass(string name, string detail) => _results.Add(new SelfCheckResult(name, true, detail, CurrentGroup));

    public void Fail(string name, string detail) => _results.Add(new SelfCheckResult(name, false, detail, CurrentGroup));

    /// <summary>断言相等；失败时把期望与实际都写出来。</summary>
    public void Expect(string name, bool condition, string expectation, string actual)
    {
        if (condition)
        {
            Pass(name, actual);
        }
        else
        {
            Fail(name, $"期望 {expectation}，实际 {actual}");
        }
    }
}

/// <summary>
/// 自检用的占位图像。无界面自检没有 Avalonia 渲染栈，造不出真实位图；
/// 这里只提供 IImage 的形状，用来验证「两种状态互斥」的可见性逻辑。
/// </summary>
internal sealed class FakeImage : Avalonia.Media.IImage
{
    public Avalonia.Size Size => new(1, 1);

    public double GetScale() => 1;

    public void Draw(Avalonia.Media.DrawingContext context, Avalonia.Rect sourceRect, Avalonia.Rect destRect)
    {
        // 自检从不真正绘制。
    }
}