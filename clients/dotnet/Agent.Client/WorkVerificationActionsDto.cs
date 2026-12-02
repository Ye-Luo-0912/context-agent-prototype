using System.Text.Json.Serialization;

namespace FocusAgent.Client;

public enum WorkVerificationActionKind { AwaitingDispatch, NotStarted, ProcessObserved, Unconfirmed }
public enum WorkVerificationNoLaunch
{
    ConditionUnmet, PrerequisiteUnconfirmed, PrerequisiteChangedBeforeLaunch, ApprovalDenied, ApprovalCheckFailed
}
public enum WorkVerificationProcessState { Running, Exited, Stopped, TimedOut, Cancelled }

public sealed record WorkVerificationProcess
{
    [JsonPropertyName("state")] public required WorkVerificationProcessState State { get; init; }
    [JsonPropertyName("exit_code")] public int? ExitCode { get; init; }
    [JsonPropertyName("success")] public bool? Success { get; init; }
    [JsonPropertyName("output_pending")] public required bool OutputPending { get; init; }
}

public sealed record WorkVerificationActionOutcome
{
    [JsonPropertyName("kind")] public required WorkVerificationActionKind Kind { get; init; }
    [JsonPropertyName("reason")] public WorkVerificationNoLaunch? Reason { get; init; }
    [JsonPropertyName("process")] public WorkVerificationProcess? Process { get; init; }

    internal void Validate(string field)
    {
        if (!Enum.IsDefined(Kind)
            || (Kind == WorkVerificationActionKind.NotStarted) != Reason.HasValue
            || (Kind == WorkVerificationActionKind.ProcessObserved) != (Process is not null)
            || (Reason.HasValue && !Enum.IsDefined(Reason.Value))
            || (Process is { } process && !Enum.IsDefined(process.State)))
        {
            throw new AgentContractViolationException(field, "invalid verification action outcome");
        }
    }
}

public sealed record WorkVerificationAction
{
    [JsonPropertyName("run_id")] public required string RunId { get; init; }
    [JsonPropertyName("turn_id")] public required string TurnId { get; init; }
    [JsonPropertyName("sequence")] public required ulong Sequence { get; init; }
    [JsonPropertyName("call_id")] public required string CallId { get; init; }
    [JsonPropertyName("recipe_id")] public required string RecipeId { get; init; }
    [JsonPropertyName("prerequisite_recipe_id")] public string? PrerequisiteRecipeId { get; init; }
    [JsonPropertyName("outcome")] public required WorkVerificationActionOutcome Outcome { get; init; }
}

/// <summary>Bounded journal view. A partial history does not prove that an unlisted action was never attempted.</summary>
public sealed record WorkTaskVerificationActionsResponse : IProtocolPayload
{
    [JsonPropertyName("task_id")] public required string TaskId { get; init; }
    [JsonPropertyName("complete")] public required bool Complete { get; init; }
    [JsonPropertyName("actions")] public required IReadOnlyList<WorkVerificationAction> Actions { get; init; }

    public void Validate()
    {
        const string field = "work.task_verification_actions_v1";
        ContractText.ValidateTaskId(field + ".task_id", TaskId);
        if (Actions is null || Actions.Count > 32)
        {
            throw new AgentContractViolationException(field, "invalid action count");
        }
        var keys = new HashSet<(string Run, string Turn, string Call)>();
        foreach (var row in Actions)
        {
            if (row is null || row.Sequence == 0 || row.Outcome is null
                || !keys.Add((row.RunId, row.TurnId, row.CallId)))
            {
                throw new AgentContractViolationException(field, "invalid or duplicate verification action");
            }
            ContractText.ValidateTaskId(field + ".run_id", row.RunId);
            ContractText.ValidateTaskId(field + ".turn_id", row.TurnId);
            ContractText.ValidateText(field + ".call_id", row.CallId, 240);
            ContractText.ValidateText(field + ".recipe_id", row.RecipeId, 240);
            if (row.PrerequisiteRecipeId is { } prerequisite)
            {
                ContractText.ValidateText(field + ".prerequisite_recipe_id", prerequisite, 240);
            }
            row.Outcome.Validate(field);
        }
    }
}
