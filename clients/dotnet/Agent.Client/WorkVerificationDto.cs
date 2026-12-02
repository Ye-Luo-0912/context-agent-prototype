using System.Text.Json.Serialization;

namespace FocusAgent.Client;

public enum WorkVerificationRole { Unbound, Requested, Supplementary, Conditional, Withdrawn }
public enum WorkVerificationState { NotRun, Pending, Current, Stale, Failed }
public enum WorkVerificationSource { Unconfirmed, MatchesObservedInputs, SourceChanged }

public sealed record WorkVerificationCounts
{
    [JsonPropertyName("collected")] public required uint Collected { get; init; }
    [JsonPropertyName("executed")] public required uint Executed { get; init; }
    [JsonPropertyName("skipped")] public required uint Skipped { get; init; }
    [JsonPropertyName("todo"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingDefault)]
    public uint Todo { get; init; }
    [JsonPropertyName("cancelled"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingDefault)]
    public uint Cancelled { get; init; }
}

public sealed record WorkVerificationCheck
{
    [JsonPropertyName("recipe_id")] public required string RecipeId { get; init; }
    [JsonPropertyName("revision")] public required string Revision { get; init; }
    [JsonPropertyName("role")] public required WorkVerificationRole Role { get; init; }
    [JsonPropertyName("state")] public required WorkVerificationState State { get; init; }
    [JsonPropertyName("source")] public required WorkVerificationSource Source { get; init; }
    [JsonPropertyName("source_digest")] public string? SourceDigest { get; init; }
    [JsonPropertyName("artifact")] public string? Artifact { get; init; }
    [JsonPropertyName("reported_selection")] public string? ReportedSelection { get; init; }
    [JsonPropertyName("reported_counts")] public WorkVerificationCounts? ReportedCounts { get; init; }
}

public sealed record WorkTaskVerificationResponse : IProtocolPayload
{
    [JsonPropertyName("task_id")] public required string TaskId { get; init; }
    [JsonPropertyName("directive_resolved")] public required bool DirectiveResolved { get; init; }
    [JsonPropertyName("checks")] public required IReadOnlyList<WorkVerificationCheck> Checks { get; init; }
    [JsonPropertyName("criteria")] public IReadOnlyList<WorkVerificationCriterion>? Criteria { get; init; }

    public void Validate()
    {
        const string field = "work.task_verification";
        ContractText.ValidateTaskId(field + ".task_id", TaskId);
        if (Checks is null || Checks.Count > 32)
        {
            throw new AgentContractViolationException(field, "invalid check count");
        }
        if (Criteria is { } criteria)
        {
            if (criteria.Count > 32)
            {
                throw new AgentContractViolationException(field, "invalid criterion count");
            }
            for (var index = 0; index < criteria.Count; index++)
            {
                var row = criteria[index];
                if (row is null || row.Index != index || row.Domain is null
                    || !Enum.IsDefined(row.State) || !Enum.IsDefined(row.Source)
                    || (row.Source == WorkVerificationSource.SourceChanged && row.State != WorkVerificationState.Stale))
                {
                    throw new AgentContractViolationException(field, "invalid criterion evidence");
                }
                ContractText.ValidateText(field, row.Description, 200);
                if (row.Domain.Length != 0)
                {
                    ContractText.ValidateText(field, row.Domain, 200);
                }
            }
        }
        var recipes = new HashSet<string>(StringComparer.Ordinal);
        foreach (var row in Checks)
        {
            if (row is null)
            {
                throw new AgentContractViolationException(field, "null check");
            }
            ContractText.ValidateText(field, row.RecipeId, 240);
            ContractText.ValidateText(field, row.Revision, 240);
            if (!recipes.Add(row.RecipeId) || !Enum.IsDefined(row.Role) || !Enum.IsDefined(row.State)
                || !Enum.IsDefined(row.Source)
                || (row.SourceDigest is null && row.Source != WorkVerificationSource.Unconfirmed)
                || (row.Source == WorkVerificationSource.SourceChanged && row.State != WorkVerificationState.Stale)
                || (row.ReportedCounts is { } counts
                    && (ulong)counts.Executed + counts.Skipped + counts.Todo + counts.Cancelled > counts.Collected))
            {
                throw new AgentContractViolationException(field, "invalid check evidence");
            }
            if (row.SourceDigest is { } digest && (digest.Length != 64
                || digest.Any(c => !(char.IsAsciiDigit(c) || c is >= 'a' and <= 'f'))))
            {
                throw new AgentContractViolationException(field, "invalid source digest");
            }
            if (row.Artifact is { } artifact)
            {
                new WorkArtifactRequest { Reference = artifact }.Validate();
            }
            if (row.ReportedSelection is { } selection)
            {
                ContractText.ValidateText(field, selection, 240);
            }
        }
    }
}

public sealed record WorkVerificationCriterion
{
    [JsonPropertyName("index")] public required uint Index { get; init; }
    [JsonPropertyName("description")] public required string Description { get; init; }
    [JsonPropertyName("domain")] public required string Domain { get; init; }
    [JsonPropertyName("state")] public required WorkVerificationState State { get; init; }
    [JsonPropertyName("source")] public required WorkVerificationSource Source { get; init; }
}
