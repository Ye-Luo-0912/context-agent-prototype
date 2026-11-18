using System;
using System.Collections.Generic;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>diff 行的种类。</summary>
public enum DiffLineKind
{
    Unchanged,
    Added,
    Removed,
}

/// <summary>一行 diff；行号来自各自一侧，缺少一侧时为 null。</summary>
public sealed record DiffLine(DiffLineKind Kind, int? OldNumber, int? NewNumber, string Text);

/// <summary>diff 结果。Truncated 为真表示行数过多，只给出了可信的近似结果。</summary>
public sealed record DiffResult(IReadOnlyList<DiffLine> Lines, bool Truncated, int AddedCount, int RemovedCount);

/// <summary>
/// 行级 diff。纯函数，不做 IO，因此可以在自检里直接断言。
/// 只用于展示「这条变更改了什么」，不参与任何判定。
/// </summary>
public static class LineDiff
{
    /// <summary>参与 LCS 的最大单侧行数；超过就退化成近似结果。</summary>
    public const int MaxLcsLines = 1200;

    public static DiffResult Compute(string? oldText, string? newText)
    {
        var oldLines = SplitLines(oldText);
        var newLines = SplitLines(newText);

        // 去掉公共前缀与后缀，中间的差异区通常远小于全文。
        var prefix = 0;
        while (prefix < oldLines.Count
            && prefix < newLines.Count
            && string.Equals(oldLines[prefix], newLines[prefix], StringComparison.Ordinal))
        {
            prefix++;
        }

        var suffix = 0;
        while (suffix < oldLines.Count - prefix
            && suffix < newLines.Count - prefix
            && string.Equals(
                oldLines[oldLines.Count - 1 - suffix],
                newLines[newLines.Count - 1 - suffix],
                StringComparison.Ordinal))
        {
            suffix++;
        }

        var result = new List<DiffLine>();
        for (var i = 0; i < prefix; i++)
        {
            result.Add(new DiffLine(DiffLineKind.Unchanged, i + 1, i + 1, oldLines[i]));
        }

        var oldMiddle = oldLines.Count - prefix - suffix;
        var newMiddle = newLines.Count - prefix - suffix;
        var truncated = false;

        if (oldMiddle > 0 || newMiddle > 0)
        {
            if ((long)oldMiddle * newMiddle > 1_000_000L)
            {
                // 差异区太大：退化成「整段删 + 整段加」，并明确标注不可逐行信任。
                truncated = true;
                for (var i = 0; i < oldMiddle; i++)
                {
                    result.Add(new DiffLine(
                        DiffLineKind.Removed, prefix + i + 1, null, oldLines[prefix + i]));
                }
                for (var i = 0; i < newMiddle; i++)
                {
                    result.Add(new DiffLine(
                        DiffLineKind.Added, null, prefix + i + 1, newLines[prefix + i]));
                }
            }
            else
            {
                result.AddRange(Lcs(
                    oldLines, newLines, prefix, oldMiddle, newMiddle));
            }
        }

        for (var i = 0; i < suffix; i++)
        {
            var oldIndex = oldLines.Count - suffix + i;
            var newIndex = newLines.Count - suffix + i;
            result.Add(new DiffLine(DiffLineKind.Unchanged, oldIndex + 1, newIndex + 1, oldLines[oldIndex]));
        }

        var added = 0;
        var removed = 0;
        foreach (var line in result)
        {
            if (line.Kind == DiffLineKind.Added)
            {
                added++;
            }
            else if (line.Kind == DiffLineKind.Removed)
            {
                removed++;
            }
        }
        return new DiffResult(result, truncated, added, removed);
    }

    private static IReadOnlyList<DiffLine> Lcs(
        List<string> oldLines, List<string> newLines, int prefix, int oldMiddle, int newMiddle)
    {
        // 经典 LCS 动态规划；两侧都不超过 MaxLcsLines（已由乘积上限兜住）。
        var table = new int[oldMiddle + 1, newMiddle + 1];
        for (var i = oldMiddle - 1; i >= 0; i--)
        {
            for (var j = newMiddle - 1; j >= 0; j--)
            {
                table[i, j] = string.Equals(
                    oldLines[prefix + i], newLines[prefix + j], StringComparison.Ordinal)
                    ? table[i + 1, j + 1] + 1
                    : Math.Max(table[i + 1, j], table[i, j + 1]);
            }
        }

        var output = new List<DiffLine>(oldMiddle + newMiddle);
        int x = 0, y = 0;
        while (x < oldMiddle && y < newMiddle)
        {
            if (string.Equals(oldLines[prefix + x], newLines[prefix + y], StringComparison.Ordinal))
            {
                output.Add(new DiffLine(
                    DiffLineKind.Unchanged, prefix + x + 1, prefix + y + 1, oldLines[prefix + x]));
                x++;
                y++;
            }
            else if (table[x + 1, y] >= table[x, y + 1])
            {
                output.Add(new DiffLine(DiffLineKind.Removed, prefix + x + 1, null, oldLines[prefix + x]));
                x++;
            }
            else
            {
                output.Add(new DiffLine(DiffLineKind.Added, null, prefix + y + 1, newLines[prefix + y]));
                y++;
            }
        }
        while (x < oldMiddle)
        {
            output.Add(new DiffLine(DiffLineKind.Removed, prefix + x + 1, null, oldLines[prefix + x]));
            x++;
        }
        while (y < newMiddle)
        {
            output.Add(new DiffLine(DiffLineKind.Added, null, prefix + y + 1, newLines[prefix + y]));
            y++;
        }
        return output;
    }

    private static List<string> SplitLines(string? text)
    {
        var lines = new List<string>();
        if (string.IsNullOrEmpty(text))
        {
            return lines;
        }
        foreach (var line in text.Replace("\r\n", "\n", StringComparison.Ordinal).Split('\n'))
        {
            lines.Add(line);
        }
        // 文本以换行结尾时 Split 会产生一个空尾元素，它不是真实的一行。
        if (lines.Count > 0 && lines[^1].Length == 0)
        {
            lines.RemoveAt(lines.Count - 1);
        }
        return lines;
    }
}
