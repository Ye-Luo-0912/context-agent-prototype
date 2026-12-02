using System.Text.Json;
using FocusAgent.Client;

namespace FocusAgent.Desktop.ViewModels;

public sealed partial class MainWindowViewModel
{
    private const int MaxVerificationRowsPerTurn = 256;
    private sealed record VerificationRow(
        ToolCallRow Row, ToolGroupRow Group, ulong Sequence, bool Finished = false, bool Ambiguous = false);
    private readonly Dictionary<(string RunId, string CallId), VerificationRow> _verificationRows = new();

    private static string BoundText(string value, int limit) =>
        value.Length <= limit ? value : value[..limit];

    private void OpenVerificationRow(string runId, string callId, string recipe, ulong sequence)
    {
        var key = (runId, callId);
        if (_verificationRows.TryGetValue(key, out var prior))
        {
            if (sequence > prior.Sequence)
            {
                MarkVerificationIdReused(key, prior, recipe, sequence);
            }
            return;
        }
        var (row, group) = OpenToolRow("verify.run", recipe, awaitingVerification: true);
        if (_verificationRows.Count == MaxVerificationRowsPerTurn)
        {
            CloseToolRow(row, group, false, "调用身份未确认", "当前回合的验证动作已超出显示追踪上限。");
            return;
        }
        _verificationRows.Add(key, new(row, group, sequence));
    }

    private void MarkVerificationIdReused(
        (string RunId, string CallId) key, VerificationRow prior, string recipe, ulong sequence)
    {
        const string state = "调用身份有歧义";
        const string detail = "同一回合重复使用了验证调用标识，无法将结果归属于某一次调用。";
        prior.Row.ModelContent = string.Empty;
        prior.Row.ArtifactRef = string.Empty;
        prior.Row.DurationText = string.Empty;
        CloseToolRow(prior.Row, prior.Group, false, state, detail);
        var (row, group) = OpenToolRow("verify.run", BoundText(recipe, 240), awaitingVerification: true);
        CloseToolRow(row, group, false, state, detail);
        _verificationRows[key] = new(row, group, sequence, Ambiguous: true);
    }

    private void CloseUnconfirmedVerificationRows()
    {
        foreach (var entry in _verificationRows.Values)
        {
            if (!entry.Finished && !entry.Ambiguous)
            {
                entry.Row.State = "启动未确认";
                entry.Group.Refresh();
            }
        }
        _verificationRows.Clear();
    }

    private void FinishVerificationRow(
        RuntimeEventEnvelope envelope, JsonElement metadata, string detail, string modelContent, string artifact)
    {
        if (!TryEventNested(envelope.Event, "output", "call_id", out var id)
            || id.ValueKind != JsonValueKind.String || id.GetString() is not { Length: > 0 } callId)
        {
            return;
        }

        var key = (envelope.RunId, callId);
        _verificationRows.TryGetValue(key, out var accepted);
        if (accepted is not null && envelope.Seq <= accepted.Sequence)
        {
            return;
        }
        if (accepted is { Ambiguous: true })
        {
            _verificationRows[key] = accepted with { Sequence = envelope.Seq };
            return;
        }
        if (accepted is { Finished: true })
        {
            MarkVerificationIdReused(key, accepted, ReadString(metadata, "recipe_id"), envelope.Seq);
            return;
        }
        if (accepted is null && _verificationRows.Count == MaxVerificationRowsPerTurn)
        {
            return;
        }
        var started = accepted is not null;
        var facts = TryEventNested(envelope.Event, "facts", "facts", out var native)
            && native.ValueKind == JsonValueKind.Object ? native : default;
        var recipe = accepted?.Row.Target ?? string.Empty;
        WorkVerificationActionOutcome outcome = new() { Kind = WorkVerificationActionKind.Unconfirmed };
        var invoked = TryEventNested(facts, "invocation", "identity", out var invocation)
            && invocation.ValueKind == JsonValueKind.Object;
        if (invoked
            && ReadString(invocation, "run_id") == envelope.RunId
            && ReadString(invocation, "call_id") == callId
            && ReadString(invocation, "tool_name") == "verify.run"
            && facts.TryGetProperty("process_outcome", out var processValue))
        {
            try
            {
                var process = processValue.Deserialize<WorkVerificationProcess>(AgentJson.Options);
                if (process is not null && Enum.IsDefined(process.State))
                {
                    outcome = new() { Kind = WorkVerificationActionKind.ProcessObserved, Process = process };
                    if (recipe.Length == 0 && facts.TryGetProperty("verification_probe", out var probe))
                    {
                        recipe = ReadString(probe, "recipe_id");
                    }
                }
            }
            catch (JsonException)
            {
                // An unsupported process fact stays unconfirmed.
            }
        }
        else if (!invoked && artifact.Length == 0
                 && metadata.ValueKind == JsonValueKind.Object
                 && metadata.TryGetProperty("executed", out var executed)
                 && executed.ValueKind == JsonValueKind.False
                 && TryEventNested(envelope.Event, "output", "ok", out var ok)
                 && ok.ValueKind == JsonValueKind.False)
        {
            var code = ReadString(metadata, "code");
            var reason = (started, code) switch
            {
                (false, "runtime.verification_condition_unmet") when facts.ValueKind == JsonValueKind.Undefined =>
                    WorkVerificationNoLaunch.ConditionUnmet,
                (false, "runtime.verification_prerequisite_unconfirmed") when facts.ValueKind == JsonValueKind.Undefined =>
                    WorkVerificationNoLaunch.PrerequisiteUnconfirmed,
                (true, "core.verification_prelaunch_unconfirmed") =>
                    WorkVerificationNoLaunch.PrerequisiteChangedBeforeLaunch,
                _ => ReadApprovalRefusal(facts),
            };
            if (reason.HasValue)
            {
                outcome = new() { Kind = WorkVerificationActionKind.NotStarted, Reason = reason };
                if (recipe.Length == 0)
                {
                    recipe = ReadString(metadata, "recipe_id");
                }
            }
        }
        var (row, group) = accepted is not null ? (accepted.Row, accepted.Group)
            : OpenToolRow("verify.run", BoundText(recipe, 240), awaitingVerification: true);
        _verificationRows[key] = new(row, group, envelope.Seq, Finished: true);
        var (state, failed) = DescribeVerificationOutcome(outcome);
        CloseToolRow(row, group, failed, state, detail: BoundText(detail, 1200),
            modelContent: BoundText(modelContent, 8192), artifactRef: artifact);
    }

    private static string ReadString(JsonElement value, string key) =>
        TryEventString(value, key, out var text) ? text : string.Empty;

    private static WorkVerificationNoLaunch? ReadApprovalRefusal(JsonElement facts)
    {
        if (facts.ValueKind != JsonValueKind.Object || !facts.TryGetProperty("approval_refusal", out var refusal))
        {
            return null;
        }
        return ReadString(refusal, "kind") switch
        {
            "policy_denied" => WorkVerificationNoLaunch.ApprovalDenied,
            "check_failed" => WorkVerificationNoLaunch.ApprovalCheckFailed,
            _ => null,
        };
    }

    private static (string Text, bool Failed) DescribeVerificationOutcome(WorkVerificationActionOutcome outcome)
    {
        if (outcome is { Kind: WorkVerificationActionKind.ProcessObserved, Process: { } process })
        {
            return process.State switch
            {
                WorkVerificationProcessState.Exited when process.ExitCode is int code =>
                    ($"已退出 · {code}", code != 0 || process.Success == false),
                WorkVerificationProcessState.Exited => ("已退出 · 退出码未确认", false),
                WorkVerificationProcessState.Running => ("运行中", false),
                WorkVerificationProcessState.TimedOut => ("执行超时", true),
                WorkVerificationProcessState.Cancelled => ("执行已取消", false),
                WorkVerificationProcessState.Stopped => ("进程已停止", false),
                _ => ("进程结果未确认", false),
            };
        }
        if (outcome is { Kind: WorkVerificationActionKind.NotStarted, Reason: { } reason })
        {
            return reason switch
            {
                WorkVerificationNoLaunch.ConditionUnmet => ("已跳过 · 条件未满足", false),
                WorkVerificationNoLaunch.PrerequisiteUnconfirmed => ("未启动 · 前置结果未确认", false),
                WorkVerificationNoLaunch.PrerequisiteChangedBeforeLaunch => ("未启动 · 前置源码待重验", false),
                WorkVerificationNoLaunch.ApprovalDenied => ("未启动 · 审批拒绝", false),
                WorkVerificationNoLaunch.ApprovalCheckFailed => ("未启动 · 审批检查失败", true),
                _ => ("未启动", false),
            };
        }
        return (outcome.Kind == WorkVerificationActionKind.AwaitingDispatch ? "待确认调度" : "进程结果未确认", false);
    }

    private static string RenderVerificationActions(WorkTaskVerificationActionsResponse response)
    {
        if (response.Actions.Count == 0)
        {
            return response.Complete ? "验证动作：暂无回执。" : "验证动作：日志覆盖不完整。";
        }
        var lines = new List<string> { response.Complete ? "验证动作" : "验证动作（有未覆盖的记录）" };
        foreach (var action in response.Actions)
        {
            var state = DescribeVerificationOutcome(action.Outcome).Text;
            var prerequisite = action.PrerequisiteRecipeId is { } recipe ? $" · 前置 {recipe}" : string.Empty;
            lines.Add($"  - {action.RecipeId} · {state}{prerequisite} · call {action.CallId}");
        }
        return string.Join('\n', lines);
    }
}
