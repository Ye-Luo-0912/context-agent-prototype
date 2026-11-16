using System;
using System.IO;
using System.Text.Json;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 本机保存的 MCP 配置路径。
///
/// 为什么需要它：宿主本身不内置联网工具，外部能力（含 web 搜索）只能通过
/// MCP 服务器接入，而 MCP 是**启动参数**（--mcp-config &lt;file&gt;）。桌面端
/// 把这个路径记在本机，拉起宿主时带上；换配置后需要重新拉起宿主才生效。
///
/// 这里只存一个路径，不解析、不校验 MCP 声明——解析与失败关闭由宿主负责。
/// </summary>
public static class McpConfigStore
{
    private sealed record Shape(string ConfigPath);

    private static string SettingsPath =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "mcp.json");

    /// <summary>已配置且文件仍存在的 MCP 配置路径；否则 null。</summary>
    public static string? ConfiguredPath
    {
        get
        {
            var path = StoredPath;
            return path is { Length: > 0 } && File.Exists(path) ? path : null;
        }
    }

    /// <summary>记录下来的路径（即使文件已不存在），用于界面提示。</summary>
    public static string? StoredPath
    {
        get
        {
            try
            {
                if (!File.Exists(SettingsPath))
                {
                    return null;
                }
                var shape = JsonSerializer.Deserialize<Shape>(File.ReadAllText(SettingsPath));
                return shape?.ConfigPath;
            }
            catch (Exception)
            {
                return null;
            }
        }
    }

    public static void Set(string? configPath)
    {
        try
        {
            if (string.IsNullOrWhiteSpace(configPath))
            {
                Clear();
                return;
            }
            Directory.CreateDirectory(Path.GetDirectoryName(SettingsPath)!);
            File.WriteAllText(
                SettingsPath,
                JsonSerializer.Serialize(new Shape(Path.GetFullPath(configPath))));
        }
        catch (Exception)
        {
        }
    }

    public static void Clear()
    {
        try
        {
            if (File.Exists(SettingsPath))
            {
                File.Delete(SettingsPath);
            }
        }
        catch (Exception)
        {
        }
    }
}
