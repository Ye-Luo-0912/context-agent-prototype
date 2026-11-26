using System;
using System.IO;
using System.Text.Json;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 纯视图偏好（抽屉开关、选中页等）：只记录界面状态，不承载任何运行时事实。
/// 读写失败一律回退默认值，不影响连接或任务。
/// </summary>
public static class UiPreferences
{
    public const double DefaultWindowWidth = 1180;
    public const double DefaultWindowHeight = 800;

    public sealed record State(
        bool InspectorOpen,
        int InspectorTabIndex,
        double InspectorWidth = 400,
        int PermissionMode = 0,
        bool StopHostsOnExit = true,
        double WindowWidth = DefaultWindowWidth,
        double WindowHeight = DefaultWindowHeight,
        bool WindowMaximized = false,
        string Theme = "dark");

    /// <summary>
    /// 偏好文件的原始内容快照。探针模式用它把「应用自己写进去的偏好」还原，
    /// 让验证流程不留副作用。
    /// </summary>
    public static string CaptureRawText()
    {
        try
        {
            return File.Exists(PathFile) ? File.ReadAllText(PathFile) : string.Empty;
        }
        catch (Exception)
        {
            return string.Empty;
        }
    }

    /// <summary>把偏好文件还原成给定内容；空字符串表示原本没有该文件。</summary>
    public static void RestoreRawText(string raw)
    {
        try
        {
            if (raw.Length == 0)
            {
                if (File.Exists(PathFile))
                {
                    File.Delete(PathFile);
                }
                return;
            }
            Directory.CreateDirectory(System.IO.Path.GetDirectoryName(PathFile)!);
            File.WriteAllText(PathFile, raw);
        }
        catch (Exception)
        {
            // 还原失败不影响探针结论，也不应让进程崩溃。
        }
    }

    private static string PathFile =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "ui.json");

    public static State Load()
    {
        try
        {
            if (File.Exists(PathFile))
            {
                var state = JsonSerializer.Deserialize<State>(File.ReadAllText(PathFile));
                if (state is not null)
                {
                    // 逐项夹紧，而不是「有一项不合法就整份丢弃」：
                    // 以前窗口尺寸被手动改成过小的值，会让抽屉开关、标签页、宽度一起被重置，
                    // 用户看到的是「配置莫名其妙全没了」。
                    var usableSize = IsUsableSize(state.WindowWidth, state.WindowHeight);
                    return state with
                    {
                        InspectorTabIndex = Math.Clamp(state.InspectorTabIndex, 0, 6),
                        InspectorWidth = Math.Clamp(state.InspectorWidth, 320, 760),
                        PermissionMode = Math.Clamp(state.PermissionMode, 0, 2),
                        Theme = state.Theme == "light" ? "light" : "dark",
                        WindowWidth = usableSize ? state.WindowWidth : DefaultWindowWidth,
                        WindowHeight = usableSize ? state.WindowHeight : DefaultWindowHeight,
                    };
                }
            }
        }
        catch (Exception)
        {
        }
        return new State(false, 0, 400, 0, true);
    }

    public static void Save(bool inspectorOpen, int inspectorTabIndex, double inspectorWidth,
        int permissionMode, bool stopHostsOnExit = true)
    {
        try
        {
            // 保全已记录的窗口尺寸：视图偏好与窗口状态分开写，互不覆盖。
            var existing = Load();
            Write(new State(
                inspectorOpen,
                Math.Clamp(inspectorTabIndex, 0, 6),
                Math.Clamp(inspectorWidth, 320, 760),
                Math.Clamp(permissionMode, 0, 2),
                stopHostsOnExit,
                existing.WindowWidth,
                existing.WindowHeight,
                existing.WindowMaximized));
        }
        catch (Exception)
        {
        }
    }

    /// <summary>保存窗口尺寸/最大化；尺寸非法时保留原值。</summary>
    /// <summary>
    /// 只更新外观字段，其余保持不变。
    /// 外观在启动时应用，所以界面会明确写「重启后生效」。
    /// </summary>
    public static void SaveTheme(string theme)
    {
        var state = Load();
        Write(state with { Theme = theme == "light" ? "light" : "dark" });
    }

    public static void SaveWindow(double width, double height, bool maximized)
    {
        try
        {
            var existing = Load();
            var usable = IsUsableSize(width, height);
            Write(existing with
            {
                WindowWidth = usable ? width : existing.WindowWidth,
                WindowHeight = usable ? height : existing.WindowHeight,
                WindowMaximized = maximized,
            });
        }
        catch (Exception)
        {
        }
    }

    private static bool IsUsableSize(double width, double height) =>
        width is >= 900 and <= 8000 && height is >= 600 and <= 6000;

    private static void Write(State state)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(PathFile)!);
        File.WriteAllText(PathFile, JsonSerializer.Serialize(state));
    }
}
