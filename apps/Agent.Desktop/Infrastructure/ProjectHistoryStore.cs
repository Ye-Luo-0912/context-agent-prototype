using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 按工作区保存的「最近对话」索引。
///
/// 职责单一：只做持久化。左栏如何展示、点击后如何切换由 ViewModel 决定。
/// 记录的都是客户端观察到的快照事实（task id、目标、最后观察时间、状态），
/// 不推断完成，也不替代服务端历史。读写失败一律降级为空，不阻塞连接。
/// </summary>
public static class ProjectHistoryStore
{
    public sealed record Conversation(
        string TaskId,
        string Goal,
        string Status,
        DateTime LastSeenUtc,
        string? Note = null);

    private sealed record FileShape(Dictionary<string, List<Conversation>> Projects);

    private const int MaxPerProject = 40;

    private static string FilePath =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "history.json");

    private static Dictionary<string, List<Conversation>> LoadAll()
    {
        try
        {
            if (!File.Exists(FilePath))
            {
                return new Dictionary<string, List<Conversation>>(StringComparer.OrdinalIgnoreCase);
            }
            var shape = JsonSerializer.Deserialize<FileShape>(File.ReadAllText(FilePath));
            return shape?.Projects is { } projects
                ? new Dictionary<string, List<Conversation>>(projects, StringComparer.OrdinalIgnoreCase)
                : new Dictionary<string, List<Conversation>>(StringComparer.OrdinalIgnoreCase);
        }
        catch (Exception)
        {
            return new Dictionary<string, List<Conversation>>(StringComparer.OrdinalIgnoreCase);
        }
    }

    /// <summary>
    /// 用一次快照**合并**该项目的历史。
    ///
    /// 关键不变量：快照里没有某个任务，不等于它被删除——宿主重启后内存任务
    /// 本来就会消失。所以这里只新增/更新，不删除；否则每次切到一个新宿主都会
    /// 把该项目的历史清空。最后观察时间沿用以避免整队刷成「刚刚」。
    /// </summary>
    public static void Record(
        string workspaceRoot,
        IEnumerable<(string TaskId, string Goal, string Status)> tasks,
        DateTime observedAtUtc)
    {
        if (string.IsNullOrWhiteSpace(workspaceRoot))
        {
            return;
        }

        try
        {
            var key = Normalize(workspaceRoot);
            var all = LoadAll();
            var existing = all.TryGetValue(key, out var stored)
                ? stored.ToDictionary(item => item.TaskId, StringComparer.Ordinal)
                : new Dictionary<string, Conversation>(StringComparer.Ordinal);

            var merged = new Dictionary<string, Conversation>(existing, StringComparer.Ordinal);
            foreach (var task in tasks)
            {
                merged[task.TaskId] = merged.TryGetValue(task.TaskId, out var previous)
                    ? new Conversation(task.TaskId, task.Goal, task.Status, previous.LastSeenUtc, previous.Note)
                    : new Conversation(task.TaskId, task.Goal, task.Status, observedAtUtc);
            }

            all[key] = merged.Values
                .OrderByDescending(item => item.LastSeenUtc)
                .Take(MaxPerProject)
                .ToList();
            Persist(all);
        }
        catch (Exception)
        {
        }
    }

    /// <summary>读取某项目最近的对话（不含当前正在连接的项目也不过滤，由调用方决定）。</summary>
    public static IReadOnlyList<Conversation> Recent(string workspaceRoot, int max)
    {
        if (string.IsNullOrWhiteSpace(workspaceRoot))
        {
            return [];
        }
        var all = LoadAll();
        return all.TryGetValue(Normalize(workspaceRoot), out var stored)
            ? stored.OrderByDescending(item => item.LastSeenUtc).Take(max).ToList()
            : [];
    }

    /// <summary>清空所有项目的本机历史索引。</summary>
    public static void ForgetAll()
    {
        try
        {
            Persist(new Dictionary<string, List<Conversation>>(StringComparer.OrdinalIgnoreCase));
        }
        catch (Exception)
        {
        }
    }

    /// <summary>写入/清除本机备注（只动本机索引，不改服务端目标）。</summary>
    public static void SetNote(string workspaceRoot, string taskId, string? note)
    {
        try
        {
            var all = LoadAll();
            if (!all.TryGetValue(Normalize(workspaceRoot), out var stored))
            {
                return;
            }
            var trimmed = string.IsNullOrWhiteSpace(note) ? null : note.Trim();
            all[Normalize(workspaceRoot)] = stored
                .Select(item => string.Equals(item.TaskId, taskId, StringComparison.Ordinal)
                    ? item with { Note = trimmed }
                    : item)
                .ToList();
            Persist(all);
        }
        catch (Exception)
        {
        }
    }

    /// <summary>
    /// 清理没有本机备注的历史条目，返回各项目删除的条数合计。
    /// 只动历史索引：回放缓存与服务端任务都不受影响。
    /// </summary>
    public static int PruneWithoutNote()
    {
        try
        {
            var all = LoadAll();
            var removed = 0;
            foreach (var key in all.Keys.ToList())
            {
                var kept = all[key]
                    .Where(item => !string.IsNullOrWhiteSpace(item.Note))
                    .ToList();
                removed += all[key].Count - kept.Count;
                if (kept.Count == 0)
                {
                    all.Remove(key);
                }
                else
                {
                    all[key] = kept;
                }
            }
            if (removed > 0)
            {
                Persist(all);
            }
            return removed;
        }
        catch (Exception)
        {
            return 0;
        }
    }

    /// <summary>导出全部本机历史（含备注、置顶不在此）；只读快照，不改动任何数据。</summary>
    public static IReadOnlyDictionary<string, IReadOnlyList<Conversation>> SnapshotAll()
    {
        var all = LoadAll();
        return all.ToDictionary(
            pair => pair.Key,
            pair => (IReadOnlyList<Conversation>)pair.Value
                .OrderByDescending(item => item.LastSeenUtc)
                .ToList(),
            StringComparer.OrdinalIgnoreCase);
    }

    /// <summary>从某项目的历史里移除一次对话（只动本机索引）。</summary>
    public static void ForgetConversation(string workspaceRoot, string taskId)
    {
        try
        {
            var all = LoadAll();
            if (!all.TryGetValue(Normalize(workspaceRoot), out var stored))
            {
                return;
            }
            all[Normalize(workspaceRoot)] = stored
                .Where(item => !string.Equals(item.TaskId, taskId, StringComparison.Ordinal))
                .ToList();
            Persist(all);
        }
        catch (Exception)
        {
        }
    }

    public static void Forget(string workspaceRoot)
    {
        try
        {
            var all = LoadAll();
            if (all.Remove(Normalize(workspaceRoot)))
            {
                Persist(all);
            }
        }
        catch (Exception)
        {
        }
    }

    private static void Persist(Dictionary<string, List<Conversation>> all)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
        File.WriteAllText(FilePath, JsonSerializer.Serialize(new FileShape(all)));
    }

    private static string Normalize(string path)
    {
        try
        {
            return Path.GetFullPath(path).TrimEnd('\\', '/');
        }
        catch (Exception)
        {
            return path.TrimEnd('\\', '/');
        }
    }
}
