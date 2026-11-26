using System;
using FocusAgent.Desktop.Infrastructure;

namespace FocusAgent.Desktop.ViewModels;

/// <summary>
/// 仅供 `--ui-probe` 使用的注入入口：用来在真机上确认「有待审批时的布局」。
/// 这些方法只在探针进程里被调用，不参与正常启动路径，也不写任何存储。
/// </summary>
public sealed partial class MainWindowViewModel
{
    /// <summary>
    /// 造一条内存里的待审批项，用于截图核对停靠布局。
    /// 命令体为空：这里只验证布局，绝不代表真实授权入口。
    /// </summary>
    internal void SeedPendingApprovalForProbe()
    {
        var row = new ApprovalItemViewModel(
            "probe-0000-0000-0000-000000000001",
            new RelayCommand(() => System.Threading.Tasks.Task.CompletedTask),
            new RelayCommand(() => System.Threading.Tasks.Task.CompletedTask));
        row.UpdateFrom(new FocusAgent.Client.PendingApprovalSnapshot
        {
            RequestId = row.RequestId,
            CallName = "edit.patch",
            Risk = FocusAgent.Client.ApprovalRisk.WorkspaceWrite,
            TargetSummary = "notes.md",
        });
        Approvals.Add(row);
        PendingApprovalCount = Math.Max(1, PendingApprovalCount);
    }
    /// <summary>
    /// 仅供探针：把「本轮运行中」摆成指定值，用于核对输入区主按钮在运行态的外观。
    /// 不连宿主、不代表真实运行；正常启动路径不会调用。
    /// </summary>
    internal void SetTurnRunningForProbe(bool running) => TurnRunning = running;
    /// <summary>
    /// 在握手完成前先用命令行已知的工作区绑定一次。
    /// 只影响「路径是否在工作区内」这类本机判断，不产生任何任务事实。
    /// </summary>
    internal void BindWorkspaceRootEarly(string root)
    {
        if (WorkspaceRoot.Length == 0 && root.Length > 0)
        {
            WorkspaceRoot = root;
        }
    }
}