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
        bool WindowMaximized = false);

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
                if (state is not null
                    && state.InspectorTabIndex is >= 0 and <= 6
                    && state.InspectorWidth is >= 320 and <= 560
                    && state.PermissionMode is >= 0 and <= 2
                    && IsUsableSize(state.WindowWidth, state.WindowHeight))
                {
                    return state;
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
                Math.Clamp(inspectorWidth, 320, 560),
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
