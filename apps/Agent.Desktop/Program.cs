using System;
using System.IO;
using System.Runtime.InteropServices;
using Avalonia;

namespace FocusAgent.Desktop;

internal static class AppStartup
{
    /// <summary>由 --theme 指定的外观；null 表示按配置或默认深色。</summary>
    internal static string? Theme { get; set; }

    /// <summary>由 --workspace 指定的启动工作区；null 表示走默认通道自动连接。</summary>
    public static string? Workspace { get; set; }

    /// <summary>
    /// 由 --ui-probe 指定的自动化动作名。非空时窗口启动后会执行该动作、
    /// 写结果到 --probe-out，然后退出。用于验证「控件事件是否真的接到了处理器」——
    /// 合成鼠标点击在自动化环境里不可靠，进程内触发能给出确定答案。
    /// </summary>
    public static string? UiProbe { get; set; }

    /// <summary>--probe-out 指定的结果文件路径。</summary>
    public static string? ProbeOut { get; set; }

    /// <summary>--probe-hold 指定的保留秒数；大于 0 时探针跑完不立即退出，便于截图。</summary>
    public static int ProbeHoldSeconds { get; set; }

    /// <summary>
    /// --probe-tab 指定探针运行时抽屉停在哪一页（-1 表示不改）。
    /// 用参数而不是改 ui.json，避免验证流程写入用户偏好。
    /// </summary>
    public static int ProbeTabIndex { get; set; } = -1;

    /// <summary>探针启动时的偏好文件快照；退出前还原，避免验证改动用户设置。</summary>
    public static string? ProbePrefsBackup { get; set; }
}

internal static class Program
{
    // Windows DPI 上下文必须在任何窗口创建之前确定。清单里已经声明
    // PerMonitorV2，但宿主/代理进程以不同 DPI 上下文启动时，Win32 仍可能
    // 用虚拟化尺寸创建窗口，导致 Avalonia 按 1.5 倍渲染而窗口只有 1.0 倍
    // 物理像素——表现就是右侧被裁掉。这里显式设置，失败时保持平台默认。
    private const int PerMonitorAwareV2 = -4;

    [DllImport("user32.dll")]
    private static extern bool SetProcessDpiAwarenessContext(IntPtr context);

    [STAThread]
    public static void Main(string[] args)
    {
        if (OperatingSystem.IsWindows())
        {
            try { SetProcessDpiAwarenessContext(new IntPtr(PerMonitorAwareV2)); }
            catch (EntryPointNotFoundException) { }
            catch (DllNotFoundException) { }
        }

        // 无界面自检：不进 Avalonia 生命周期，也不碰用户数据目录。
        if (Array.IndexOf(args, "--self-check") >= 0)
        {
            Environment.Exit(RunSelfCheck(args));
            return;
        }

        var filtered = ExtractWorkspace(args, out var workspace);
        AppStartup.Workspace = workspace;
        // 外观：--theme light 或 ui.json 的 Theme 字段；缺省深色。
        var themeArg = ExtractOption(args, "--theme");
        AppStartup.Theme = string.Equals(themeArg, "light", StringComparison.OrdinalIgnoreCase)
            ? "light"
            : string.Equals(themeArg, "dark", StringComparison.OrdinalIgnoreCase)
                ? "dark"
                : null;
        AppStartup.Theme ??= Infrastructure.UiPreferences.Load().Theme;
        AppStartup.UiProbe = ExtractOption(args, "--ui-probe");
        AppStartup.ProbeOut = ExtractOption(args, "--probe-out");
        AppStartup.ProbeHoldSeconds = int.TryParse(ExtractOption(args, "--probe-hold"), out var holdSeconds)
            ? holdSeconds
            : 0;
        AppStartup.ProbeTabIndex = int.TryParse(ExtractOption(args, "--probe-tab"), out var probeTab)
            ? Math.Clamp(probeTab, -1, 6)
            : -1;
        BuildAvaloniaApp().StartWithClassicDesktopLifetime(filtered);
    }

    /// <summary>
    /// 跑无界面自检。先把数据目录指向临时目录：自检不得读写用户真实的
    /// transcripts/ui.json，跑完把临时目录删掉。
    /// </summary>
    private static int RunSelfCheck(string[] args)
    {
        // 本程序是 WinExe 子系统：标准输出不会挂到控制台，所以结果写到文件，
        // 同时用退出码表达成败（0 全通过，1 有失败，2 自检自身异常）。
        var reportPath = ExtractOption(args, "--self-check-out")
            ?? Path.Combine(Path.GetTempPath(), "agent-desktop-selfcheck.txt");
        var sandbox = Path.Combine(Path.GetTempPath(), "agent-desktop-selfcheck-" + Guid.NewGuid().ToString("N")[..8]);
        Directory.CreateDirectory(sandbox);
        var originalLocalAppData = Environment.GetEnvironmentVariable("LOCALAPPDATA");
        Environment.SetEnvironmentVariable("LOCALAPPDATA", sandbox);
        int exitCode;
        try
        {
            using var writer = new StreamWriter(reportPath, append: false, System.Text.Encoding.UTF8)
            {
                AutoFlush = true,
            };
            writer.WriteLine($"自检入口已进入（报告 {reportPath}）");
            // 看门狗：整段自检放到线程池跑，主线程只负责超时——即使某一步
            // 同步卡死（而不是异步挂起），这里也能超时收场。
            var run = Task.Run(() => SelfCheck.SelfCheckRunner.RunAsync(writer));
            if (!run.Wait(TimeSpan.FromSeconds(90)))
            {
                writer.WriteLine("FAIL  自检超时（90 秒未完成）");
                exitCode = 3;
            }
            else
            {
                exitCode = run.Result;
            }
            writer.WriteLine($"报告文件：{reportPath}");
        }
        catch (Exception failure)
        {
            try
            {
                File.AppendAllText(reportPath, $"自检自身异常：{failure}\n");
            }
            catch (IOException)
            {
                // 报告写不出去也不能吞掉退出码。
            }
            exitCode = 2;
        }
        finally
        {
            Environment.SetEnvironmentVariable("LOCALAPPDATA", originalLocalAppData);
            try
            {
                Directory.Delete(sandbox, recursive: true);
            }
            catch (IOException)
            {
                // 临时目录删不掉不影响自检结论。
            }
        }
        return exitCode;
    }

    /// <summary>取 `--名字 值` 形式的选项值。</summary>
    private static string? ExtractOption(string[] args, string name)
    {
        for (var i = 0; i < args.Length; i++)
        {
            if (args[i] == name && i + 1 < args.Length)
            {
                return args[i + 1];
            }
        }
        return null;
    }

    /// <summary>取走 --workspace &lt;path&gt;，其余参数原样交给 Avalonia。</summary>
    private static string[] ExtractWorkspace(string[] args, out string? workspace)
    {
        workspace = null;
        var kept = new System.Collections.Generic.List<string>(args.Length);
        for (var i = 0; i < args.Length; i++)
        {
            if (args[i] == "--workspace" && i + 1 < args.Length)
            {
                workspace = args[++i];
                continue;
            }
            kept.Add(args[i]);
        }
        return kept.ToArray();
    }

    public static AppBuilder BuildAvaloniaApp() => AppBuilder.Configure<App>()
        .UsePlatformDetect()
        .WithInterFont()
        .LogToTrace();
}
