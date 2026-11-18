using System.Collections.ObjectModel;
using System.IO;
using System.Text;
using System.Windows.Input;
using Avalonia.Media;
using FocusAgent.Client;
using FocusAgent.Desktop.Fixture;
using FocusAgent.Desktop.Infrastructure;


namespace FocusAgent.Desktop.ViewModels;

/// <summary>一条本机日志。等级只影响配色与过滤，不改变文本。</summary>
public sealed class LogLine
{
    public required string Text { get; init; }

    public LogLevel Level => Classify(Text);

    public static LogLevel Classify(string text)
    {
        if (text.Contains("失败", StringComparison.Ordinal)
            || text.Contains("错误", StringComparison.Ordinal)
            || text.Contains("结束：", StringComparison.Ordinal)
            || text.Contains("error", StringComparison.OrdinalIgnoreCase)
            || text.Contains("failed", StringComparison.OrdinalIgnoreCase))
        {
            return LogLevel.Error;
        }
        if (text.Contains("警告", StringComparison.Ordinal)
            || text.Contains("降级", StringComparison.Ordinal)
            || text.Contains("丢失", StringComparison.Ordinal)
            || text.Contains("warn", StringComparison.OrdinalIgnoreCase))
        {
            return LogLevel.Warn;
        }
        return LogLevel.Info;
    }

    public Avalonia.Media.IBrush Foreground => Level switch
    {
        LogLevel.Error => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#E8A0A0")),
        LogLevel.Warn => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#C9A85E")),
        _ => new Avalonia.Media.SolidColorBrush(Avalonia.Media.Color.Parse("#9AA0A8")),
    };
}

public enum LogLevel
{
    Info,
    Warn,
    Error,
}

