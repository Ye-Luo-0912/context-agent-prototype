using Avalonia;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;
using Avalonia.Markup.Xaml.Styling;
using FocusAgent.Desktop.Infrastructure;
using FocusAgent.Desktop.ViewModels;

namespace FocusAgent.Desktop;

public class App : Application
{
    public override void Initialize()
    {
        AvaloniaXamlLoader.Load(this);
    }

    public override void OnFrameworkInitializationCompleted()
    {
        ApplyTheme();

        if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime desktop)
        {
            desktop.MainWindow = new MainWindow
            {
                DataContext = new MainWindowViewModel(),
            };
        }

        base.OnFrameworkInitializationCompleted();
    }
    /// <summary>
    /// 按启动参数/配置选择外观。
    /// 必须在创建窗口之前换掉字典：界面用的是 StaticResource，创建后再换不会重解析。
    /// 因此目前切换需要重启，界面上会明确这么写。
    /// </summary>
    /// <summary>
    /// 试点：运行时切换外观。只对用 DynamicResource 引用的控件生效；
    /// 仍用 StaticResource 的地方保持旧值（这正是需要评估的工作量）。
    /// </summary>
    internal void SwitchThemeForProbe(bool light)
    {
        AppTheme.IsLight = light;
        RequestedThemeVariant = light ? Avalonia.Styling.ThemeVariant.Light : Avalonia.Styling.ThemeVariant.Dark;
        var dictionaries = Resources.MergedDictionaries;
        for (var index = dictionaries.Count - 1; index >= 0; index--)
        {
            if (dictionaries[index] is ResourceInclude include
                && include.Source?.ToString().EndsWith("ThemeLight.axaml", StringComparison.OrdinalIgnoreCase) == true)
            {
                dictionaries.RemoveAt(index);
            }
        }
        if (!light)
        {
            return;
        }
        dictionaries.Add(new ResourceInclude(new Uri("avares://Agent.Desktop/"))
        {
            Source = new Uri("avares://Agent.Desktop/ThemeLight.axaml"),
        });
    }

    private void ApplyTheme()
    {
        var light = string.Equals(AppStartup.Theme, "light", StringComparison.OrdinalIgnoreCase);
        AppTheme.IsLight = light;
        // Fluent 自带的控件（TabItem、TextBox 占位、下拉框等）跟随变体渲染。
        // 不设这一行时，浅色字典生效但 Fluent 仍按深色画，页签与占位文字会淡到看不见。
        RequestedThemeVariant = light ? Avalonia.Styling.ThemeVariant.Light : Avalonia.Styling.ThemeVariant.Dark;
        if (!light)
        {
            return;
        }
        // 浅色字典**叠加**在深色之上，只覆盖颜色键。
        // 字体、字号、圆角、高度这类令牌与外观无关，继续由 Theme.axaml 提供——
        // 所以这里不清空已有字典（清空会让这些键缺位，StaticResource 直接抛）。
        var theme = new ResourceInclude(new Uri("avares://Agent.Desktop/"))
        {
            Source = new Uri("avares://Agent.Desktop/ThemeLight.axaml"),
        };
        Resources.MergedDictionaries.Add(theme);
    }
}