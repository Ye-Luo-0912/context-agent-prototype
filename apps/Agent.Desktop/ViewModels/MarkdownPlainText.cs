using System;
using System.Collections.Generic;
using System.Text;
using System.Text.RegularExpressions;

namespace FocusAgent.Desktop.ViewModels;

/// <summary>
/// Markdown → 纯文本：只用于"引用/复制"这类要进纯文本输入框的场景。
///
/// 目的不是渲染，而是**去掉标记符号**（###、```、**、[](...)），
/// 让用户看到的引用内容是可读文本，而不是 Markdown 源码。
/// 保留段落之间的空行与列表项换行——结构对可读性有用，符号没有。
/// </summary>
internal static class MarkdownPlainText
{
    private static readonly Regex LinkImage = new(@"!?\[([^\]]*)\]\(([^)]*)\)", RegexOptions.Compiled);
    private static readonly Regex InlineCode = new(@"`([^`]*)`", RegexOptions.Compiled);
    private static readonly Regex Bold = new(@"(\*\*|__)(.+?)\1", RegexOptions.Compiled);
    private static readonly Regex Italic = new(@"(?<![\*_])([\*_])(?!\1)(.+?)\1(?![\*_])", RegexOptions.Compiled);
    private static readonly Regex OrderedItem = new(@"^\s*\d+[\.\)]\s+", RegexOptions.Compiled);
    private static readonly Regex BulletItem = new(@"^\s*[-*+]\s+", RegexOptions.Compiled);
    private static readonly Regex BlockQuote = new(@"^\s*>\s?", RegexOptions.Compiled);
    private static readonly Regex Heading = new(@"^\s{0,3}#{1,6}\s+", RegexOptions.Compiled);
    private static readonly Regex Rule = new(@"^\s{0,3}([-*_])(\s*\1){2,}\s*$", RegexOptions.Compiled);
    private static readonly Regex Fence = new(@"^\s*```.*$", RegexOptions.Compiled);

    /// <summary>
    /// 转换。空输入返回空串；结果里不会包含围栏/标题/强调/链接语法。
    /// </summary>
    internal static string Convert(string? markdown)
    {
        if (string.IsNullOrWhiteSpace(markdown))
        {
            return string.Empty;
        }

        var lines = markdown.Replace("\r\n", "\n", StringComparison.Ordinal).Split('\n');
        var output = new List<string>();
        foreach (var raw in lines)
        {
            if (Fence.IsMatch(raw) || Rule.IsMatch(raw))
            {
                continue;
            }

            var line = Heading.Replace(raw, string.Empty);
            line = BlockQuote.Replace(line, string.Empty);
            line = BulletItem.Replace(line, string.Empty);
            line = OrderedItem.Replace(line, string.Empty);
            line = LinkImage.Replace(line, "$1");
            line = InlineCode.Replace(line, "$1");
            line = Bold.Replace(line, "$2");
            line = Italic.Replace(line, "$2");
            output.Add(line.TrimEnd());
        }

        // 压掉连续空行，但保留段落分隔。
        var builder = new StringBuilder();
        var blankRun = 0;
        foreach (var line in output)
        {
            if (line.Length == 0)
            {
                blankRun++;
                if (blankRun > 1)
                {
                    continue;
                }
                builder.Append('\n');
            }
            else
            {
                blankRun = 0;
                builder.Append(line).Append('\n');
            }
        }

        return builder.ToString().Trim();
    }

    /// <summary>
    /// 取摘要：按段落/行截断到 maxChars 以内，尽量在段落边界结束，末尾给"…"。
    /// </summary>
    internal static string Summarize(string? markdown, int maxChars)
    {
        var plain = Convert(markdown);
        if (plain.Length <= maxChars)
        {
            return plain;
        }

        var cut = plain.LastIndexOf('\n', Math.Max(0, Math.Min(maxChars, plain.Length - 1)));
        if (cut < maxChars / 2)
        {
            cut = maxChars;
        }
        return plain[..cut].TrimEnd() + "…";
    }
}
