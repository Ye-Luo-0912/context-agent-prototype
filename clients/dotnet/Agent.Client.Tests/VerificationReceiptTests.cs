using System.Text.Json;
using Xunit;

namespace FocusAgent.Client.Tests;

public sealed class VerificationReceiptTests
{
    private const string Receipt = """
        {
          "task_id": "00000000-0000-0000-0000-000000000001",
          "directive_resolved": true,
          "checks": [
            {
              "recipe_id": "cmake.ctest",
              "revision": "cmake-ctest-v2",
              "role": "requested",
              "state": "failed",
              "source": "unconfirmed",
              "reported_counts": { "collected": 1, "executed": 0, "skipped": 1 }
            }
          ]
        }
        """;

    [Fact]
    public void The_client_preserves_zero_executed_and_unconfirmed_source()
    {
        var response = JsonSerializer.Deserialize<WorkTaskVerificationResponse>(Receipt, AgentJson.Options)!;
        response.Validate();
        var receipt = Assert.Single(response.Checks);
        Assert.Equal(WorkVerificationState.Failed, receipt.State);
        Assert.Equal(WorkVerificationSource.Unconfirmed, receipt.Source);
        Assert.Equal(1u, receipt.ReportedCounts!.Collected);
        Assert.Equal(0u, receipt.ReportedCounts.Executed);
        Assert.Equal(1u, receipt.ReportedCounts.Skipped);
        Assert.Null(receipt.Artifact);
    }

    [Fact]
    public void The_client_keeps_todo_and_cancelled_separate_from_skips()
    {
        var input = Receipt.Replace(
            "\"collected\": 1, \"executed\": 0, \"skipped\": 1",
            "\"collected\": 2, \"executed\": 0, \"skipped\": 0, \"todo\": 1, \"cancelled\": 1");
        var response = JsonSerializer.Deserialize<WorkTaskVerificationResponse>(input, AgentJson.Options)!;
        response.Validate();
        var counts = Assert.Single(response.Checks).ReportedCounts!;
        Assert.Equal(0u, counts.Skipped);
        Assert.Equal(1u, counts.Todo);
        Assert.Equal(1u, counts.Cancelled);
        var invalid = input.Replace("\"collected\": 2", "\"collected\": 1");
        Assert.Throws<AgentContractViolationException>(
            JsonSerializer.Deserialize<WorkTaskVerificationResponse>(invalid, AgentJson.Options)!.Validate);
    }

    [Fact]
    public void The_client_preserves_required_items_without_a_recipe_observation()
    {
        var response = JsonSerializer.Deserialize<WorkTaskVerificationResponse>(Receipt, AgentJson.Options)!;
        Assert.Null(response.Criteria);
        var pending = new WorkVerificationCriterion
        {
            Index = 1, Description = "Beta remains required", Domain = "beta",
            State = WorkVerificationState.Pending, Source = WorkVerificationSource.Unconfirmed
        };
        var full = response with
        {
            Criteria = [pending with { Index = 0, State = WorkVerificationState.Current }, pending],
        };
        full.Validate();
        var projected = JsonSerializer.Deserialize<WorkTaskVerificationResponse>(
            JsonSerializer.Serialize(full, AgentJson.Options), AgentJson.Options)!;
        Assert.Equal(WorkVerificationState.Pending, projected.Criteria![1].State);
        Assert.Equal(WorkVerificationSource.Unconfirmed, projected.Criteria[0].Source);
        Assert.Throws<AgentContractViolationException>((full with { Criteria = [pending] }).Validate);
    }

    [Fact]
    public void The_client_rejects_missing_or_inconsistent_runner_counts()
    {
        var missing = Receipt.Replace("\"executed\": 0, ", "");
        Assert.Throws<JsonException>(() =>
            JsonSerializer.Deserialize<WorkTaskVerificationResponse>(missing, AgentJson.Options));
        var inconsistent = Receipt.Replace("\"executed\": 0", "\"executed\": 1");
        var response = JsonSerializer.Deserialize<WorkTaskVerificationResponse>(inconsistent, AgentJson.Options)!;
        Assert.Throws<AgentContractViolationException>(response.Validate);
    }
}
