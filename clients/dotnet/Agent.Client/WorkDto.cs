using System.Text.Json;
using System.Text.Json.Serialization;

namespace FocusAgent.Client;

/// <summary>Mirrors Rust <c>WorkSubmitDisposition</c>.</summary>
public enum WorkSubmitDisposition
{
    Accepted,
    AlreadyAccepted,
}

/// <summary>
/// One long-task submission. The same <c>client_request_id</c> with the same
/// goal is an idempotent retry returning the original admission; the same id
/// with a different goal is a conflict. The id is process-scoped and becomes
/// unknown after a host restart.
/// </summary>
public sealed record WorkSubmitRequest : IProtocolPayload
{
    [JsonPropertyName("goal")]
    public string Goal { get; init; } = string.Empty;

    [JsonPropertyName("client_request_id")]
    public string ClientRequestId { get; init; } = string.Empty;

    public const int MaxGoalChars = 200_000;
    public const int MaxClientRequestIdBytes = 128;

    public void Validate()
    {
        ContractText.ValidateText("work.submit.goal", Goal, MaxGoalChars);
        ContractText.ValidateOpaque("work.submit.client_request_id", ClientRequestId, MaxClientRequestIdBytes);
    }
}

public sealed record WorkSubmitResponse : IProtocolPayload
{
    [JsonPropertyName("disposition")]
    public WorkSubmitDisposition Disposition { get; init; }

    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    public void Validate() =>
        ContractText.ValidateTaskId("work.submit.task_id", TaskId);
}

/// <summary>
/// Continue the run's active task.
/// <para>F5: naming <see cref="ExpectedTaskId"/> turns "continue whatever is
/// current" into "continue exactly the task I observed". The comparison happens
/// server-side inside the actor, so a stale snapshot can never continue someone
/// else's task; omitting it keeps the historical empty body.</para>
/// </summary>
public sealed record WorkContinueRequest : IProtocolPayload
{
    [JsonPropertyName("expected_task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ExpectedTaskId { get; init; }

    public void Validate()
    {
        if (ExpectedTaskId is not null)
        {
            ContractText.ValidateTaskId("work.continue.expected_task_id", ExpectedTaskId);
        }
    }
}

/// <summary>Whether the continuation actually started a turn. The rejection
/// only reaches a client that named an expectation.</summary>
public enum WorkContinueDisposition
{
    Continued,
    /// <summary>The named task is not the live active task: no turn started and
    /// no directive was re-read.</summary>
    ExpectedTaskMismatch,
}

public sealed record WorkContinueResponse : IProtocolPayload
{
    /// <summary>The task the directive continues under; <c>null</c> only on a
    /// rejection where nothing is active.</summary>
    [JsonPropertyName("task_id")]
    public string? TaskId { get; init; }

    /// <summary>Absent on the wire whenever the continuation happened (the
    /// default), so the historical response shape is byte-identical. Mirrors the
    /// Rust <c>skip_serializing_if</c> on the same field.</summary>
    [JsonPropertyName("disposition")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingDefault)]
    public WorkContinueDisposition Disposition { get; init; } = WorkContinueDisposition.Continued;

    /// <summary>F5: the live active task when the expectation did not match, so
    /// the caller re-targets instead of retrying blindly.</summary>
    [JsonPropertyName("active_task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ActiveTaskId { get; init; }

    public void Validate()
    {
        if (TaskId is not null)
        {
            ContractText.ValidateTaskId("work.continue.task_id", TaskId);
        }
        if (ActiveTaskId is not null)
        {
            ContractText.ValidateTaskId("work.continue.active_task_id", ActiveTaskId);
        }
        if (Disposition == WorkContinueDisposition.Continued)
        {
            if (TaskId is null)
            {
                throw new AgentContractViolationException(
                    "work.continue.task_id", "a continued turn must name its task");
            }
            if (ActiveTaskId is not null)
            {
                throw new AgentContractViolationException(
                    "work.continue.active_task_id", "only a rejection reports the live active task");
            }
        }
        else if (TaskId is not null)
        {
            throw new AgentContractViolationException(
                "work.continue.task_id", "a rejected continuation must not name a continued task");
        }
    }
}

/// <summary>
/// Cancel the run's current in-flight turn.
/// <para>F5: naming <see cref="ExpectedTaskId"/> / <see cref="ExpectedTurnId"/>
/// makes the cancel precise. The runtime compares the expectation against the
/// live turn in the same serialized step that would cancel it, so a slow client
/// can never kill the successor of the turn it saw.</para>
/// </summary>
public sealed record WorkCancelRequest : IProtocolPayload
{
    [JsonPropertyName("expected_task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ExpectedTaskId { get; init; }

    [JsonPropertyName("expected_turn_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ExpectedTurnId { get; init; }

    public void Validate()
    {
        if (ExpectedTaskId is not null)
        {
            ContractText.ValidateTaskId("work.cancel.expected_task_id", ExpectedTaskId);
        }
        if (ExpectedTurnId is not null)
        {
            ContractText.ValidateTaskId("work.cancel.expected_turn_id", ExpectedTurnId);
        }
    }
}

/// <summary>F5: the live turn identity reported when a precise cancel did not
/// match. Its presence is the proof that NOTHING was cancelled.</summary>
public sealed record WorkTurnIdentity
{
    [JsonPropertyName("task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? TaskId { get; init; }

    [JsonPropertyName("turn_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? TurnId { get; init; }

    public void Validate()
    {
        if (TaskId is not null)
        {
            ContractText.ValidateTaskId("work.cancel.identity_mismatch.task_id", TaskId);
        }
        if (TurnId is not null)
        {
            ContractText.ValidateTaskId("work.cancel.identity_mismatch.turn_id", TurnId);
        }
    }
}

public enum TurnCancelAckStatus
{
    NoActiveTurn,
    Cancelled,
}

/// <summary>
/// Core's exact post-cancellation truth. <see cref="TurnCancelAckStatus.Cancelled"/>
/// proves the durable barrier; <see cref="TurnCancelAckStatus.NoActiveTurn"/> is a
/// fact, not a failure.
/// </summary>
public sealed record TurnCancelAck
{
    [JsonPropertyName("status")]
    public TurnCancelAckStatus Status { get; init; }

    [JsonPropertyName("turn_id")]
    public string? TurnId { get; init; }

    [JsonPropertyName("task_id")]
    public string? TaskId { get; init; }

    [JsonPropertyName("operation_id")]
    public string? OperationId { get; init; }

    [JsonPropertyName("cancelled_generation")]
    public ulong? CancelledGeneration { get; init; }

    [JsonPropertyName("effective_generation")]
    public ulong? EffectiveGeneration { get; init; }
}

internal sealed class TurnCancelAckConverter : JsonConverter<TurnCancelAck>
{
    public override TurnCancelAck Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)
    {
        using var doc = JsonDocument.ParseValue(ref reader);
        var root = doc.RootElement;
        if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("status", out var status))
        {
            throw new JsonException("turn cancel ack must be a status-tagged object");
        }
        var statusText = status.GetString();
        if (statusText == "no_active_turn")
        {
            if (root.EnumerateObject().Any(p => p.Name != "status"))
            {
                throw new JsonException(
                    $"no_active_turn ack carries unknown fields: {root.GetRawText()}");
            }
            return new TurnCancelAck { Status = TurnCancelAckStatus.NoActiveTurn };
        }
        if (statusText == "cancelled")
        {
            foreach (var property in root.EnumerateObject())
            {
                if (property.Name is not ("status" or "turn_id" or "task_id" or "operation_id"
                    or "cancelled_generation" or "effective_generation"))
                {
                    throw new JsonException(
                        $"cancelled ack carries unknown field '{property.Name}': {root.GetRawText()}");
                }
            }
            return new TurnCancelAck
            {
                Status = TurnCancelAckStatus.Cancelled,
                TurnId = RequiredString(root, "turn_id"),
                TaskId = OptionalString(root, "task_id"),
                OperationId = OptionalString(root, "operation_id"),
                CancelledGeneration = RequiredUInt64(root, "cancelled_generation"),
                EffectiveGeneration = RequiredUInt64(root, "effective_generation"),
            };
        }
        throw new JsonException($"unknown turn cancel ack status '{statusText}'");
    }

    public override void Write(Utf8JsonWriter writer, TurnCancelAck value, JsonSerializerOptions options)
    {
        writer.WriteStartObject();
        writer.WriteString("status", value.Status switch
        {
            TurnCancelAckStatus.NoActiveTurn => "no_active_turn",
            TurnCancelAckStatus.Cancelled => "cancelled",
            _ => throw new JsonException("unknown turn cancel ack status"),
        });
        if (value.Status == TurnCancelAckStatus.Cancelled)
        {
            // Rust serializes every Cancelled field (options emit null), so
            // byte-fidelity requires always writing these three strings.
            writer.WriteString("turn_id", value.TurnId);
            writer.WriteString("task_id", value.TaskId);
            writer.WriteString("operation_id", value.OperationId);
            writer.WriteNumber("cancelled_generation", value.CancelledGeneration ?? 0);
            writer.WriteNumber("effective_generation", value.EffectiveGeneration ?? 0);
        }
        writer.WriteEndObject();
    }

    private static string RequiredString(JsonElement root, string name) =>
        root.TryGetProperty(name, out var element) && element.ValueKind == JsonValueKind.String
            ? element.GetString()!
            : throw new JsonException($"cancelled ack requires string {name}");

    private static string? OptionalString(JsonElement root, string name) =>
        root.TryGetProperty(name, out var element) && element.ValueKind == JsonValueKind.String
            ? element.GetString()
            : null;

    private static ulong RequiredUInt64(JsonElement root, string name) =>
        root.TryGetProperty(name, out var element) && element.TryGetUInt64(out var value)
            ? value
            : throw new JsonException($"cancelled ack requires u64 {name}");
}

public sealed record WorkCancelResponse : IProtocolPayload
{
    [JsonPropertyName("ack")]
    [JsonConverter(typeof(TurnCancelAckConverter))]
    public TurnCancelAck Ack { get; init; } = new();

    /// <summary>F5: present only when the request named an expectation that did
    /// not match. Then <see cref="Ack"/> is <c>NoActiveTurn</c> because this call
    /// cancelled nothing, and these are the identities that are actually
    /// live.</summary>
    [JsonPropertyName("identity_mismatch")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public WorkTurnIdentity? IdentityMismatch { get; init; }

    public void Validate()
    {
        if (IdentityMismatch is null)
        {
            return;
        }
        IdentityMismatch.Validate();
        // A mismatch means this request cancelled nothing; a cancelled ack
        // beside it would claim a stop that never happened for the turn the
        // caller asked about.
        if (Ack.Status != TurnCancelAckStatus.NoActiveTurn)
        {
            throw new AgentContractViolationException(
                "work.cancel.identity_mismatch",
                "an unmatched expectation cancels nothing and must not carry a cancelled ack");
        }
    }
}

// ---------------------------------------------------------------------------
// F5: in-task steering and task lifecycle.
//
// `submit` starts NEW work; `steer` corrects work already running. They are
// separate routes on purpose: a correction must never silently become a new
// task, and a new task must never be mistaken for a correction. Activate and
// suspend drive the same RuntimeActor that owns the task table — this client
// keeps no second task authority.
// ---------------------------------------------------------------------------

/// <summary>One in-task correction. Omit <see cref="ExpectedTaskId"/> to steer
/// whatever the run is on; name it to be refused unless the runtime is on
/// exactly that task.</summary>
public sealed record WorkSteerRequest : IProtocolPayload
{
    /// Must match the Rust <c>MAX_STEER_INSTRUCTION_CHARS</c> (200_000) exactly.
    public const int MaxInstructionChars = 200_000;

    [JsonPropertyName("instruction")]
    public string Instruction { get; init; } = string.Empty;

    [JsonPropertyName("expected_task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ExpectedTaskId { get; init; }

    public void Validate()
    {
        ContractText.ValidateText("work.steer.instruction", Instruction, MaxInstructionChars);
        if (ExpectedTaskId is not null)
        {
            ContractText.ValidateTaskId("work.steer.expected_task_id", ExpectedTaskId);
        }
    }
}

/// <summary>What the runtime did with the correction. All three are receipts,
/// not errors: <see cref="Rejected"/> is a fact about the runtime's identity or
/// capacity.</summary>
public enum WorkSteerDisposition
{
    /// <summary>Admitted and carried by a fresh turn.</summary>
    Applied,
    /// <summary>Admitted into the running turn's single correction slot —
    /// accepted, not yet executed.</summary>
    Queued,
    /// <summary>Nothing was admitted; see the typed rejection.</summary>
    Rejected,
}

/// <summary>Why a correction was refused.</summary>
public enum WorkSteerRejection
{
    /// <summary>The caller named a task the runtime is not on.</summary>
    ExpectedTaskMismatch,
    /// <summary>Nothing is active. Steering never creates a task — submit
    /// does.</summary>
    NoActiveTask,
    /// <summary>The running turn's correction slot is already taken.</summary>
    QueueFull,
}

public sealed record WorkSteerResponse : IProtocolPayload
{
    [JsonPropertyName("disposition")]
    [JsonRequired]
    public WorkSteerDisposition Disposition { get; init; }

    [JsonPropertyName("task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? TaskId { get; init; }

    [JsonPropertyName("rejection")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public WorkSteerRejection? Rejection { get; init; }

    [JsonPropertyName("active_task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ActiveTaskId { get; init; }

    /// <summary>Whether this receipt says the correction was admitted (applied
    /// or queued). A queued correction is admitted but not yet executed.</summary>
    [JsonIgnore]
    public bool IsAdmitted =>
        Disposition is WorkSteerDisposition.Applied or WorkSteerDisposition.Queued;

    public void Validate()
    {
        if (!Enum.IsDefined(typeof(WorkSteerDisposition), Disposition))
        {
            throw new AgentContractViolationException(
                "work.steer.disposition", $"is not a defined steering disposition: {Disposition}");
        }
        if (TaskId is not null)
        {
            ContractText.ValidateTaskId("work.steer.task_id", TaskId);
        }
        if (ActiveTaskId is not null)
        {
            ContractText.ValidateTaskId("work.steer.active_task_id", ActiveTaskId);
        }
        if (IsAdmitted)
        {
            if (TaskId is null)
            {
                throw new AgentContractViolationException(
                    "work.steer.task_id", "an admitted correction must name the task it landed on");
            }
            if (Rejection is not null)
            {
                throw new AgentContractViolationException(
                    "work.steer.rejection", "an admitted correction must not carry a rejection reason");
            }
        }
        else
        {
            if (Rejection is null)
            {
                throw new AgentContractViolationException(
                    "work.steer.rejection", "a rejected correction must name its typed reason");
            }
            if (TaskId is not null)
            {
                throw new AgentContractViolationException(
                    "work.steer.task_id", "a rejected correction landed on no task");
            }
        }
    }
}

/// <summary>Activate an existing task by id. The id IS the expectation: an
/// unknown or completed task is refused rather than resolved to "whatever is
/// current".</summary>
public sealed record WorkActivateRequest : IProtocolPayload
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    public void Validate() => ContractText.ValidateTaskId("work.activate.task_id", TaskId);
}

public sealed record WorkActivateResponse : IProtocolPayload
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    /// <summary>The task this activation displaced, if any.</summary>
    [JsonPropertyName("previously_active")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? PreviouslyActive { get; init; }

    /// <summary>The run was already on this task: nothing moved.</summary>
    [JsonPropertyName("already_active")]
    public bool AlreadyActive { get; init; }

    public void Validate()
    {
        ContractText.ValidateTaskId("work.activate.task_id", TaskId);
        if (PreviouslyActive is not null)
        {
            ContractText.ValidateTaskId("work.activate.previously_active", PreviouslyActive);
        }
    }
}

/// <summary>Suspend a task without completing it. Suspension is not completion
/// and this contract never implies one.</summary>
public sealed record WorkSuspendRequest : IProtocolPayload
{
    [JsonPropertyName("expected_task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ExpectedTaskId { get; init; }

    public void Validate()
    {
        if (ExpectedTaskId is not null)
        {
            ContractText.ValidateTaskId("work.suspend.expected_task_id", ExpectedTaskId);
        }
    }
}

public enum WorkSuspendDisposition
{
    Suspended,
    /// <summary>Nothing was active — a fact, not a failure.</summary>
    NoActiveTask,
    /// <summary>The named task is not the live active task; nothing was
    /// suspended.</summary>
    ExpectedTaskMismatch,
}

public sealed record WorkSuspendResponse : IProtocolPayload
{
    [JsonPropertyName("disposition")]
    [JsonRequired]
    public WorkSuspendDisposition Disposition { get; init; }

    [JsonPropertyName("task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? TaskId { get; init; }

    [JsonPropertyName("active_task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ActiveTaskId { get; init; }

    public void Validate()
    {
        if (!Enum.IsDefined(typeof(WorkSuspendDisposition), Disposition))
        {
            throw new AgentContractViolationException(
                "work.suspend.disposition", $"is not a defined suspend disposition: {Disposition}");
        }
        if (TaskId is not null)
        {
            ContractText.ValidateTaskId("work.suspend.task_id", TaskId);
        }
        if (ActiveTaskId is not null)
        {
            ContractText.ValidateTaskId("work.suspend.active_task_id", ActiveTaskId);
        }
        if (Disposition == WorkSuspendDisposition.Suspended)
        {
            if (TaskId is null)
            {
                throw new AgentContractViolationException(
                    "work.suspend.task_id", "a suspension must name the task it suspended");
            }
        }
        else if (TaskId is not null)
        {
            throw new AgentContractViolationException(
                "work.suspend.task_id", "nothing was suspended, so no task may be named");
        }
    }
}

// ---------------------------------------------------------------------------
// F5: formal checkpoint capture / restore.
//
// These routes drive the runtime's cross-plane transaction (actor state,
// context state, host capability plane and the durable authority marker). An
// actor-only dump is not a checkpoint and is unreachable from here. Artifacts
// are named inside the run's own store — never an arbitrary filesystem path.
// ---------------------------------------------------------------------------

public sealed record WorkCheckpointRequest : IProtocolPayload
{
    public void Validate()
    {
    }
}

public sealed record WorkCheckpointResponse : IProtocolPayload
{
    /// Must match the Rust <c>MAX_CHECKPOINT_ARTIFACT_NAME_BYTES</c> (256) exactly.
    public const int MaxArtifactNameBytes = 256;

    /// <summary>The store artifact the capture landed in; the same name
    /// <c>work.restore</c> accepts.</summary>
    [JsonPropertyName("artifact")]
    public string Artifact { get; init; } = string.Empty;

    [JsonPropertyName("payload_bytes")]
    public ulong PayloadBytes { get; init; }

    [JsonPropertyName("checkpoint_version")]
    public uint CheckpointVersion { get; init; }

    [JsonPropertyName("run_id")]
    public string RunId { get; init; } = string.Empty;

    /// <summary>Task rows the artifact carries: a size fact, never a completion
    /// claim.</summary>
    [JsonPropertyName("tasks")]
    public uint Tasks { get; init; }

    public void Validate()
    {
        ValidateCheckpointArtifactName("work.checkpoint.artifact", Artifact);
        ProtocolIds.ValidateCanonical("work.checkpoint.run_id", RunId);
    }

    /// <summary>A checkpoint artifact is a NAME inside the run's store, never a
    /// path: any separator, parent reference or root marker is refused so a wire
    /// string can never reach outside the store directory.</summary>
    internal static void ValidateCheckpointArtifactName(string field, string artifact)
    {
        ContractText.ValidateOpaque(field, artifact, MaxArtifactNameBytes);
        if (artifact.Contains('/') || artifact.Contains('\\') || artifact.Contains(':')
            || artifact == "." || artifact == "..")
        {
            throw new AgentContractViolationException(
                field, "must be a store artifact name, not a path");
        }
    }
}

/// <summary>Restore one checkpoint. <see cref="Artifact"/> names a file in the
/// run's own checkpoint store; omitting it restores the newest artifact that
/// fully verifies.</summary>
public sealed record WorkRestoreRequest : IProtocolPayload
{
    [JsonPropertyName("artifact")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? Artifact { get; init; }

    public void Validate()
    {
        if (Artifact is not null)
        {
            WorkCheckpointResponse.ValidateCheckpointArtifactName("work.restore.artifact", Artifact);
        }
    }
}

public sealed record WorkRestoreResponse : IProtocolPayload
{
    [JsonPropertyName("artifact")]
    public string Artifact { get; init; } = string.Empty;

    [JsonPropertyName("checkpoint_version")]
    public uint CheckpointVersion { get; init; }

    /// <summary>The run the restored checkpoint was captured under. The serving
    /// run id stays what <c>work.snapshot</c> reports.</summary>
    [JsonPropertyName("restored_run_id")]
    public string RestoredRunId { get; init; } = string.Empty;

    /// <summary>EXEC-6: predecessor runs whose sealed references this restore
    /// could not admit. The restore succeeded; some earlier evidence may be
    /// unreadable — a degradation, never hidden behind the success.</summary>
    [JsonPropertyName("evidence_degraded")]
    public IReadOnlyList<string> EvidenceDegraded { get; init; } = [];

    /// <summary>Omitted sealed runs; null means the report is unavailable.</summary>
    [JsonPropertyName("evidence_omitted_runs")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? EvidenceOmittedRuns { get; init; }

    public void Validate()
    {
        WorkCheckpointResponse.ValidateCheckpointArtifactName("work.restore.artifact", Artifact);
        ProtocolIds.ValidateCanonical("work.restore.restored_run_id", RestoredRunId);
        if (EvidenceDegraded.Count > WorkSnapshotResponse.MaxDegradedRuns)
        {
            throw new AgentContractViolationException(
                "work.restore.evidence_degraded",
                $"carries {EvidenceDegraded.Count} entries, above the "
                    + $"{WorkSnapshotResponse.MaxDegradedRuns} entry bound");
        }
        foreach (var run in EvidenceDegraded)
        {
            ContractText.ValidateOpaque(
                "work.restore.evidence_degraded", run, WorkSnapshotResponse.MaxDegradedRunIdBytes);
        }
    }
}

public sealed record WorkSnapshotRequest : IProtocolPayload
{
    public void Validate()
    {
    }
}

public enum TaskSnapshotStatus
{
    Active,
    Suspended,
    Completed,
}

/// <summary>
/// F5: the validated run configuration a long-flow client needs to see. Every
/// field is the value in force for THIS run, reported by the host that applied
/// it — not an echo of what a client asked for.
/// </summary>
public sealed record WorkRunConfig
{
    /// Must match the Rust <c>MAX_RUN_CONFIG_FIELD_BYTES</c> (128) exactly.
    public const int MaxFieldBytes = 128;

    /// <summary><c>append</c> | <c>rolling</c> | <c>dynamic</c> | <c>service</c>.</summary>
    [JsonPropertyName("context_policy")]
    public string ContextPolicy { get; init; } = string.Empty;

    /// <summary>The finite per-turn MODEL-round budget the kernel enforces.
    /// Counts model decision rounds, not tool calls.</summary>
    [JsonPropertyName("max_model_rounds")]
    public uint MaxModelRounds { get; init; }

    /// <summary><c>cli</c> when the operator set the budget explicitly,
    /// <c>kernel_default</c> otherwise.</summary>
    [JsonPropertyName("max_model_rounds_source")]
    public string MaxModelRoundsSource { get; init; } = string.Empty;

    [JsonPropertyName("maintenance_max_calls_per_maintain")]
    public uint MaintenanceMaxCallsPerMaintain { get; init; }

    /// <summary><c>null</c> means unbounded — reported honestly instead of as a
    /// large number.</summary>
    [JsonPropertyName("maintenance_max_tokens_per_maintain")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? MaintenanceMaxTokensPerMaintain { get; init; }

    [JsonPropertyName("maintenance_timeout_secs")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? MaintenanceTimeoutSecs { get; init; }

    [JsonPropertyName("provider_profile_digest")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ProviderProfileDigest { get; init; }

    [JsonPropertyName("prompt_cache_mode")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? PromptCacheMode { get; init; }

    /// <summary>模型身份（宿主能说出时）；<c>null</c> 表示未报告，客户端不得从摘要猜。</summary>
    [JsonPropertyName("model_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? ModelId { get; init; }

    /// <summary>模型的上下文窗口（tokens）。<c>null</c> = 未报告，不能拿来做百分比分母。</summary>
    [JsonPropertyName("model_context_window")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? ModelContextWindow { get; init; }

    /// <summary>Whether this session is observation-only.</summary>
    [JsonPropertyName("read_only")]
    public bool ReadOnly { get; init; }

    public void Validate()
    {
        ContractText.ValidateIdentifier(
            "work.snapshot.effective_config.context_policy", ContextPolicy, MaxFieldBytes);
        ContractText.ValidateIdentifier(
            "work.snapshot.effective_config.max_model_rounds_source", MaxModelRoundsSource, MaxFieldBytes);
        // A zero round budget could never complete a turn; accepting it silently
        // would hide a misconfigured host.
        if (MaxModelRounds == 0)
        {
            throw new AgentContractViolationException(
                "work.snapshot.effective_config.max_model_rounds", "must be at least one model round");
        }
        if (ProviderProfileDigest is not null)
        {
            ContractText.ValidateOpaque(
                "work.snapshot.effective_config.provider_profile_digest", ProviderProfileDigest, MaxFieldBytes);
        }
        if (PromptCacheMode is not null)
        {
            ContractText.ValidateIdentifier(
                "work.snapshot.effective_config.prompt_cache_mode", PromptCacheMode, MaxFieldBytes);
        }
        if (ModelId is not null)
        {
            ContractText.ValidateOpaque(
                "work.snapshot.effective_config.model_id", ModelId, MaxFieldBytes);
        }
        // 0 不能当分母；宿主报 0 视为契约违约，而不是"未知"。
        if (ModelContextWindow == 0)
        {
            throw new AgentContractViolationException(
                "work.snapshot.effective_config.model_context_window",
                "must be a positive token count when present");
        }
    }
}

/// <summary>F5: the store-outage backpressure fact carried on the snapshot.</summary>
public sealed record WorkStoreBackpressure
{
    /// <summary>The last boundary pass hit the retry-list cap: NEW body
    /// production is throttled while every control/query channel stays live.</summary>
    [JsonPropertyName("active")]
    public bool Active { get; init; }

    [JsonPropertyName("externalize_deferred")]
    public ulong ExternalizeDeferred { get; init; }

    [JsonPropertyName("store_io_failures")]
    public ulong StoreIoFailures { get; init; }

    public void Validate()
    {
    }
}

/// <summary>F5: why <c>work.continue</c> would (or would not) start a turn.</summary>
public enum WorkContinueReason
{
    Ready,
    NoActiveTask,
    TurnRunning,
    RecoveryRequired,
    CleanupInFlight,
    /// <summary>The active task holds no directive body to replay.</summary>
    NoRetainedDirective,
    /// <summary>A legacy record sits exactly at the old anchor cap, where a
    /// complete and a truncated instruction are indistinguishable: continuation
    /// refuses rather than replay a prefix.</summary>
    DirectiveMayBeTruncated,
}

public sealed record WorkContinueReadiness
{
    [JsonPropertyName("can_continue")]
    public bool CanContinue { get; init; }

    [JsonPropertyName("reason")]
    [JsonRequired]
    public WorkContinueReason Reason { get; init; }

    public void Validate()
    {
        if (!Enum.IsDefined(typeof(WorkContinueReason), Reason))
        {
            throw new AgentContractViolationException(
                "work.snapshot.continue_readiness.reason", $"is not a defined reason: {Reason}");
        }
        // The boolean is a projection of the reason, never an independent claim:
        // a client must not be able to read "ready" beside a blocker.
        if (CanContinue != (Reason == WorkContinueReason.Ready))
        {
            throw new AgentContractViolationException(
                "work.snapshot.continue_readiness", "can_continue must agree with the typed reason");
        }
    }
}

public sealed record TaskSnapshotEntry
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    [JsonPropertyName("goal")]
    public string Goal { get; init; } = string.Empty;

    [JsonPropertyName("status")]
    public TaskSnapshotStatus Status { get; init; }

    /// <summary>This task's own anchor revision; never compared across tasks.</summary>
    [JsonPropertyName("anchor_revision")]
    public ulong AnchorRevision { get; init; }

    [JsonPropertyName("tool_requirement_revision")]
    public ulong ToolRequirementRevision { get; init; }

    [JsonPropertyName("tool_requirement_count")]
    public uint ToolRequirementCount { get; init; }
}

public sealed record FocusSnapshot
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    [JsonPropertyName("goal")]
    public string Goal { get; init; } = string.Empty;

    [JsonPropertyName("anchor_revision")]
    public ulong AnchorRevision { get; init; }
}

/// <summary>Mirrors Rust <c>ApprovalRisk</c> (protocol): the gate's own
/// declared risk for one pending approval — an operator-facing fact, not a
/// permission.</summary>
public enum ApprovalRisk
{
    ReadOnly,
    WorkspaceWrite,
    ProcessExecution,
    ExternalRequest,
}

/// <summary>
/// One approval awaiting a decision. <see cref="Risk"/> is the gate's own
/// declared risk; <see cref="TargetSummary"/> is a bounded operator display
/// projection of the call's structured arguments, <c>null</c> when the
/// arguments carry none of the well-known keys — the UI then shows
/// "unavailable" instead of guessing.
/// </summary>
public sealed record PendingApprovalSnapshot
{
    public const int MaxTargetSummaryChars = 256;

    [JsonPropertyName("request_id")]
    public string RequestId { get; init; } = string.Empty;

    [JsonPropertyName("call_name")]
    public string CallName { get; init; } = string.Empty;

    [JsonPropertyName("risk")]
    [JsonRequired]
    public ApprovalRisk Risk { get; init; }

    [JsonPropertyName("target_summary")]
    public string? TargetSummary { get; init; }

    public void Validate()
    {
        ContractText.ValidateOpaque("work.snapshot.approval.request_id", RequestId, WorkSubmitRequest.MaxClientRequestIdBytes);
        ContractText.ValidateIdentifier("work.snapshot.approval.call_name", CallName, WorkSnapshotResponse.MaxCallNameBytes);
        if (!Enum.IsDefined(typeof(ApprovalRisk), Risk))
        {
            throw new AgentContractViolationException(
                "work.snapshot.approval.risk", $"is not a defined approval risk: {Risk}");
        }
        if (TargetSummary is not null)
        {
            ContractText.ValidateText("work.snapshot.approval.target_summary", TargetSummary, MaxTargetSummaryChars);
        }
    }
}

/// <summary>
/// One consistent typed snapshot. <see cref="Watermark"/> is the durable event
/// sequence it reflects; a client whose stream is behind must treat
/// <see cref="ResyncRequired"/> as "rebuild from this snapshot", never splice.
/// PLATFORM-3: the snapshot names the run (<see cref="RunId"/>) and workspace
/// (<see cref="WorkspaceRoot"/>) that produced it, so a reconnecting client —
/// perhaps on a shared default endpoint — can tell whose facts it is reading.
/// </summary>
public sealed record WorkSnapshotResponse : IProtocolPayload
{
    public const int MaxTasks = 256;
    public const int MaxPendingApprovals = 16;
    /// Must match the Rust <c>MAX_SNAPSHOT_WORKSPACE_ROOT_BYTES</c> (4_096) exactly.
    public const int MaxWorkspaceRootBytes = 4096;
    /// Must match the Rust `MAX_SNAPSHOT_GOAL_CHARS` (200_000) exactly
    /// (R06): the host projects accepted goals verbatim, so a snapshot
    /// bound smaller than the submit bound would fault every reconnect for a
    /// legal long goal.
    public const int MaxGoalChars = 200_000;
    public const int MaxCallNameBytes = 128;

    [JsonPropertyName("run_started")]
    public bool RunStarted { get; init; }

    [JsonPropertyName("run_completed")]
    public bool RunCompleted { get; init; }

    [JsonPropertyName("watermark")]
    public ulong Watermark { get; init; }

    /// <summary>The run whose state this snapshot projects. A client that saw
    /// a different run id before reconnecting must rebuild instead of
    /// splicing.</summary>
    [JsonPropertyName("run_id")]
    public string RunId { get; init; } = string.Empty;

    /// <summary>The workspace root the answering host is bound to, in the
    /// host's canonical form when the path resolves. A client on a shared
    /// default endpoint verifies this is the workspace it meant.</summary>
    [JsonPropertyName("workspace_root")]
    public string WorkspaceRoot { get; init; } = string.Empty;

    [JsonPropertyName("focus")]
    public FocusSnapshot? Focus { get; init; }

    [JsonPropertyName("tasks")]
    public IReadOnlyList<TaskSnapshotEntry> Tasks { get; init; } = [];

    [JsonPropertyName("pending_approvals")]
    public IReadOnlyList<PendingApprovalSnapshot> PendingApprovals { get; init; } = [];

    [JsonPropertyName("resync_required")]
    public bool ResyncRequired { get; init; }

    /// <summary>Must match the Rust <c>MAX_SNAPSHOT_DEGRADED_RUNS</c> (64)
    /// exactly.</summary>
    public const int MaxDegradedRuns = 64;
    /// <summary>Must match the Rust <c>MAX_SNAPSHOT_DEGRADED_RUN_ID_BYTES</c>
    /// (128) exactly.</summary>
    public const int MaxDegradedRunIdBytes = 128;

    /// <summary>EXEC-6 (R2-02): the predecessor runs whose sealed references
    /// the last restore could not admit into this run's lineage. A
    /// re-obtainable, bounded named sample. Empty alone does not establish
    /// coverage; inspect the optional omitted-run count. Absent on older
    /// servers — decodes as empty.</summary>
    [JsonPropertyName("restore_evidence_degraded")]
    public IReadOnlyList<string> RestoreEvidenceDegraded { get; init; } = [];

    /// <summary>Typed restore roots omitted beyond the bounded candidate set.
    /// A null value means an older server does not report this coverage fact.</summary>
    [JsonPropertyName("restore_evidence_omitted_runs")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? RestoreEvidenceOmittedRuns { get; init; }

    /// <summary>F5: the run configuration actually in effect, so a headless
    /// client can answer "what is this host configured to do?" without a GUI.
    /// <c>null</c> on a server that does not report it.</summary>
    [JsonPropertyName("effective_config")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public WorkRunConfig? EffectiveConfig { get; init; }

    /// <summary>F5 (CTX-8): the engine's store-outage backpressure as last
    /// observed. <c>null</c> means the server does not report it;
    /// <c>Active == false</c> means a clean pass lifted it.</summary>
    [JsonPropertyName("store_backpressure")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public WorkStoreBackpressure? StoreBackpressure { get; init; }

    /// <summary>F5: whether the active task's retained directive can be
    /// continued right now, with the typed reason when it cannot.</summary>
    [JsonPropertyName("continue_readiness")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public WorkContinueReadiness? ContinueReadiness { get; init; }

    public void Validate()
    {
        // PLATFORM-3: the identity facts are mandatory — a snapshot that
        // cannot say which run and workspace produced it is not a valid
        // projection, because a reconnecting client cannot tell whose facts
        // it is reading.
        ProtocolIds.ValidateCanonical("work.snapshot.run_id", RunId);
        ContractText.ValidateOpaque(
            "work.snapshot.workspace_root", WorkspaceRoot, MaxWorkspaceRootBytes);
        if (RestoreEvidenceDegraded.Count > MaxDegradedRuns)
        {
            throw new AgentContractViolationException(
                "work.snapshot.restore_evidence_degraded",
                $"contains {RestoreEvidenceDegraded.Count} entries, above the {MaxDegradedRuns} entry bound");
        }
        foreach (var run in RestoreEvidenceDegraded)
        {
            ContractText.ValidateOpaque(
                "work.snapshot.restore_evidence_degraded", run, MaxDegradedRunIdBytes);
        }
        if (Tasks.Count > MaxTasks)
        {
            throw new AgentContractViolationException(
                "work.snapshot.tasks", $"contains {Tasks.Count} entries, above the {MaxTasks} entry bound");
        }
        if (PendingApprovals.Count > MaxPendingApprovals)
        {
            throw new AgentContractViolationException(
                "work.snapshot.pending_approvals",
                $"contains {PendingApprovals.Count} entries, above the {MaxPendingApprovals} entry bound");
        }
        foreach (var task in Tasks)
        {
            ContractText.ValidateText("work.snapshot.task.goal", task.Goal, MaxGoalChars);
            ContractText.ValidateTaskId("work.snapshot.task.task_id", task.TaskId);
        }
        foreach (var approval in PendingApprovals)
        {
            approval.Validate();
        }
        if (Focus is not null)
        {
            ContractText.ValidateText("work.snapshot.focus.goal", Focus.Goal, MaxGoalChars);
            ContractText.ValidateTaskId("work.snapshot.focus.task_id", Focus.TaskId);
        }
        EffectiveConfig?.Validate();
        StoreBackpressure?.Validate();
        ContinueReadiness?.Validate();
    }
}

// ---------------------------------------------------------------------------
// EXEC-8 (R2-09): cold completion lookup. Read-only and run-scoped; every
// answer is typed evidence, never a guess.
// ---------------------------------------------------------------------------

public sealed record WorkTaskCompletionRequest : IProtocolPayload
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    public void Validate()
    {
        ProtocolIds.ValidateCanonical("work.task_completion.task_id", TaskId);
    }
}

/// <summary>Mirrors Rust <c>WorkCompletionFact</c>: tagged snake_case via the
/// "kind" discriminator.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "kind")]
[JsonDerivedType(typeof(WorkCompletionFactHot), "hot")]
[JsonDerivedType(typeof(WorkCompletionFactRetired), "retired")]
[JsonDerivedType(typeof(WorkCompletionFactBeyondJournalWindow), "beyond_journal_window")]
[JsonDerivedType(typeof(WorkCompletionFactUnknown), "unknown")]
public abstract record WorkCompletionFact
{
    public void Validate()
    {
        if (this is WorkCompletionFactRetired retired)
        {
            retired.Validate();
        }
    }
}

public sealed record WorkCompletionFactHot : WorkCompletionFact;

public sealed record WorkCompletionFactRetired : WorkCompletionFact
{
    /// <summary>Must match the Rust <c>MAX_COMPLETION_SUMMARY_CHARS</c>
    /// (2_000) exactly.</summary>
    public const int MaxSummaryChars = 2_000;
    /// <summary>Must match the Rust <c>MAX_COMPLETION_ARTIFACTS</c> (32)
    /// plus the one raw-evidence ref exactly.</summary>
    public const int MaxArtifacts = 33;
    /// <summary>Must match the Rust <c>MAX_COMPLETION_REF_CHARS</c> (256)
    /// exactly.</summary>
    public const int MaxArtifactRefChars = 256;
    /// <summary>Must match the Rust <c>MAX_COMPLETION_DIGEST_CHARS</c> (128)
    /// exactly.</summary>
    public const int MaxDigestChars = 128;

    [JsonPropertyName("summary")]
    public string Summary { get; init; } = string.Empty;

    [JsonPropertyName("anchor_revision")]
    public ulong AnchorRevision { get; init; }

    [JsonPropertyName("artifacts")]
    public IReadOnlyList<string> Artifacts { get; init; } = [];

    [JsonPropertyName("final_output_digest")]
    public string? FinalOutputDigest { get; init; }

    public new void Validate()
    {
        ContractText.ValidateText("work.task_completion.summary", Summary, MaxSummaryChars);
        if (Artifacts.Count > MaxArtifacts)
        {
            throw new AgentContractViolationException(
                "work.task_completion.artifacts",
                $"carries {Artifacts.Count} references, above the {MaxArtifacts} bound");
        }
        foreach (var artifact in Artifacts)
        {
            ContractText.ValidateText(
                "work.task_completion.artifact", artifact, MaxArtifactRefChars);
        }
        if (FinalOutputDigest is not null)
        {
            ContractText.ValidateText(
                "work.task_completion.final_output_digest", FinalOutputDigest, MaxDigestChars);
        }
    }
}

public sealed record WorkCompletionFactBeyondJournalWindow : WorkCompletionFact;

public sealed record WorkCompletionFactUnknown : WorkCompletionFact;

public sealed record WorkTaskCompletionResponse : IProtocolPayload
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    [JsonPropertyName("fact")]
    public WorkCompletionFact Fact { get; init; } = new WorkCompletionFactUnknown();

    public void Validate()
    {
        ProtocolIds.ValidateCanonical("work.task_completion.task_id", TaskId);
        Fact.Validate();
    }
}

public sealed record WorkSubscribeRequest : IProtocolPayload
{
    /// <summary>The most recent durable sequence a subscribe may replay from;
    /// older cursors get <c>resync_required</c> instead of a replay.</summary>
    [JsonPropertyName("replay_after_seq")]
    public ulong? ReplayAfterSeq { get; init; }

    public const ulong MaxReplayWindowEvents = 4_096;

    public void Validate()
    {
    }
}

public sealed record WorkSubscribeResponse : IProtocolPayload
{
    [JsonPropertyName("watermark")]
    public ulong Watermark { get; init; }

    [JsonPropertyName("resync_required")]
    public bool ResyncRequired { get; init; }

    public void Validate()
    {
    }
}

/// <summary>
/// One forwarded runtime event envelope, mirroring the kernel's
/// <c>agent_contracts::RuntimeEventEnvelope</c> (N3/F06 client half):
/// run id, the durable journal cursor and the event itself, forwarded
/// verbatim — the host never rewrites events.
/// </summary>
/// <remarks>
/// The event body is deliberately kept as a raw JSON element: the client
/// routes and bounds events by their <c>type</c> tag (serde
/// <c>tag = "type", rename_all = "snake_case"</c>), it does not interpret
/// kernel payloads — the typed view of run state is the snapshot's job, not
/// a second event algebra to keep in drift-sync. Unknown envelope FIELDS are
/// tolerated exactly like the Rust side (the kernel's
/// <c>RuntimeEventEnvelope</c> derives serde without
/// <c>deny_unknown_fields</c>); the notification wrapper around it stays
/// deny-strict.
/// </remarks>
[JsonUnmappedMemberHandling(JsonUnmappedMemberHandling.Skip)]
public sealed record RuntimeEventEnvelope
{
    /// <summary>Canonical run id (Rust <c>RunId</c>: a bare UUID).</summary>
    [JsonPropertyName("run_id")]
    public string RunId { get; init; } = string.Empty;

    /// <summary>Cursor in the durable event journal. Journaled events are
    /// contiguous from 1; <c>model_delta</c> and <c>model_retrying</c> are
    /// live-only and repeat the cursor of the preceding durable event.</summary>
    [JsonPropertyName("seq")]
    public ulong Seq { get; init; }

    [JsonPropertyName("timestamp_ms")]
    public ulong TimestampMs { get; init; }

    /// <summary>The type-tagged event object, verbatim.</summary>
    [JsonPropertyName("event")]
    public JsonElement Event { get; init; }

    /// <summary>The event's snake_case type tag (empty when the frame is
    /// malformed; <see cref="Validate"/> refuses that shape). A derived
    /// read — never a wire field.</summary>
    [JsonIgnore]
    public string EventType =>
        Event.ValueKind == JsonValueKind.Object
        && Event.TryGetProperty("type", out var tag)
        && tag.ValueKind == JsonValueKind.String
            ? tag.GetString() ?? string.Empty
            : string.Empty;

    /// <summary>
    /// The two events the kernel documents as live-only
    /// (<c>model_delta</c>, <c>model_retrying</c>): they advance nothing
    /// durably and carry newest-wins progress. Every other event type —
    /// including every approval-relevant and terminal lifecycle fact — is
    /// durable by default (fail closed).
    /// </summary>
    [JsonIgnore]
    public bool IsLiveOnlyProgress => EventType is "model_delta" or "model_retrying";

    public void Validate()
    {
        ProtocolIds.ValidateCanonical("work.event.envelope.run_id", RunId);
        if (Event.ValueKind != JsonValueKind.Object)
        {
            throw new AgentContractViolationException(
                "work.event.envelope.event", "must be a type-tagged object");
        }
        if (EventType.Length == 0)
        {
            throw new AgentContractViolationException(
                "work.event.envelope.event.type", "must be a non-empty string tag");
        }
    }

    /// <summary>PLATFORM-4: one model round's usage facts exactly as the
    /// kernel typed them, read straight off the raw event element — the SDK
    /// stays a single event algebra away from drift, but cost facts should
    /// not force the GUI to parse JSON strings.</summary>
    public readonly record struct ModelUsageFact(
        ulong InputTokens,
        ulong OutputTokens,
        ulong CachedInputTokens,
        uint Attempts,
        uint Retries,
        string UsageIdentity,
        ulong? CacheWriteInputTokens = null,
        ulong? CacheMissInputTokens = null,
        string Role = "main")
    {
        /// <summary>True only when the identity says the counters are
        /// provider-observed (or the role made no call, so zero is a fact).
        /// Estimated/unknown counts must never be summed as observed
        /// consumption.</summary>
        public bool IsObserved => UsageIdentity == "observed";

        /// <summary>True when the outcome is genuinely undetermined.</summary>
        public bool IsIndeterminate => UsageIdentity == "unknown";
    }

    /// <summary>Reads the usage facts off a <c>model_used</c> event.
    /// Returns false for every other event type — that is a fact about the
    /// event, never about consumption. COST-6: the cache-write and
    /// cache-miss counters come from the typed <c>usage</c> report and stay
    /// <c>null</c> when the provider did not report them (never zero).</summary>
    public bool TryGetModelUsage(out ModelUsageFact fact)
    {
        fact = default;
        if (EventType != "model_used" || Event.ValueKind != JsonValueKind.Object)
        {
            return false;
        }
        ulong U64(string name) =>
            Event.TryGetProperty(name, out var element) && element.TryGetUInt64(out var value)
                ? value
                : 0;
        ulong? NestedU64(string name) =>
            Event.TryGetProperty("usage", out var usage)
            && usage.ValueKind == JsonValueKind.Object
            && usage.TryGetProperty(name, out var element)
            && element.TryGetUInt64(out var value)
                ? value
                : null;
        var identity = Event.TryGetProperty("usage_identity", out var id)
            && id.ValueKind == JsonValueKind.String
                ? id.GetString() ?? "unknown"
                : "unknown";
        var role = Event.TryGetProperty("role", out var roleElement)
            && roleElement.ValueKind == JsonValueKind.String
                ? roleElement.GetString() ?? "main"
                : "main";
        fact = new ModelUsageFact(
            U64("input_tokens"),
            U64("output_tokens"),
            U64("cached_input_tokens"),
            Event.TryGetProperty("attempts", out var attempts) && attempts.TryGetUInt32(out var a)
                ? a
                : 0,
            Event.TryGetProperty("retries", out var retries) && retries.TryGetUInt32(out var r)
                ? r
                : 0,
            identity,
            NestedU64("cache_write_input_tokens"),
            NestedU64("cache_miss_input_tokens"),
            role);
        return true;
    }
}

/// <summary>
/// One durable event forwarded to a subscribed session (the work/event
/// notification route), mirroring Rust
/// <c>agent-platform-protocol::work::WorkEventNotification</c>:
/// <c>{ "envelope": &lt;RuntimeEventEnvelope&gt; }</c>.
/// </summary>
public sealed record WorkEventNotification : IProtocolPayload
{
    [JsonPropertyName("envelope")]
    public RuntimeEventEnvelope Envelope { get; init; } = new();

    /// <summary>Queue-pressure classification derived from the event type:
    /// live-only progress may be shed under load; durable facts may not.
    /// A derived read — never a wire field.</summary>
    [JsonIgnore]
    public bool IsLiveOnlyProgress => Envelope.IsLiveOnlyProgress;

    /// <summary>The event's snake_case type tag — the classification key for
    /// queue shedding and the consumer's first-level dispatch key. A derived
    /// read — never a wire field.</summary>
    [JsonIgnore]
    public string EventType => Envelope.EventType;

    public void Validate() => Envelope.Validate();
}

/// <summary>Rust derives serde without rename_all: wire values are "Allow"/"Deny".</summary>
[JsonConverter(typeof(ApprovalDecisionConverter))]
public enum ApprovalDecision
{
    Allow,
    Deny,
}

public sealed record ApprovalRespondRequest : IProtocolPayload
{
    [JsonPropertyName("request_id")]
    public string RequestId { get; init; } = string.Empty;

    [JsonPropertyName("decision")]
    public ApprovalDecision Decision { get; init; }

    public void Validate() =>
        ContractText.ValidateOpaque("approval.respond.request_id", RequestId, WorkSubmitRequest.MaxClientRequestIdBytes);
}

public enum ApprovalRespondOutcome
{
    /// <summary>The pending waiter received this decision.</summary>
    Delivered,

    /// <summary>Already answered, expired or unknown: the current fact, not
    /// an error and not permission to retry blindly.</summary>
    NoLongerPending,
}

public sealed record ApprovalRespondResponse : IProtocolPayload
{
    [JsonPropertyName("outcome")]
    public ApprovalRespondOutcome Outcome { get; init; }

    public void Validate()
    {
    }
}

// ---------------------------------------------------------------------------
// B3 read-only routes: task detail / change journal / artifact bytes /
// context summary. All four are run-scoped reads (Envelope.cs routes) — they
// never start a model round, never mutate state and never consult Core's
// approval gate. The Rust side mirrors the workspace journal; bytes travel
// base64 because artifacts are binary-safe and the wire is JSON.
// ---------------------------------------------------------------------------

/// <summary>One task's full anchor card (B3).</summary>
public sealed record WorkTaskDetailRequest : IProtocolPayload
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    public void Validate() =>
        ContractText.ValidateTaskId("work.task_detail.task_id", TaskId);
}

/// <summary>Rust <c>TaskAnchorView</c>: the bounded prompt projection of a
/// task anchor (plan/acceptance/open loops). Not an authority surface.</summary>
public sealed record TaskAnchorView
{
    [JsonPropertyName("revision")]
    public ulong Revision { get; init; }

    [JsonPropertyName("original_goal")]
    public string OriginalGoal { get; init; } = string.Empty;

    [JsonPropertyName("current_interpretation")]
    public string CurrentInterpretation { get; init; } = string.Empty;

    [JsonPropertyName("constraints")]
    public IReadOnlyList<string> Constraints { get; init; } = [];

    [JsonPropertyName("acceptance_criteria")]
    public IReadOnlyList<string> AcceptanceCriteria { get; init; } = [];

    [JsonPropertyName("plan_progress")]
    public IReadOnlyList<string> PlanProgress { get; init; } = [];

    [JsonPropertyName("open_loops")]
    public IReadOnlyList<string> OpenLoops { get; init; } = [];

    [JsonPropertyName("next_action")]
    public string NextAction { get; init; } = string.Empty;
}

public sealed record WorkTaskDetailResponse : IProtocolPayload
{
    [JsonPropertyName("task_id")]
    public string TaskId { get; init; } = string.Empty;

    [JsonPropertyName("goal")]
    public string Goal { get; init; } = string.Empty;

    [JsonPropertyName("status")]
    public TaskSnapshotStatus Status { get; init; }

    [JsonPropertyName("anchor_revision")]
    public ulong AnchorRevision { get; init; }

    [JsonPropertyName("anchor")]
    public TaskAnchorView Anchor { get; init; } = new();

    public void Validate()
    {
        ContractText.ValidateTaskId("work.task_detail.task_id", TaskId);
        ContractText.ValidateText("work.task_detail.goal", Goal, WorkSnapshotResponse.MaxGoalChars);
    }
}

// ---------------------------------------------------------------------------
// PLATFORM-1 (F06): the exact-request submission receipt query. Run-scoped and
// read-only: it never starts a turn and never mutates state. The caller names
// its own client_request_id (never a goal-text match) and may name its own
// payload digest so the host can distinguish "this exact request" from "a
// different payload holding this id".
// ---------------------------------------------------------------------------

/// <summary>What the host's bounded, process-lifetime ledger can testify about
/// one client_request_id. Every value is a fact about evidence —
/// <c>Unknown</c> and <c>Expired</c> prove nothing in either direction, so a
/// caller must never read them as "not executed" nor auto-resend.</summary>
public enum WorkSubmitResultDisposition
{
    Accepted,
    AlreadyAccepted,
    KnownRejected,
    Unknown,
    Expired,
}

public static class WorkSubmitResultDispositionExtensions
{
    /// <summary>Does this disposition establish that the exact request was
    /// admitted?</summary>
    public static bool IsAdmitted(this WorkSubmitResultDisposition disposition) =>
        disposition is WorkSubmitResultDisposition.Accepted
            or WorkSubmitResultDisposition.AlreadyAccepted;

    /// <summary>Does this disposition leave the outcome genuinely
    /// undetermined?</summary>
    public static bool IsIndeterminate(this WorkSubmitResultDisposition disposition) =>
        disposition is WorkSubmitResultDisposition.Unknown
            or WorkSubmitResultDisposition.Expired;
}

public sealed record WorkSubmitResultRequest : IProtocolPayload
{
    [JsonPropertyName("client_request_id")]
    public string ClientRequestId { get; init; } = string.Empty;

    /// <summary>Optional comparison token over the caller's own payload,
    /// produced by <see cref="SubmitPayloadDigest"/>. It is never authority
    /// and the host never echoes goal text back.</summary>
    [JsonPropertyName("payload_digest")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? PayloadDigest { get; init; }

    public const int MaxClientRequestIdBytes = 128;
    public const int MaxPayloadDigestBytes = 128;

    public void Validate()
    {
        ContractText.ValidateOpaque("work.submit_result.client_request_id", ClientRequestId, MaxClientRequestIdBytes);
        if (PayloadDigest is not null)
        {
            ContractText.ValidateOpaque("work.submit_result.payload_digest", PayloadDigest, MaxPayloadDigestBytes);
        }
    }
}

public sealed record WorkSubmitResultResponse : IProtocolPayload
{
    /// <summary>The run whose ledger answered. A client that reconnected to a
    /// different run must re-query instead of trusting a stale answer.</summary>
    [JsonPropertyName("run_id")]
    public string RunId { get; init; } = string.Empty;

    [JsonPropertyName("client_request_id")]
    public string ClientRequestId { get; init; } = string.Empty;

    [JsonPropertyName("disposition")]
    public WorkSubmitResultDisposition Disposition { get; init; }

    [JsonPropertyName("task_id")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? TaskId { get; init; }

    /// <summary>Present only on a conflict: the digest the id was originally
    /// admitted for, so the client can show "same id, different content"
    /// without shipping the old goal text.</summary>
    [JsonPropertyName("accepted_payload_digest")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? AcceptedPayloadDigest { get; init; }

    public void Validate()
    {
        ContractText.ValidateOpaque("work.submit_result.client_request_id", ClientRequestId, WorkSubmitResultRequest.MaxClientRequestIdBytes);
        ProtocolIds.ValidateCanonical("work.submit_result.run_id", RunId);
        switch (Disposition)
        {
            case WorkSubmitResultDisposition.Accepted:
            case WorkSubmitResultDisposition.AlreadyAccepted:
            case WorkSubmitResultDisposition.KnownRejected:
                if (TaskId is null)
                {
                    throw new AgentContractViolationException(
                        "work.submit_result.task_id", "a recorded disposition must name its task");
                }
                ContractText.ValidateTaskId("work.submit_result.task_id", TaskId);
                break;
            case WorkSubmitResultDisposition.Unknown:
            case WorkSubmitResultDisposition.Expired:
                if (TaskId is not null)
                {
                    throw new AgentContractViolationException(
                        "work.submit_result.task_id", "an indeterminate disposition must not name a task");
                }
                break;
            default:
                throw new AgentContractViolationException(
                    "work.submit_result.disposition", "unknown disposition value");
        }

        if (Disposition == WorkSubmitResultDisposition.KnownRejected)
        {
            ContractText.ValidateOpaque(
                "work.submit_result.accepted_payload_digest",
                AcceptedPayloadDigest ?? string.Empty,
                WorkSubmitResultRequest.MaxPayloadDigestBytes);
        }
        else if (AcceptedPayloadDigest is not null)
        {
            throw new AgentContractViolationException(
                "work.submit_result.accepted_payload_digest",
                "only a rejected conflict carries the recorded payload digest");
        }
    }
}

/// <summary>Mirrors the host's submission payload digest so a .NET client can
/// name its own payload in an exact-request query. Domain-separated SHA-256
/// over <c>DOMAIN || 0x00 || utf8(goal)</c>, lowercase hex — byte-identical to
/// the Rust <c>submission_payload_digest</c>.</summary>
public static class SubmitPayloadDigest
{
    public const string Domain = "focus-agent.platform.work.submit-payload.v1";

    public static string Compute(string goal)
    {
        using var hasher = System.Security.Cryptography.SHA256.Create();
        var domain = System.Text.Encoding.UTF8.GetBytes(Domain);
        var payload = System.Text.Encoding.UTF8.GetBytes(goal);
        var buffer = new byte[domain.Length + 1 + payload.Length];
        domain.CopyTo(buffer, 0);
        buffer[domain.Length] = 0;
        payload.CopyTo(buffer, domain.Length + 1);
        var digest = hasher.ComputeHash(buffer);
        return Convert.ToHexStringLower(digest);
    }
}

/// <summary>Wire mirror of the workspace change journal (B3). A single record
/// carries one transaction's journaled phase; the journal's internal
/// <c>old_content</c> capture never travels.</summary>
public enum ChangeSummaryKind
{
    MutationPrepared,
    MutationCommitted,
    MutationRolledBack,
    DirectoryPrepared,
    DirectoryCommitted,
    DirectoryRolledBack,
}

[JsonConverter(typeof(ChangeSummaryConverter))]
public sealed record ChangeSummary
{
    public ChangeSummaryKind Kind { get; init; }

    public string TxId { get; init; } = string.Empty;

    public ulong TimestampMs { get; init; }

    public string? Tool { get; init; }

    public string? Path { get; init; }

    public string? Action { get; init; }

    public ulong BytesBefore { get; init; }

    public ulong BytesAfter { get; init; }

    public string? BeforeHash { get; init; }

    public string? AfterHash { get; init; }

    /// <summary>Run-scoped artifact reference to the captured before-body
    /// (PLATFORM-2); readable via the paged artifact route. Null when the
    /// journal captured no content.</summary>
    public string? OldContentArtifact { get; init; }

    public string? Reason { get; init; }

    public string? EntryIdentity { get; init; }
}

/// <summary>Rust serde <c>tag = "kind", rename_all = "snake_case"</c>: reads
/// strictly (unknown fields on a variant are rejected), the internal
/// <c>old_content</c> is never accepted from or written to the wire.</summary>
internal sealed class ChangeSummaryConverter : JsonConverter<ChangeSummary>
{
    private static readonly string[] PreparedFields =
        ["tx_id", "timestamp_ms", "tool", "path", "action", "bytes_before", "bytes_after", "before_hash", "after_hash", "old_content_artifact"];
    private static readonly string[] CommittedFields = ["tx_id", "timestamp_ms"];
    private static readonly string[] RolledBackFields = ["tx_id", "timestamp_ms", "reason"];
    private static readonly string[] DirectoryPreparedFields = ["tx_id", "timestamp_ms", "tool", "path"];
    private static readonly string[] DirectoryCommittedFields = ["tx_id", "timestamp_ms", "entry_identity"];
    private static readonly string[] DirectoryRolledBackFields = ["tx_id", "timestamp_ms", "reason"];

    public override ChangeSummary Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)
    {
        using var document = JsonDocument.ParseValue(ref reader);
        var root = document.RootElement;
        if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("kind", out var kind))
        {
            throw new JsonException("change summary must be a kind-tagged object");
        }
        var (name, fields) = kind.GetString() switch
        {
            "mutation_prepared" => ("mutation_prepared", PreparedFields),
            "mutation_committed" => ("mutation_committed", CommittedFields),
            "mutation_rolled_back" => ("mutation_rolled_back", RolledBackFields),
            "directory_prepared" => ("directory_prepared", DirectoryPreparedFields),
            "directory_committed" => ("directory_committed", DirectoryCommittedFields),
            "directory_rolled_back" => ("directory_rolled_back", DirectoryRolledBackFields),
            var other => throw new JsonException($"unknown change summary kind '{other}'"),
        };
        foreach (var property in root.EnumerateObject())
        {
            if (property.Name != "kind" && !fields.Contains(property.Name))
            {
                throw new JsonException(
                    $"change summary '{name}' carries unknown field '{property.Name}': {root.GetRawText()}");
            }
        }
        string Required(string field) =>
            root.TryGetProperty(field, out var element) && element.ValueKind == JsonValueKind.String
                ? element.GetString()!
                : throw new JsonException($"change summary '{name}' requires string {field}");
        ulong RequiredU64(string field) =>
            root.TryGetProperty(field, out var element) && element.TryGetUInt64(out var value)
                ? value
                : throw new JsonException($"change summary '{name}' requires u64 {field}");
        var txId = Required("tx_id");
        var timestampMs = RequiredU64("timestamp_ms");
        return new ChangeSummary
        {
            Kind = name switch
            {
                "mutation_prepared" => ChangeSummaryKind.MutationPrepared,
                "mutation_committed" => ChangeSummaryKind.MutationCommitted,
                "mutation_rolled_back" => ChangeSummaryKind.MutationRolledBack,
                "directory_prepared" => ChangeSummaryKind.DirectoryPrepared,
                "directory_committed" => ChangeSummaryKind.DirectoryCommitted,
                _ => ChangeSummaryKind.DirectoryRolledBack,
            },
            TxId = txId,
            TimestampMs = timestampMs,
            Tool = root.TryGetProperty("tool", out var tool) && tool.ValueKind == JsonValueKind.String ? tool.GetString() : null,
            Path = root.TryGetProperty("path", out var path) && path.ValueKind == JsonValueKind.String ? path.GetString() : null,
            Action = root.TryGetProperty("action", out var action) && action.ValueKind == JsonValueKind.String ? action.GetString() : null,
            BytesBefore = root.TryGetProperty("bytes_before", out var bb) && bb.TryGetUInt64(out var bbv) ? bbv : 0,
            BytesAfter = root.TryGetProperty("bytes_after", out var ba) && ba.TryGetUInt64(out var bav) ? bav : 0,
            BeforeHash = root.TryGetProperty("before_hash", out var bh) && bh.ValueKind == JsonValueKind.String ? bh.GetString() : null,
            AfterHash = root.TryGetProperty("after_hash", out var ah) && ah.ValueKind == JsonValueKind.String ? ah.GetString() : null,
            OldContentArtifact = root.TryGetProperty("old_content_artifact", out var oca) && oca.ValueKind == JsonValueKind.String ? oca.GetString() : null,
            Reason = root.TryGetProperty("reason", out var reason) && reason.ValueKind == JsonValueKind.String ? reason.GetString() : null,
            EntryIdentity = root.TryGetProperty("entry_identity", out var identity) && identity.ValueKind == JsonValueKind.String ? identity.GetString() : null,
        };
    }

    public override void Write(Utf8JsonWriter writer, ChangeSummary value, JsonSerializerOptions options)
    {
        writer.WriteStartObject();
        writer.WriteString("kind", value.Kind switch
        {
            ChangeSummaryKind.MutationPrepared => "mutation_prepared",
            ChangeSummaryKind.MutationCommitted => "mutation_committed",
            ChangeSummaryKind.MutationRolledBack => "mutation_rolled_back",
            ChangeSummaryKind.DirectoryPrepared => "directory_prepared",
            ChangeSummaryKind.DirectoryCommitted => "directory_committed",
            _ => "directory_rolled_back",
        });
        writer.WriteString("tx_id", value.TxId);
        writer.WriteNumber("timestamp_ms", value.TimestampMs);
        switch (value.Kind)
        {
            case ChangeSummaryKind.MutationPrepared:
                writer.WriteString("tool", value.Tool);
                writer.WriteString("path", value.Path);
                writer.WriteString("action", value.Action);
                writer.WriteNumber("bytes_before", value.BytesBefore);
                writer.WriteNumber("bytes_after", value.BytesAfter);
                writer.WriteString("before_hash", value.BeforeHash);
                writer.WriteString("after_hash", value.AfterHash);
                if (value.OldContentArtifact is { } oldArtifact)
                {
                    writer.WriteString("old_content_artifact", oldArtifact);
                }
                break;
            case ChangeSummaryKind.MutationRolledBack:
                writer.WriteString("reason", value.Reason);
                break;
            case ChangeSummaryKind.DirectoryPrepared:
                writer.WriteString("tool", value.Tool);
                writer.WriteString("path", value.Path);
                break;
            case ChangeSummaryKind.DirectoryCommitted:
                writer.WriteString("entry_identity", value.EntryIdentity);
                break;
            case ChangeSummaryKind.DirectoryRolledBack:
                writer.WriteString("reason", value.Reason);
                break;
            case ChangeSummaryKind.MutationCommitted:
                break;
        }
        writer.WriteEndObject();
    }
}

public sealed record WorkChangesRequest : IProtocolPayload
{
    public const int MaxChangesLimit = 256;
    public const int MaxTxIdBytes = 64;

    [JsonPropertyName("limit")]
    public int? Limit { get; init; }

    [JsonPropertyName("after_tx")]
    public string? AfterTx { get; init; }

    public void Validate()
    {
        if (Limit is { } limit && (limit is <= 0 or > MaxChangesLimit))
        {
            throw new AgentContractViolationException("work.changes.limit", $"must be in 1..={MaxChangesLimit}");
        }
        if (AfterTx is { } afterTx)
        {
            ContractText.ValidateOpaque("work.changes.after_tx", afterTx, MaxTxIdBytes);
        }
    }
}

public sealed record WorkChangesResponse : IProtocolPayload
{
    [JsonPropertyName("changes")]
    public IReadOnlyList<ChangeSummary> Changes { get; init; } = [];

    public void Validate()
    {
        if (Changes.Count > WorkChangesRequest.MaxChangesLimit)
        {
            throw new AgentContractViolationException(
                "work.changes.changes",
                $"contains {Changes.Count} entries, above the {WorkChangesRequest.MaxChangesLimit} entry bound");
        }
        if (Changes.Any(c => string.IsNullOrEmpty(c.TxId)))
        {
            throw new AgentContractViolationException("work.changes.tx_id", "must not be empty");
        }
        foreach (var change in Changes)
        {
            // PLATFORM-2: the before-body artifact reference must stay within
            // the same bound the artifact route validates (Rust 256).
            if (change.OldContentArtifact is { } reference)
            {
                ContractText.ValidateOpaque("work.changes.old_content_artifact", reference, 256);
            }
        }
    }
}

public sealed record WorkArtifactRequest : IProtocolPayload
{
    public const uint MaxArtifactReadBytes = 64 * 1024;

    [JsonPropertyName("reference")]
    public string Reference { get; init; } = string.Empty;

    [JsonPropertyName("max_bytes")]
    public uint? MaxBytes { get; init; }

    /// <summary>PLATFORM-2 (F08): byte position where this read starts.
    /// Absent/0 reads from the beginning (the historical prefix read).</summary>
    [JsonPropertyName("offset")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? Offset { get; init; }

    public void Validate()
    {
        ContractText.ValidateOpaque("work.artifact.reference", Reference, 256);
        if (MaxBytes is { } max && (max is 0 or > MaxArtifactReadBytes))
        {
            throw new AgentContractViolationException(
                "work.artifact.max_bytes", $"must be in 1..={MaxArtifactReadBytes}");
        }
    }
}

public sealed record WorkArtifactResponse : IProtocolPayload
{
    [JsonPropertyName("reference")]
    public string Reference { get; init; } = string.Empty;

    [JsonPropertyName("size_bytes")]
    public ulong SizeBytes { get; init; }

    /// <summary>Byte position where <see cref="ContentBase64"/> starts
    /// (0 for the historical prefix read).</summary>
    [JsonPropertyName("offset")]
    public ulong Offset { get; init; }

    /// <summary>True only when there are more bytes beyond this window.</summary>
    [JsonPropertyName("truncated")]
    public bool Truncated { get; init; }

    /// <summary>The next byte position to read, present exactly when
    /// <see cref="Truncated"/> is true; an eof page carries no cursor.</summary>
    [JsonPropertyName("next_offset")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ulong? NextOffset { get; init; }

    [JsonPropertyName("content_base64")]
    public string ContentBase64 { get; init; } = string.Empty;

    public void Validate()
    {
        ContractText.ValidateOpaque("work.artifact.reference", Reference, 256);
        byte[] decoded;
        try
        {
            decoded = Convert.FromBase64String(ContentBase64);
        }
        catch (Exception error) when (error is FormatException or ArgumentNullException)
        {
            throw new AgentContractViolationException("work.artifact.content_base64", "is not valid base64");
        }
        var decodedLength = (ulong)decoded.LongLength;
        if (Offset > SizeBytes || decodedLength > SizeBytes - Offset)
        {
            throw new AgentContractViolationException(
                "work.artifact.size_bytes",
                $"window of {decodedLength} bytes at offset {Offset} does not fit the artifact of {SizeBytes} bytes");
        }
        var end = Offset + decodedLength;
        if (Truncated != (NextOffset is not null))
        {
            throw new AgentContractViolationException(
                "work.artifact.next_offset",
                "the continuation cursor must be present exactly when the window is truncated");
        }
        if (Truncated)
        {
            if (NextOffset != end || end >= SizeBytes)
            {
                throw new AgentContractViolationException(
                    "work.artifact.next_offset",
                    $"must point at the first unread byte ({end}) of a window that ends before {SizeBytes}");
            }
        }
        else if (end != SizeBytes)
        {
            throw new AgentContractViolationException(
                "work.artifact.size_bytes",
                $"a non-truncated window must reach the end of the artifact ({SizeBytes}), not {end}");
        }
    }
}

public sealed record WorkContextRequest : IProtocolPayload
{
    public const int MaxContextItems = 512;

    [JsonPropertyName("limit")]
    public uint? Limit { get; init; }

    public void Validate()
    {
        if (Limit is { } limit && (limit is 0 or > MaxContextItems))
        {
            throw new AgentContractViolationException("work.context.limit", $"must be in 1..={MaxContextItems}");
        }
    }
}

/// <summary>Mirror of <c>agent_contracts::ContextItemSummary</c>. The
/// type-tagged dimensions (<c>kind</c>, <c>scope</c>, <c>attention</c>,
/// <c>semantic</c>) stay raw JSON elements exactly like the runtime event
/// body: the client routes and bounds context by what it already knows, it
/// never re-interprets engine internals.</summary>
public sealed record ContextItemSummary
{
    [JsonPropertyName("id")]
    public string Id { get; init; } = string.Empty;

    [JsonPropertyName("kind")]
    public JsonElement Kind { get; init; }

    [JsonPropertyName("scope")]
    public JsonElement Scope { get; init; }

    [JsonPropertyName("scope_id")]
    public string? ScopeId { get; init; }

    [JsonPropertyName("attention")]
    public JsonElement Attention { get; init; }

    [JsonPropertyName("semantic")]
    public JsonElement Semantic { get; init; }

    [JsonPropertyName("importance")]
    public double Importance { get; init; }

    [JsonPropertyName("relevance")]
    public double Relevance { get; init; }

    [JsonPropertyName("created_tick")]
    public ulong CreatedTick { get; init; }

    [JsonPropertyName("created_turn")]
    public ulong CreatedTurn { get; init; }

    [JsonPropertyName("last_access_turn")]
    public ulong LastAccessTurn { get; init; }

    [JsonPropertyName("last_selected_turn")]
    public ulong? LastSelectedTurn { get; init; }

    [JsonPropertyName("access_count")]
    public uint AccessCount { get; init; }

    [JsonPropertyName("dependencies")]
    public IReadOnlyList<string> Dependencies { get; init; } = [];

    [JsonPropertyName("keep_alive")]
    public bool KeepAlive { get; init; }

    [JsonPropertyName("lease_until_turn")]
    public ulong? LeaseUntilTurn { get; init; }

    [JsonPropertyName("source")]
    public string? Source { get; init; }

    /// <summary>PLATFORM-2: where the body lives right now — resident /
    /// warm / cold / external. Legacy servers omit the field.</summary>
    [JsonPropertyName("residency")]
    public string? Residency { get; init; }

    /// <summary>PLATFORM-2: the body went into the most recent materialized
    /// surface of the current turn ("actually sent").</summary>
    [JsonPropertyName("selected_current_turn")]
    public bool? SelectedCurrentTurn { get; init; }
}

public sealed record WorkContextResponse : IProtocolPayload
{
    [JsonPropertyName("items")]
    public IReadOnlyList<ContextItemSummary> Items { get; init; } = [];

    public void Validate()
    {
        if (Items.Count > WorkContextRequest.MaxContextItems)
        {
            throw new AgentContractViolationException(
                "work.context.items",
                $"contains {Items.Count} entries, above the {WorkContextRequest.MaxContextItems} entry bound");
        }
        if (Items.Any(item => string.IsNullOrEmpty(item.Id)))
        {
            throw new AgentContractViolationException("work.context.items.id", "must not be empty");
        }
    }
}
