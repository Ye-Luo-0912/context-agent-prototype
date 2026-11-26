namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 当前外观标记。在创建窗口之前由 <c>App.ApplyTheme</c> 写入一次。
/// 只影响颜色的选择，不参与任何业务判断。
/// </summary>
public static class AppTheme
{
    public static bool IsLight { get; set; }
}