using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 本机「任务首次/最后被观察」索引。
///
/// 为什么需要：快照里的任务没有时间字段，本机回放只覆盖有对话的任务。
/// 外部入口新建的任务既没有回放也没有服务端时间，只能按本机观察时间分组，
/// 否则会掉进「更早」。这里只记录本机观察，不代表服务端事实。
/// </summary>
public static class TaskObservationStore
{
    public sealed record Entry(DateTime FirstSeenUtc, DateTime LastSeenUtc);

    private const int MaxEntries = 500;
    private static readonly Dictionary<string, Entry> Cache = new(StringComparer.Ordinal);
    private static bool _loaded;

    private static string FilePath =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "tasks-index.json");

    private static void EnsureLoaded()
    {
        if (_loaded)
        {
            return;
        }
        _loaded = true;
        try
        {
            if (File.Exists(FilePath))
            {
                var stored = JsonSerializer.Deserialize<Dictionary<string, Entry>>(File.ReadAllText(FilePath));
                if (stored is not null)
                {
                    foreach (var pair in stored)
                    {
                        Cache[pair.Key] = pair.Value;
                    }
                }
            }
        }
        catch (Exception)
        {
        }
    }

    /// <summary>记录一次观察；只有新任务或焦点变化才落盘，避免每次快照都写文件。</summary>
    public static void Touch(IEnumerable<string> taskIds, string? focusTaskId)
    {
        EnsureLoaded();
        var now = DateTime.UtcNow;
        var changed = false;
        foreach (var id in taskIds)
        {
            if (!Cache.TryGetValue(id, out var entry))
            {
                Cache[id] = new Entry(now, now);
                changed = true;
                continue;
            }
            if (string.Equals(id, focusTaskId, StringComparison.Ordinal))
            {
                Cache[id] = entry with { LastSeenUtc = now };
                changed = true;
            }
        }

        if (Cache.Count > MaxEntries)
        {
            foreach (var stale in Cache
                         .OrderBy(pair => pair.Value.LastSeenUtc)
                         .Take(Cache.Count - MaxEntries)
                         .Select(pair => pair.Key)
                         .ToList())
            {
                Cache.Remove(stale);
            }
            changed = true;
        }

        if (changed)
        {
            Save();
        }
    }

    /// <summary>本机最后观察时间；没有记录返回 null（不编造时间）。</summary>
    public static DateTime? LastSeen(string taskId)
    {
        EnsureLoaded();
        return Cache.TryGetValue(taskId, out var entry)
            ? entry.LastSeenUtc.ToLocalTime()
            : null;
    }

    /// <summary>清空本机观察索引（清空本机数据时使用）。</summary>
    public static void Clear()
    {
        EnsureLoaded();
        Cache.Clear();
        Save();
    }

    private static void Save()
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
            File.WriteAllText(FilePath, JsonSerializer.Serialize(Cache));
        }
        catch (Exception)
        {
        }
    }
}
