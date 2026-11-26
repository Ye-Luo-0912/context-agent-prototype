using System;
using System.Collections.Generic;
using System.Text;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Input;
using Avalonia.Input.Platform;
using Avalonia.Layout;
using Avalonia.Media;

namespace FocusAgent.Desktop.Views;

using FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 轻量 Markdown 渲染：标题、列表、引用、围栏代码块与行内强调。
///
/// 只做对话正文需要的子集，渲染成原生 TextBlock/Border，跟随工作台配色，
/// 不引入第三方控件的工具栏与主题。安全边界：正文只当文本渲染，不解析
/// HTML、不加载图片、不执行链接。
/// </summary>
public sealed class MarkdownView : StackPanel
{
    // 颜色随外观取值：以前是深色常量，浅色主题下正文与代码块都读不清。
    private static IBrush Primary => Pick("#E8E9EC", "#14161A");
    private static IBrush Secondary => Pick("#B9BEC6", "#3F464F");
    private static IBrush Muted => StatusPalette.MutedSoft;
    private static IBrush Accent => Pick("#9AA6FF", "#3F4FC4");
    private static IBrush CodeBg => Pick("#141519", "#F2F3F6");
    private static IBrush CodeBorder => Pick("#2A2D36", "#CFD4DD");
    private static IBrush CodeFg => Pick("#D8DBE2", "#1F242B");

    private static IBrush Pick(string dark, string light) =>
        new SolidColorBrush(Color.Parse(AppTheme.IsLight ? light : dark));
    private static readonly FontFamily Mono = new("Consolas, Cascadia Mono, monospace");

    public static readonly StyledProperty<string?> TextProperty =
        AvaloniaProperty.Register<MarkdownView, string?>(nameof(Text));

    private Avalonia.Threading.DispatcherTimer? _rebuildTimer;

    static MarkdownView()
    {
        TextProperty.Changed.AddClassHandler<MarkdownView>((view, _) => view.ScheduleRebuild());
    }

    /// <summary>
    /// 流式增量会把 Text 每帧刷新一次，逐次整段重建是 O(n²)。
    /// 这里合并到最多每 120ms 重建一次；文本停止变化后的最后一次仍会执行。
    /// </summary>
    private void ScheduleRebuild()
    {
        if (_rebuildTimer is { IsEnabled: true })
        {
            return;
        }
        _rebuildTimer = new Avalonia.Threading.DispatcherTimer
        {
            Interval = TimeSpan.FromMilliseconds(120),
        };
        _rebuildTimer.Tick += (_, _) =>
        {
            _rebuildTimer?.Stop();
            Rebuild();
        };
        _rebuildTimer.Start();
    }

    public MarkdownView()
    {
        Orientation = Orientation.Vertical;
        Spacing = 6;
    }

    /// <summary>
    /// 挂到可视树后同步重建一次。合并定时器适合流式增量，但虚拟化容器会先设置
    /// Text、稍后才挂上树，此时若只依赖定时器，首次内容可能永远不出现。
    /// 重建是幂等的（先 Clear 再按当前 Text 建），因此这里补一次是安全的。
    /// </summary>
    protected override void OnAttachedToVisualTree(
        Avalonia.VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        _rebuildTimer?.Stop();
        Rebuild();
    }

    public string? Text
    {
        get => GetValue(TextProperty);
        set => SetValue(TextProperty, value);
    }

    private void Rebuild()
    {
        Children.Clear();
        var source = Text;
        if (string.IsNullOrWhiteSpace(source))
        {
            return;
        }

        var lines = source.Replace("\r\n", "\n").Replace('\r', '\n').Split('\n');
        var paragraph = new List<string>();

        void FlushParagraph()
        {
            if (paragraph.Count == 0)
            {
                return;
            }
            var text = string.Join("\n", paragraph).Trim();
            paragraph.Clear();
            if (text.Length > 0)
            {
                Children.Add(Paragraph(text, 14, Primary));
            }
        }

        for (var i = 0; i < lines.Length; i++)
        {
            var line = lines[i];
            var trimmed = line.TrimStart();

            if (trimmed.StartsWith("```", StringComparison.Ordinal))
            {
                FlushParagraph();
                var language = trimmed[3..].Trim();
                var body = new StringBuilder();
                i++;
                while (i < lines.Length && !lines[i].TrimStart().StartsWith("```", StringComparison.Ordinal))
                {
                    body.AppendLine(lines[i]);
                    i++;
                }
                Children.Add(CodeBlock(body.ToString().TrimEnd(), language));
                continue;
            }

            if (trimmed.Length == 0)
            {
                FlushParagraph();
                continue;
            }

            if (trimmed.StartsWith("#", StringComparison.Ordinal))
            {
                var level = 0;
                while (level < trimmed.Length && trimmed[level] == '#')
                {
                    level++;
                }
                if (level is >= 1 and <= 6 && level < trimmed.Length && trimmed[level] == ' ')
                {
                    FlushParagraph();
                    var size = level switch
            {
                1 => FontSize("FontMarkdownH1", 18),
                2 => FontSize("FontMarkdownH2", 16),
                3 => FontSize("FontMarkdownH3", 14.5),
                _ => FontSize("FontMarkdownH4", 13),
            };
                    Children.Add(Paragraph(trimmed[(level + 1)..].Trim(), size, Primary, bold: true,
                        top: level <= 2 ? 8 : 4));
                    continue;
                }
            }

            if (trimmed.StartsWith("> ", StringComparison.Ordinal))
            {
                FlushParagraph();
                var quote = new Border
                {
                    BorderBrush = CodeBorder,
                    BorderThickness = new Thickness(2, 0, 0, 0),
                    Padding = new Thickness(10, 2, 0, 2),
                    Margin = new Thickness(0, 2),
                    Child = Paragraph(trimmed[2..].Trim(), 13.5, Muted),
                };
                Children.Add(quote);
                continue;
            }

            if (trimmed.StartsWith("|", StringComparison.Ordinal))
            {
                FlushParagraph();
                var table = new StringBuilder();
                var rows = 0;
                while (i < lines.Length && lines[i].TrimStart().StartsWith("|", StringComparison.Ordinal))
                {
                    // 跳过标准 Markdown 表格的分隔行（|---|---|）。
                    var candidate = lines[i].Trim();
                    if (!IsTableSeparator(candidate))
                    {
                        table.AppendLine(candidate);
                        rows++;
                    }
                    i++;
                }
                i--;
                if (rows > 0)
                {
                    Children.Add(TableBlock(table.ToString().TrimEnd()));
                }
                continue;
            }

            if (IsRule(trimmed))
            {
                FlushParagraph();
                Children.Add(new Border
                {
                    Height = 1,
                    Background = CodeBorder,
                    Margin = new Thickness(0, 8),
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                });
                continue;
            }

            if (TryBullet(trimmed, out var bulletText))
            {
                FlushParagraph();
                var indent = Math.Min(line.Length - trimmed.Length, 4) / 2 * 14;
                if (bulletText.StartsWith("[ ] ", StringComparison.Ordinal))
                {
                    Children.Add(Bullet(bulletText[4..], "☐", Muted, indent));
                }
                else if (bulletText.StartsWith("[x] ", StringComparison.OrdinalIgnoreCase))
                {
                    Children.Add(Bullet(bulletText[4..], "☑", Accent, indent));
                }
                else
                {
                    Children.Add(Bullet(bulletText, "•", Muted, indent));
                }
                continue;
            }

            paragraph.Add(line.TrimEnd());
        }

        FlushParagraph();
    }

    /// <summary>Markdown 分隔线：至少三个相同符号的 - / * / _。</summary>
    private static bool IsRule(string line)
    {
        var trimmed = line.Trim();
        if (trimmed.Length < 3)
        {
            return false;
        }
        var first = trimmed[0];
        if (first is not ('-' or '*' or '_'))
        {
            return false;
        }
        foreach (var ch in trimmed)
        {
            if (ch != first)
            {
                return false;
            }
        }
        return true;
    }

    private static bool IsTableSeparator(string line)
    {
        var body = line.Trim('|').Replace(" ", string.Empty);
        if (body.Length == 0)
        {
            return false;
        }
        foreach (var cell in body.Split('|'))
        {
            if (cell.Length == 0 || cell.Trim('-', ':').Length != 0)
            {
                return false;
            }
        }
        return true;
    }

    /// <summary>表格按等宽文本块渲染：保留列对齐，不做逐列排版。</summary>
    private static Control TableBlock(string table)
    {
        return new Border
        {
            Background = CodeBg,
            BorderBrush = CodeBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(12, 8),
            Margin = new Thickness(0, 3),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Child = new TextBlock
            {
                Text = table,
                FontSize = 11.5,
                FontFamily = Mono,
                Foreground = CodeFg,
                TextWrapping = TextWrapping.NoWrap,
            },
        };
    }

    private static bool TryBullet(string line, out string content)
    {
        content = string.Empty;
        foreach (var marker in new[] { "- ", "* ", "+ " })
        {
            if (line.StartsWith(marker, StringComparison.Ordinal))
            {
                content = line[marker.Length..].Trim();
                return true;
            }
        }
        var dot = line.IndexOf(". ", StringComparison.Ordinal);
        if (dot is > 0 and <= 3 && int.TryParse(line[..dot], out _))
        {
            content = line[(dot + 2)..].Trim();
            return true;
        }
        return false;
    }

    private static Control Bullet(string text, string marker = "•", IBrush? markerBrush = null,
        double indent = 0)
    {
        var grid = new Grid
        {
            ColumnDefinitions = new ColumnDefinitions("14,*"),
            Margin = new Thickness(indent, 1, 0, 0),
        };
        var dot = new TextBlock { Text = marker, Foreground = markerBrush ?? Muted, FontSize = 14 };
        var body = Paragraph(text, 14, Primary);
        Grid.SetColumn(body, 1);
        grid.Children.Add(dot);
        grid.Children.Add(body);
        return grid;
    }

    private Control CodeBlock(string code, string language)
    {
        var stack = new StackPanel { Spacing = 4 };

        // 头部：语言标签 + 复制（主流 agent 的代码块都有，复制整段不改写内容）
        var header = new Grid { ColumnDefinitions = new ColumnDefinitions("*,Auto") };
        header.Children.Add(new TextBlock
        {
            Text = language.Length > 0 ? language : "code",
            FontSize = 10,
            Foreground = Muted,
            FontFamily = Mono,
            VerticalAlignment = VerticalAlignment.Center,
        });
        var copy = new Button
        {
            Content = "复制",
            FontSize = 9.5,
            Padding = new Thickness(7, 2),
            Background = Brushes.Transparent,
            BorderThickness = new Thickness(1),
            BorderBrush = CodeBorder,
            Foreground = Muted,
            Cursor = new Cursor(StandardCursorType.Hand),
        };
        ToolTip.SetTip(copy, "复制这段代码");
        copy.Click += async (_, _) =>
        {
            if (TopLevel.GetTopLevel(this)?.Clipboard is { } clipboard)
            {
                await clipboard.SetTextAsync(code);
                copy.Content = "已复制";
            }
        };
        Grid.SetColumn(copy, 1);
        header.Children.Add(copy);
        stack.Children.Add(header);
        stack.Children.Add(new TextBlock
        {
            Text = code,
            FontSize = FontSize("FontMarkdownBase", 12.5),
            FontFamily = Mono,
            Foreground = CodeFg,
            TextWrapping = TextWrapping.Wrap,
        });
        return new Border
        {
            Background = CodeBg,
            BorderBrush = CodeBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(12, 10),
            Margin = new Thickness(0, 3),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Child = stack,
        };
    }

    /// <summary>
    /// 从主题令牌取字号；取不到就用调用方给的兜底值。
    /// 让 Markdown 的字号标度与窗口其余部分同源，避免各处各写一套。
    /// </summary>
    private static double FontSize(string resourceKey, double fallback)
    {
        if (Avalonia.Application.Current is { } app
            && app.TryFindResource(resourceKey, out var value)
            && value is double size)
        {
            return size;
        }
        return fallback;
    }

    private static TextBlock Paragraph(string text, double size, IBrush brush, bool bold = false, double top = 0)
    {
        var block = new TextBlock
        {
            TextWrapping = TextWrapping.Wrap,
            FontSize = size,
            LineHeight = Math.Round(size * 1.6),
            Foreground = brush,
            FontWeight = bold ? FontWeight.SemiBold : FontWeight.Normal,
            Margin = new Thickness(0, top, 0, 0),
        };
        AppendInlines(block.Inlines!, text);
        return block;
    }

    /// <summary>行内强调：**粗体**、*斜体*、`代码`。其余字符原样保留。</summary>
    private static void AppendInlines(InlineCollection inlines, string text)
    {
        var buffer = new StringBuilder();

        void FlushBuffer()
        {
            if (buffer.Length == 0)
            {
                return;
            }
            inlines.Add(new Run { Text = buffer.ToString() });
            buffer.Clear();
        }

        for (var i = 0; i < text.Length; i++)
        {
            if (text[i] == '[' && TryLink(text, i, out var labelEnd, out var urlEnd))
            {
                FlushBuffer();
                inlines.Add(new Run { Text = text[(i + 1)..labelEnd], Foreground = Accent });
                inlines.Add(new Run
                {
                    Text = $" ({text[(labelEnd + 2)..urlEnd]})",
                    Foreground = Muted,
                    FontSize = FontSize("FontMarkdownBase", 12.5),
                });
                i = urlEnd;
                continue;
            }

            if (text[i] == '`' && TryDelimiter(text, i, "`", out var codeEnd))
            {
                FlushBuffer();
                inlines.Add(new Run
                {
                    Text = text[(i + 1)..codeEnd],
                    FontFamily = Mono,
                    FontSize = FontSize("FontMarkdownCode", 12),
                    Foreground = CodeFg,
                    Background = CodeBg,
                });
                i = codeEnd;
                continue;
            }

            // **bold** 先于 *italic* 匹配，避免把双星号拆成两个斜体。
            if (text[i] == '*' && i + 1 < text.Length && text[i + 1] == '*'
                && TryDelimiter(text, i, "**", out var boldEnd))
            {
                FlushBuffer();
                inlines.Add(new Run { Text = text[(i + 2)..boldEnd], FontWeight = FontWeight.SemiBold });
                i = boldEnd + 1;
                continue;
            }

            if (text[i] == '*' && TryDelimiter(text, i, "*", out var italicEnd) && italicEnd > i + 1)
            {
                FlushBuffer();
                inlines.Add(new Run { Text = text[(i + 1)..italicEnd], FontStyle = FontStyle.Italic });
                i = italicEnd;
                continue;
            }

            if (text[i] == '_' && TryDelimiter(text, i, "_", out var underscoreEnd) && underscoreEnd > i + 1)
            {
                FlushBuffer();
                inlines.Add(new Run { Text = text[(i + 1)..underscoreEnd], FontStyle = FontStyle.Italic });
                i = underscoreEnd;
                continue;
            }

            buffer.Append(text[i]);
        }

        FlushBuffer();
    }

    /// <summary>[label](url)：标签按正文渲染，URL 以弱化文字附注；不生成可点击链接。</summary>
    private static bool TryLink(string text, int start, out int labelEnd, out int urlEnd)
    {
        labelEnd = -1;
        urlEnd = -1;
        var close = text.IndexOf(']', start + 1);
        if (close < 0 || close + 1 >= text.Length || text[close + 1] != '(')
        {
            return false;
        }
        var paren = text.IndexOf(')', close + 2);
        if (paren < 0)
        {
            return false;
        }
        labelEnd = close;
        urlEnd = paren;
        return close > start + 1;
    }

    private static bool TryDelimiter(string text, int start, string delimiter, out int end)
    {
        end = -1;
        var close = text.IndexOf(delimiter, start + delimiter.Length, StringComparison.Ordinal);
        if (close < start + delimiter.Length + 1)
        {
            return false;
        }
        // 强调标记不跨行配对：未闭合的标记按字面量保留。
        var newline = text.IndexOf('\n', start);
        if (newline >= 0 && close > newline)
        {
            return false;
        }
        end = close;
        return true;
    }
}
