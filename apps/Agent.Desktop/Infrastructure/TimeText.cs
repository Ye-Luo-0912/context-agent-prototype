using System;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 相对时间文案：只做展示格式化，不产生任何事实判断。
/// 放在基础设施层，避免多个 ViewModel 各写一份。
/// </summary>
public static class TimeText
{
    public static string Relative(DateTime? localTime) => localTime is not { } value
        ? string.Empty
        : (DateTime.Now - value) switch
        {
            var age when age < TimeSpan.FromMinutes(1) => "刚刚",
            var age when age < TimeSpan.FromHours(1) => $"{(int)age.TotalMinutes} 分钟前",
            var age when age < TimeSpan.FromDays(1) => $"{(int)age.TotalHours} 小时前",
            _ => value.ToString("M-d"),
        };

    public static DateTime? Later(DateTime? left, DateTime? right) => (left, right) switch
    {
        ({ } a, { } b) => a > b ? a : b,
        ({ } a, null) => a,
        (null, { } b) => b,
        _ => null,
    };
}
