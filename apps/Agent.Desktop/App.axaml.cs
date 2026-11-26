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
        var theme = new ResourceInclude(new Uri("avares://Agent.Desktop/"))
        {
            Source = new Uri("avares://Agent.Desktop/ThemeLight.axaml"),
        };
        var dictionaries = Resources.MergedDictionaries;
        dictionaries.Clear();
        dictionaries.Add(theme);
    }
}