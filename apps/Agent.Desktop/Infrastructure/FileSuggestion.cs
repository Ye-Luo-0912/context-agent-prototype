using System;
using System.Collections.Generic;
using System.Linq;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 输入框里 <c>@</c> 触发的文件候选解析。纯函数，可在自检里直接断言。
/// 只做「找到正在输入的 token」和「从已有路径里挑匹配项」，不碰文件系统。
/// </summary>
public static class FileSuggestion
{
    /// <summary>
    /// 从光标位置往前找出正在输入的 <c>@token</c>。
    /// 返回 false 表示当前没有在输入文件引用。
    /// </summary>
    public static bool TryExtractQuery(string? text, int caretIndex, out int atIndex, out string query)
    {
        atIndex = -1;
        query = string.Empty;
        if (string.IsNullOrEmpty(text))
        {
            return false;
        }
        var caret = Math.Clamp(caretIndex, 0, text.Length);
        var start = -1;
        for (var i = caret - 1; i >= 0; i--)
        {
            var ch = text[i];
            if (ch == '@')
            {
                start = i;
                break;
            }
            // token 里出现空白就说明这个 @ 已经结束了
            if (char.IsWhiteSpace(ch))
            {
                return false;
            }
        }
        if (start < 0)
        {
            return false;
        }
        // @ 必须在行首或前面是空白，否则可能是邮箱之类
        if (start > 0 && !char.IsWhiteSpace(text[start - 1]))
        {
            return false;
        }
        atIndex = start;
        query = text[(start + 1)..caret];
        return true;
    }

    /// <summary>
    /// 从候选路径里挑出匹配项。前缀匹配优先，其次包含匹配；保持原有顺序稳定。
    /// </summary>
    public static IReadOnlyList<string> Rank(IEnumerable<string> paths, string query, int limit)
    {
        if (limit <= 0)
        {
            return [];
        }
        var trimmed = query.Trim();
        var prefix = new List<string>();
        var contains = new List<string>();
        foreach (var path in paths)
        {
            if (string.IsNullOrEmpty(path))
            {
                continue;
            }
            if (trimmed.Length == 0)
            {
                prefix.Add(path);
            }
            else if (path.StartsWith(trimmed, StringComparison.OrdinalIgnoreCase))
            {
                prefix.Add(path);
            }
            else if (path.Contains(trimmed, StringComparison.OrdinalIgnoreCase))
            {
                contains.Add(path);
            }
        }

        var result = new List<string>(limit);
        foreach (var path in prefix)
        {
            if (result.Count >= limit)
            {
                break;
            }
            result.Add(path);
        }
        foreach (var path in contains)
        {
            if (result.Count >= limit)
            {
                break;
            }
            result.Add(path);
        }
        return result;
    }

    /// <summary>把 token 换成选中的相对路径，返回新文本与新的光标位置。</summary>
    public static (string Text, int Caret) Apply(
        string text, int atIndex, string query, string relativePath)
    {
        var start = Math.Clamp(atIndex, 0, text.Length);
        var end = Math.Clamp(start + 1 + query.Length, 0, text.Length);
        var replacement = "@" + relativePath;
        var updated = string.Concat(text.AsSpan(0, start), replacement, text.AsSpan(end));
        return (updated, start + replacement.Length);
    }

    /// <summary>相对路径统一成 / 分隔，避免 Windows 反斜杠在文本里看着像转义。</summary>
    public static string NormalizeRelative(string path) =>
        path.Replace('\\', '/').TrimStart('/');
}
