using System.Text.Json;
using FocusAgent.Desktop.ViewModels;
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
    public void The_desktop_keeps_zero_executed_and_unconfirmed_source_visible()
    {
        var response = JsonSerializer.Deserialize<WorkTaskVerificationResponse>(Receipt, AgentJson.Options)!;
        response.Validate();
        var row = new VerificationRow(Assert.Single(response.Checks));
        Assert.Equal("没有用例实际执行", row.Result);
        Assert.Equal("源码未核对", row.Source);
        Assert.Equal("收集 1 · 执行 0 · 跳过 1", row.CountText);
        Assert.False(row.HasArtifact);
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
