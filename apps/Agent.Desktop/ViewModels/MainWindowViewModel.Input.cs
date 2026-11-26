using FocusAgent.Client;

namespace FocusAgent.Desktop.ViewModels;

public sealed partial class MainWindowViewModel
{
    private readonly Dictionary<(string Workspace, string Task), WorkInputRequest> _unconfirmedInputs = new();

    private bool HasUnconfirmedInput => _focusTaskId is { } task && _unconfirmedInputs.ContainsKey((_workspaceRoot, task));

    private static string InputStateText(InputDelivery state) => state switch {
        InputDelivery.Queued => "已收下，等待应用",
        InputDelivery.Applied => "已应用",
        InputDelivery.TargetUnavailable => "等待原任务恢复",
        InputDelivery.TargetClosed => "原任务已结束",
        InputDelivery.Withdrawn => "已撤回",
        InputDelivery.Pausing => "正在停止",
        InputDelivery.Paused => "已暂停",
        InputDelivery.Resumed => "已解除暂停",
        InputDelivery.Rejected => "已拒绝",
        _ => "尚无已确认的收据",
    };

    private async Task<bool> TryTaskInputCommandAsync(IAgentConnection connection, string text)
    {
        var words = text.Split(' ', 2, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        if (words.Length == 0 || words[0] is not ("/status" or "/inputs" or "/pause" or "/resume" or "/receipt" or "/withdraw" or "/interrupt" or "/steer"))
            return false;

        var era = CaptureRequestEra();
        if (words[0] == "/status")
        {
            var snapshot = await connection.SnapshotAsync(_lifetime.Token);
            if (IsRequestCurrent(era, connection))
            {
                ApplySnapshot(snapshot);
                AppendNotice($"当前任务 {snapshot.Focus?.TaskId ?? "无"} · {snapshot.ContinueReadiness?.Reason} · 待审批 {snapshot.PendingApprovals.Count}", NoticeKind.Waiting);
                GoalInput = string.Empty;
            }
            return true;
        }
        if (connection is not ITaskInputControl control || _focusTaskId is not { } task)
        {
            AppendNotice("需要连接支持任务输入控制的宿主并选中活动任务。", NoticeKind.Failed);
            return true;
        }
        if (words[0] is "/interrupt" or "/steer")
        {
            if (words.Length == 2) await SteerAsync(connection, words[1], words[0] == "/interrupt");
            else AppendNotice("请输入纠正内容。", NoticeKind.Waiting);
            return true;
        }
        if (words[0] == "/inputs")
        {
            try
            {
                var inputs = await control.TaskInputsAsync(task, _lifetime.Token);
                if (!IsRequestCurrent(era, connection)) return true;
                var summary = string.Join("\\n", inputs.Receipts.Select(r => $"{r.InputId} · {InputStateText(r.State)}"));
                AppendNotice($"已显示 {inputs.Receipts.Count}/{inputs.Total} 条输入回执\\n{summary}", NoticeKind.Waiting);
                GoalInput = string.Empty;
            }
            catch (Exception error)
            {
                if (IsRequestCurrent(era, connection)) AppendNotice(error.Message, NoticeKind.Failed);
            }
            return true;
        }
        var op = words[0] switch {
            "/pause" => InputAction.Pause,
            "/resume" => InputAction.Resume,
            "/withdraw" => InputAction.Withdraw,
            _ => InputAction.Query,
        };
        var id = words.Length == 2 ? words[1] : null;
        if (op == InputAction.Pause && id == null) id = Guid.NewGuid().ToString();
        if (!Guid.TryParseExact(id, "D", out var parsed))
        {
            AppendNotice("请提供任务回执上的输入 ID。", NoticeKind.Waiting);
            return true;
        }
        try
        {
            var request = new WorkInputRequest { TaskId = task, InputId = parsed.ToString(), Action = new TaskInputAction { Op = op } };
            var receipt = await control.WorkInputAsync(request, _lifetime.Token);
            if (!IsRequestCurrent(era, connection)) return true;
            if (_unconfirmedInputs.TryGetValue((_workspaceRoot, task), out var outstanding)
                && outstanding.InputId == receipt.InputId && receipt.State != InputDelivery.Unknown)
                _unconfirmedInputs.Remove((_workspaceRoot, task));
            AppendNotice($"任务输入 {receipt.InputId} · {InputStateText(receipt.State)} · 已准备模型请求 {receipt.PreparedOperation ?? "暂无"}", NoticeKind.Waiting);
            GoalInput = string.Empty;
        }
        catch (Exception error)
        {
            if (IsRequestCurrent(era, connection))
                AppendNotice($"请按输入 ID {parsed} 核对控制结果。{error.Message}", NoticeKind.Failed);
        }
        return true;
    }

    private async Task SteerAsync(IAgentConnection connection, string instruction, bool interrupt = false)
    {
        var era = CaptureRequestEra();
        WorkSteerResponse receipt;
        string? inputId = null;
        try
        {
            if (connection is ITaskInputControl inputs && _focusTaskId is { } task)
            {
                var key = (_workspaceRoot, task);
                _unconfirmedInputs.TryGetValue(key, out var pending);
                if (pending is not null && (pending.TaskId != task || pending.Action.Instruction != instruction))
                {
                    AppendNotice("上一条纠正的回执待核对，请先重查原消息。", NoticeKind.Waiting);
                    return;
                }
                var request = pending ?? new WorkInputRequest {
                    TaskId = task, InputId = Guid.NewGuid().ToString(),
                    Action = new TaskInputAction { Op = InputAction.Deliver, Instruction = instruction, Interrupt = interrupt },
                };
                inputId = request.InputId;
                _unconfirmedInputs[key] = request;
                try
                {
                    WorkInputReceipt? status = null;
                    if (pending is not null)
                    {
                        status = await inputs.WorkInputAsync(request with { Action = new TaskInputAction { Op = InputAction.Query } }, _lifetime.Token);
                        if (!IsRequestCurrent(era, connection)) return;
                    }
                    if (status is null || status.State == InputDelivery.Unknown)
                        status = await inputs.WorkInputAsync(request, _lifetime.Token);
                    if (!IsRequestCurrent(era, connection)) return;
                    _unconfirmedInputs.Remove(key);
                    if (status.State is InputDelivery.Applied or InputDelivery.Queued)
                    {
                        AppendUserRow(instruction, "指令已送达，等待宿主确认");
                        ConsumeDraft();
                        AppendLog($"纠正 {status.InputId} · {InputStateText(status.State)} · {(status.Durable ? "已持久化" : "当前运行")}");
                    }
                    else AppendNotice($"纠正处置为 {status.State}", NoticeKind.Failed);
                    return;
                }
                catch (AgentProtocolException unsupported) when (unsupported.Error.Code == "route.unsupported" && pending is null)
                {
                    _unconfirmedInputs.Remove(key);
                }
                catch (AgentProtocolException refused) when (refused.Error.EffectState == EffectStateDisposition.NotApplied)
                {
                    _unconfirmedInputs.Remove(key);
                    AppendNotice($"纠正被拒绝：{refused.Error.Message}", NoticeKind.Failed);
                    return;
                }
            }
            if (interrupt)
            {
                AppendNotice("宿主不支持带收据的立即纠正。", NoticeKind.Failed);
                return;
            }
            receipt = await connection.SteerAsync(instruction, _focusTaskId, _lifetime.Token);
        }
        catch (Exception failure)
        {
            if (IsRequestCurrent(era, connection) && !_lifetime.IsCancellationRequested)
            {
                AppendLog($"插入指令失败：{failure.Message}");
                AppendNotice($"纠正回执未确认，请先核对任务输入 {inputId}。{failure.Message}", NoticeKind.Failed);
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
                AppendUserRow(instruction, "指令已送达，等待宿主确认");
                ConsumeDraft();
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
}
