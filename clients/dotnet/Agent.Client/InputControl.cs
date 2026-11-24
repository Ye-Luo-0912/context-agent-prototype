using System.Text.Json.Serialization;

namespace FocusAgent.Client;

public interface ITaskInputControl
{
    Task<TaskInputsResponse> TaskInputsAsync(string taskId, CancellationToken cancellationToken = default);
    Task<WorkInputReceipt> WorkInputAsync(WorkInputRequest request, CancellationToken cancellationToken = default);
}

public enum InputAction { Deliver, Query, Withdraw, Pause, Resume }
public enum InputDelivery { Unknown, Queued, Applied, TargetClosed, TargetUnavailable, Withdrawn, Pausing, Paused, Resumed, Rejected }

public sealed record TaskInputAction
{
    [JsonPropertyName("op"), JsonRequired] public InputAction Op { get; init; }
    [JsonPropertyName("instruction"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? Instruction { get; init; }
    [JsonPropertyName("interrupt"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingDefault)]
    public bool Interrupt { get; init; }
    [JsonPropertyName("expected_revision"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? ExpectedRevision { get; init; }
    [JsonPropertyName("expected_turn"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ExpectedTurn { get; init; }
}

public sealed record WorkInputRequest : IProtocolPayload
{
    [JsonPropertyName("task_id"), JsonRequired] public required string TaskId { get; init; }
    [JsonPropertyName("input_id"), JsonRequired] public required string InputId { get; init; }
    [JsonPropertyName("action"), JsonRequired] public required TaskInputAction Action { get; init; }
    public void Validate()
    {
        ContractText.ValidateTaskId("work.input.task_id", TaskId);
        ProtocolIds.ValidateCanonical("work.input.input_id", InputId);
        if (Action.ExpectedTurn is { } turn) ProtocolIds.ValidateCanonical("work.input.expected_turn", turn);
        if (!Enum.IsDefined(Action.Op))
            throw new AgentContractViolationException("work.input.action", "unknown action");
        if (Action.Op == InputAction.Deliver)
            ContractText.ValidateText("work.input.instruction", Action.Instruction ?? "", WorkSteerRequest.MaxInstructionChars);
        else if (Action.Interrupt || Action.Instruction is not null || Action.ExpectedRevision is not null || Action.ExpectedTurn is not null)
            throw new AgentContractViolationException("work.input.action", "unexpected delivery fields");
    }
}

public sealed record WorkInputReceipt : IProtocolPayload
{
    [JsonPropertyName("task_id"), JsonRequired] public required string TaskId { get; init; }
    [JsonPropertyName("input_id"), JsonRequired] public required string InputId { get; init; }
    [JsonPropertyName("state"), JsonRequired] public InputDelivery State { get; init; }
    [JsonPropertyName("durable"), JsonRequired] public bool Durable { get; init; }
    [JsonPropertyName("sequence")] public ulong? Sequence { get; init; }
    [JsonPropertyName("directive_revision")] public ulong? DirectiveRevision { get; init; }
    [JsonPropertyName("prepared_operation")] public string? PreparedOperation { get; init; }
    [JsonPropertyName("turn_id")] public string? TurnId { get; init; }
    public void Validate()
    {
        ContractText.ValidateTaskId("work.input.task_id", TaskId);
        ProtocolIds.ValidateCanonical("work.input.input_id", InputId);
        if (PreparedOperation is not null) ProtocolIds.ValidateCanonical("work.input.prepared_operation", PreparedOperation);
        if (TurnId is not null) ProtocolIds.ValidateCanonical("work.input.turn_id", TurnId);
        if (!Enum.IsDefined(State) || (State == InputDelivery.Unknown) != (Sequence is null)
            || Sequence == 0 || PreparedOperation is not null && State != InputDelivery.Applied)
            throw new AgentContractViolationException("work.input.state", "invalid input receipt");
    }
}

public sealed record TaskInputsRequest : IProtocolPayload
{
    [JsonPropertyName("task_id"), JsonRequired] public required string TaskId { get; init; }
    public void Validate() => ContractText.ValidateTaskId("work.inputs.task_id", TaskId);
}

public sealed record TaskInputsResponse : IProtocolPayload
{
    [JsonPropertyName("task_id"), JsonRequired] public required string TaskId { get; init; }
    [JsonPropertyName("total"), JsonRequired] public int Total { get; init; }
    [JsonPropertyName("receipts"), JsonRequired] public required List<WorkInputReceipt> Receipts { get; init; }
    public void Validate()
    {
        ContractText.ValidateTaskId("work.inputs.task_id", TaskId);
        if (Receipts is null || Receipts.Count > 32 || Receipts.Count > Total || Receipts.Any(r => r.TaskId != TaskId))
            throw new AgentContractViolationException("work.inputs", "invalid receipt coverage");
        foreach (var receipt in Receipts) receipt.Validate();
    }
}
