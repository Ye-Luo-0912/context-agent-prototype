using System.Collections.ObjectModel;
using FocusAgent.Client;
using FocusAgent.Desktop.Infrastructure;

namespace FocusAgent.Desktop.ViewModels;

public sealed record VerificationRow(WorkVerificationCheck Check)
{
    public string Name => Check.RecipeId;
    public string Revision => Check.Revision;
    public string Role => Check.Role switch
    {
        WorkVerificationRole.Requested => "当前要求",
        WorkVerificationRole.Supplementary => "补充检查",
        WorkVerificationRole.Conditional => "条件待确认",
        WorkVerificationRole.Withdrawn => "已撤回",
        _ => "未绑定要求",
    };
    public string Result => Check.State switch
    {
        WorkVerificationState.NotRun => "未运行",
        WorkVerificationState.Pending => "待验证",
        WorkVerificationState.Stale => "回执已过时",
        _ when Check.ReportedCounts is { Executed: 0 } => "没有用例实际执行",
        WorkVerificationState.Failed => "检查失败",
        WorkVerificationState.Current when Check.Source == WorkVerificationSource.MatchesObservedInputs
            => "通过",
        WorkVerificationState.Current => "记录为通过，源码未核对",
        _ => "待核对",
    };
    public string Source => Check.Source switch
    {
        WorkVerificationSource.MatchesObservedInputs => "源码与回执一致",
        WorkVerificationSource.SourceChanged => "源码已变化",
        _ => "源码未核对",
    };
    public string? SourceDigest => Check.SourceDigest;
    public bool HasSourceDigest => SourceDigest is not null;
    public string? Selection => Check.ReportedSelection;
    public bool HasSelection => Selection is not null;
    public string CountText => Check.ReportedCounts is { } counts
        ? $"收集 {counts.Collected} · 执行 {counts.Executed} · 跳过 {counts.Skipped}" +
            ((ulong)counts.Executed + counts.Skipped < counts.Collected
                ? $" · 待核对 {counts.Collected - counts.Executed - counts.Skipped}"
                : string.Empty)
        : "运行器未报告用例数";
    public bool HasArtifact => Check.Artifact is not null;
}

public sealed partial class MainWindowViewModel
{
    private const int VerificationTab = 2;
    private const int ArtifactsTab = 3;
    private string _verificationStatus = "请选择要查看验收记录的任务";
    private long _verificationRead;

    public ObservableCollection<VerificationRow> VerificationRows { get; } = [];
    public ObservableCollection<VerificationCriterionRow> VerificationCriteria { get; } = [];
    public string VerificationStatus
    {
        get => _verificationStatus;
        private set => Set(ref _verificationStatus, value);
    }

    private void ClearVerification()
    {
        _verificationRead++;
        VerificationRows.Clear();
        VerificationCriteria.Clear();
        VerificationStatus = SelectedTask is null ? "请选择要查看验收记录的任务" : "验收记录待刷新";
    }

    private void RefreshVisibleVerification()
    {
        if (IsInspectorOpen && InspectorTabIndex == VerificationTab)
        {
            _ = RefreshVerificationAsync();
        }
    }

    public async Task RefreshVerificationAsync()
    {
        var connection = _connection;
        var taskId = SelectedTask?.TaskId;
        var read = ++_verificationRead;
        if (connection is null || taskId is null)
        {
            ClearVerification();
            if (connection is null && taskId is not null)
            {
                VerificationStatus = "连接宿主后可读取验收记录";
            }
            return;
        }
        var era = CaptureRequestEra(Volatile.Read(ref _selectionSequence));
        VerificationStatus = "正在读取验收记录…";
        bool IsCurrent() => read == _verificationRead && IsRequestCurrent(era, connection);
        try
        {
            var result = await connection.TaskVerificationAsync(taskId, _lifetime.Token);
            if (!IsCurrent())
            {
                return;
            }
            if (!string.Equals(result.TaskId, taskId, StringComparison.Ordinal))
            {
                throw new AgentContractViolationException("work.task_verification.task_id", "task mismatch");
            }
            VerificationRows.ReplaceWith(result.Checks.Select(check => new VerificationRow(check)));
            VerificationCriteria.ReplaceWith((result.Criteria ?? []).Select(criterion => new VerificationCriterionRow(criterion)));
            var status = new List<string>();
            if (!result.DirectiveResolved)
                status.Add("当前要求的完整内容待核对");
            if (result.Criteria is null)
                status.Add("宿主未提供必需验收项状态");
            if (VerificationCriteria.Count > 0)
                status.Add($"已核对 {VerificationCriteria.Count(row => row.Confirmed)} / {VerificationCriteria.Count} 项必需验收");
            if (status.Count == 0 && result.Checks.Count == 0)
                status.Add("当前任务暂无验收记录");
            VerificationStatus = string.Join(" · ", status);
        }
        catch (Exception failure)
        {
            if (IsCurrent())
            {
                VerificationRows.Clear();
                VerificationCriteria.Clear();
                VerificationStatus = "宿主验收记录不可用";
                if (!_lifetime.IsCancellationRequested)
                {
                    AppendLog($"验收记录读取失败：{failure.Message}");
                }
            }
        }
    }

    public async Task OpenVerificationArtifactAsync(VerificationRow row)
    {
        if (row.Check.Artifact is not { } reference || !VerificationRows.Contains(row))
        {
            return;
        }
        ArtifactReference = reference;
        InspectorTabIndex = ArtifactsTab;
        await ReadArtifactAsync();
    }
}

public sealed record VerificationCriterionRow(WorkVerificationCriterion Criterion)
{
    public string Description => Criterion.Description;
    public bool Confirmed => Criterion.State == WorkVerificationState.Current
        && Criterion.Source == WorkVerificationSource.MatchesObservedInputs;
    public string Result => Criterion.State switch
    {
        WorkVerificationState.Current when Confirmed => "已通过",
        WorkVerificationState.Current => "记录为通过，源码未核对",
        WorkVerificationState.Stale => "回执已过时",
        WorkVerificationState.Failed => "验收失败",
        _ => "待验收",
    };
}
