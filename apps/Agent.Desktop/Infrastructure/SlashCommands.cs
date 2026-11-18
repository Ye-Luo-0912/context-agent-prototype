using System;
using System.Collections.Generic;
using System.Linq;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>一条可用斜杠命令的说明。</summary>
public sealed record SlashCommand(string Name, string Description);

/// <summary>
/// 斜杠命令解析。只做「认出命令名」，执行由 ViewModel 映射到既有命令；
/// 不新增任何业务语义。纯函数，可在自检里直接断言。
/// </summary>
public static class SlashCommands
{
    /// <summary>本应用支持的命令；每一条都必须对应一个已经存在的动作。</summary>
    public static IReadOnlyList<SlashCommand> All { get; } =
    [
        new("/continue", "继续当前任务（等价于点「继续」）"),
        new("/stop", "请求取消当前回合（等价于点「停止」）"),
        new("/refresh", "刷新快照与连接状态"),
        new("/help", "列出这些命令"),
    ];

    /// <summary>
    /// 解析输入框文本。只有「整段就是一个命令」才算命中，
    /// 避免用户写正文时以 / 开头被误当成命令。
    /// </summary>
    public static bool TryParse(string? text, out string name)
    {
        name = string.Empty;
        if (string.IsNullOrWhiteSpace(text))
        {
            return false;
        }
        var trimmed = text.Trim();
        if (!trimmed.StartsWith('/') || trimmed.Length < 2)
        {
            return false;
        }
        // 有空白说明后面还跟着正文，不是纯命令。
        foreach (var ch in trimmed)
        {
            if (char.IsWhiteSpace(ch))
            {
                return false;
            }
        }
        var candidate = trimmed.ToLowerInvariant();
        foreach (var command in All)
        {
            if (string.Equals(command.Name, candidate, StringComparison.Ordinal))
            {
                name = command.Name;
                return true;
            }
        }
        return false;
    }

    /// <summary>命令帮助文本，一行一条。</summary>
    public static string Describe() =>
        string.Join("　", All.Select(command => $"{command.Name} {command.Description}"));
}
