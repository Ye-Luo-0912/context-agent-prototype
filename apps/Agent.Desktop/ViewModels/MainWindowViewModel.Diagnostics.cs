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
    /// <summary>
    /// 仅供探针：造一份"有内容"的样本对话（用户消息 + 助手 Markdown + 工具分组 +
    /// 变更卡 + 提示行 + 审批卡），用于在两种外观下逐块核对可读性。
    /// 所有文字都写明「示例」或带探针前缀，不会被误当成真实历史。
    /// </summary>
    internal void SeedRichSampleForProbe()
    {
        // 走真实入口：用户行会带上「已受理，等待入账」这个本机可观察状态。
        AppendUserRow("（探针示例）把 notes.md 第 2 行改成一句话，并告诉我改了什么。", "已受理，等待入账");
        Transcript.Add(new AssistantMessageRow
        {
            Text = "### 示例说明\n\n已完成示例改动，要点如下：\n\n- 第 2 行替换为一句话\n- 保留了原有标题层级\n\n```diff\n- 旧的一行\n+ 新的一行\n```\n\n正文收尾，用于核对浅色下的段落与代码块对比度。",
            At = DateTime.Now,
        });

        var group = new ToolGroupRow { Kind = ToolGroupKind.Write };
        group.Children.Add(new ToolCallRow { Name = "fs.edit", Target = "notes.md", State = "已提交", Detail = "第 2 行替换\n（示例行）" });
        group.Children.Add(new ToolCallRow { Name = "fs.edit", Target = "README.md", State = "已提交", Detail = "补充用法\n（示例行）" });
        group.Refresh();
        Transcript.Add(group);

        Transcript.Add(new ChangesSummaryRow
        {
            Title = "（示例）本轮改动了 2 个文件（宿主变更日志）",
            Items =
            [
                new ChangeItem { Path = "notes.md", DeltaBytes = 12, Changes = 1 },
                new ChangeItem { Path = "README.md", DeltaBytes = -4, Changes = 1 },
            ],
            TimeLabel = DateTime.Now.ToString("HH:mm"),
            At = DateTime.Now,
        });

        Transcript.Add(new NoticeRow { Text = "（示例）提示行：本轮已停下等待你的批准。" });
        SeedPendingApprovalForProbe();
        SyncTranscriptView(Transcript.Count);
    }
    /// <summary>仅供探针：造 3 个回合（每条用户消息 + 一条助手回复），用于核对回合导航。</summary>
    internal void SeedTurnsForProbe(int turns)
    {
        for (var index = 1; index <= turns; index++)
        {
            Transcript.Add(new UserMessageRow { Text = $"（示例）第 {index} 个回合的用户消息" });
            Transcript.Add(new AssistantMessageRow { Text = $"第 {index} 个回合的回复内容。", At = DateTime.Now });
        }
        RefreshTurnPosition();
        SyncTranscriptView(Transcript.Count);
    }
}