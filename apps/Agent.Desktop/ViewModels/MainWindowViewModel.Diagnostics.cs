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
    /// <summary>
    /// 仅供探针：往对话区塞三条**示例**工具行，用于核对折叠态信息密度。
    /// 不来自任何真实调用，Text 里已写明「示例」，不会被当成历史记录。
    /// </summary>
    internal void SeedToolRowsForProbe()
    {
        // 先放一条 Markdown 样本：标题、列表、行内代码、围栏代码块，用于核对两种外观下的排版与配色。
        Transcript.Add(new AssistantMessageRow
        {
            Text = "### 示例标题\n\n- 第一点，含 `inline code`\n- 第二点\n\n```csharp\nvar x = 1;\nConsole.WriteLine(x);\n```\n\n正文段落，用于对比正文与代码块的可读性。",
            At = DateTime.Now,
        });        var sample = new[]
        {
            ("fs.read", "notes.md", "第 1-120 行，共 2.1 KB", true, "已读取"),
            ("fs.edit", "notes.md", "2 处改动：+4 / -2", false, "已提交"),
            ("shell", "git status --short", "工作区干净", false, "已提交"),
        };
        foreach (var (name, target, detail, hasArtifact, state) in sample)
        {
            var row = new ToolCallRow
            {
                Name = name,
                Target = target,
                Detail = detail + "\n（示例行，不是真实调用记录）\n（第三行用于演示行数统计）",
                State = state,
            };
            if (hasArtifact)
            {
                row.SetArtifactRefForProbe("artifact:sample");
            }
            Transcript.Add(row);
        }
        SyncTranscriptView(Transcript.Count);
    }
    /// <summary>仅供探针：塞 N 条示例行，用于核对长会话滚动与导航。</summary>
    internal void SeedTranscriptRowsForProbe(int count)
    {
        for (var index = 0; index < count; index++)
        {
            Transcript.Add(new AssistantMessageRow
            {
                Text = $"示例第 {index + 1} 条，用于核对长会话滚动与「回到底部」。",
                At = DateTime.Now,
            });
        }
        SyncTranscriptView(Transcript.Count);
    }
    /// <summary>仅供探针：造一个含 3 个子调用的工具分组，核对分组头的信息密度。</summary>
    internal void SeedToolGroupForProbe()
    {
        var group = new ToolGroupRow { Kind = ToolGroupKind.Read };
        foreach (var target in new[] { "notes.md", "src/main.rs", "docs/guide.md", "a/b/c.txt" })
        {
            group.Children.Add(new ToolCallRow { Name = "fs.read", Target = target, State = "已读取" });
        }
        group.Refresh();
        Transcript.Add(group);
        SyncTranscriptView(Transcript.Count);
    }
}