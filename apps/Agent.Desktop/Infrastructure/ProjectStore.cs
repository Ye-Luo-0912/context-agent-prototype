using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 本机最近项目列表：只记录路径与打开时间，不保存任何运行时事实。
/// 读取失败一律回退空列表，不影响连接。
/// </summary>
public static class ProjectStore
{
    public sealed record Entry(string Path, string Name, DateTime LastOpenedUtc, bool Pinned = false);

    private const int MaxEntries = 20;

    private static string FilePath =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "projects.json");

    public static IReadOnlyList<Entry> Load()
    {
        try
        {
            if (!File.Exists(FilePath))
            {
                return [];
            }
            var entries = JsonSerializer.Deserialize<List<Entry>>(File.ReadAllText(FilePath)) ?? [];
            return entries
                .Where(entry => entry.Path.Length > 0)
                .OrderByDescending(entry => entry.Pinned)
                .ThenByDescending(entry => entry.LastOpenedUtc)
                .Take(MaxEntries)
                .ToList();
        }
        catch (Exception)
        {
            return [];
        }
    }

    /// <summary>记录一次打开：同路径覆盖时间，最近的排最前。</summary>
    public static void Touch(string path)
    {
        try
        {
            var normalized = Path.GetFullPath(path).TrimEnd('\\', '/');
            var entries = Load()
                .Where(entry => !string.Equals(
                    entry.Path.TrimEnd('\\', '/'), normalized, StringComparison.OrdinalIgnoreCase))
                .ToList();
            entries.Insert(0, new Entry(normalized, NameOf(normalized), DateTime.UtcNow));
            Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
            File.WriteAllText(FilePath, JsonSerializer.Serialize(entries.Take(MaxEntries)));
        }
        catch (Exception)
        {
        }
    }

    /// <summary>置顶/取消置顶一个最近项目（纯本机偏好）。</summary>
    public static void SetPinned(string path, bool pinned)
    {
        try
        {
            var normalized = Path.GetFullPath(path).TrimEnd('\\', '/');
            var entries = Load().Select(entry => string.Equals(
                    entry.Path.TrimEnd('\\', '/'), normalized, StringComparison.OrdinalIgnoreCase)
                ? entry with { Pinned = pinned }
                : entry).ToList();
            Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
            File.WriteAllText(FilePath, JsonSerializer.Serialize(entries));
        }
        catch (Exception)
        {
        }
    }

    public static void Remove(string path)
    {
        try
        {
            var normalized = Path.GetFullPath(path).TrimEnd('\\', '/');
            var entries = Load()
                .Where(entry => !string.Equals(
                    entry.Path.TrimEnd('\\', '/'), normalized, StringComparison.OrdinalIgnoreCase))
                .ToList();
            Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
            File.WriteAllText(FilePath, JsonSerializer.Serialize(entries));
        }
        catch (Exception)
        {
        }
    }

    public static string NameOf(string path)
    {
        var trimmed = path.TrimEnd('\\', '/');
        var index = trimmed.LastIndexOfAny(['\\', '/']);
        var name = index >= 0 ? trimmed[(index + 1)..] : trimmed;
        return name.Length > 0 ? name : trimmed;
    }
}
