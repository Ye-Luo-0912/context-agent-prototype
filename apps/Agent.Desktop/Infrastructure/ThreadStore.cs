using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 本机「会话线程」：把同一段连续对话里的多个任务串成一条线索。
///
/// 为什么要它：契约里 work.submit 永远创建**新任务**，work.continue 只沿当前
/// 任务的原目标继续，两者都不能表达「在同一段对话里追加一轮」。所以线程是纯
/// 客户端的分组概念——每个任务仍是独立的服务端事实，线程只决定它们显示在哪
/// 一条对话里。这里不推断任何任务状态。
///
/// 存储只在本机用户目录，不进工作区、不上传。
/// </summary>
public static class ThreadStore
{
    public sealed record Thread(
        string ThreadId,
        string WorkspaceRoot,
        string Title,
        IReadOnlyList<string> TaskIds,
        DateTime LastActivityUtc);

    private sealed record FileShape(List<Thread> Threads);

    private const int MaxThreadsPerWorkspace = 60;

    private static string FilePath =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "threads.json");

    public static IReadOnlyList<Thread> Load()
    {
        try
        {
            if (!File.Exists(FilePath))
            {
                return [];
            }
            var shape = JsonSerializer.Deserialize<FileShape>(File.ReadAllText(FilePath));
            return shape?.Threads ?? [];
        }
        catch (Exception)
        {
            return [];
        }
    }

    /// <summary>某工作区的线程，最近活动在前。</summary>
    public static IReadOnlyList<Thread> ForWorkspace(string workspaceRoot)
    {
        var key = Normalize(workspaceRoot);
        return Load()
            .Where(thread => string.Equals(Normalize(thread.WorkspaceRoot), key, StringComparison.OrdinalIgnoreCase))
            .OrderByDescending(thread => thread.LastActivityUtc)
            .Take(MaxThreadsPerWorkspace)
            .ToList();
    }

    /// <summary>按线程 id 查找（跨工作区）。</summary>
    public static Thread? Find(string threadId) =>
        Load().FirstOrDefault(thread => string.Equals(thread.ThreadId, threadId, StringComparison.Ordinal));

    /// <summary>某个任务属于哪条线程；找不到返回 null。</summary>
    public static Thread? ForTask(string taskId) =>
        Load().FirstOrDefault(thread => thread.TaskIds.Contains(taskId, StringComparer.Ordinal));

    /// <summary>新建线程并把首个任务挂上。</summary>
    public static Thread Create(string workspaceRoot, string title, string taskId)
    {
        var thread = new Thread(
            Guid.NewGuid().ToString("N"),
            Normalize(workspaceRoot),
            Truncate(title),
            [taskId],
            DateTime.UtcNow);
        try
        {
            var all = Load().ToList();
            all.Insert(0, thread);
            Persist(all);
        }
        catch (Exception)
        {
        }
        return thread;
    }

    /// <summary>把任务追加到已有线程（同一任务不会重复追加）。</summary>
    public static void AppendTask(string threadId, string taskId, string? title = null)
    {
        try
        {
            var all = Load().ToList();
            var index = all.FindIndex(thread => string.Equals(thread.ThreadId, threadId, StringComparison.Ordinal));
            if (index < 0)
            {
                return;
            }
            var current = all[index];
            var tasks = current.TaskIds.Contains(taskId, StringComparer.Ordinal)
                ? current.TaskIds
                : [.. current.TaskIds, taskId];
            all[index] = current with
            {
                TaskIds = tasks,
                Title = title is { Length: > 0 } && current.Title.Length == 0 ? Truncate(title) : current.Title,
                LastActivityUtc = DateTime.UtcNow,
            };
            Persist(all);
        }
        catch (Exception)
        {
        }
    }

    /// <summary>刷新线程的最后活动时间（不改变任务列表）。</summary>
    public static void Touch(string threadId)
    {
        try
        {
            var all = Load().ToList();
            var index = all.FindIndex(thread => string.Equals(thread.ThreadId, threadId, StringComparison.Ordinal));
            if (index < 0)
            {
                return;
            }
            all[index] = all[index] with { LastActivityUtc = DateTime.UtcNow };
            Persist(all);
        }
        catch (Exception)
        {
        }
    }

    public static void Remove(string threadId)
    {
        try
        {
            var all = Load().Where(thread => !string.Equals(thread.ThreadId, threadId, StringComparison.Ordinal)).ToList();
            Persist(all);
        }
        catch (Exception)
        {
        }
    }

    public static void RemoveAll()
    {
        try
        {
            Persist([]);
        }
        catch (Exception)
        {
        }
    }

    private static void Persist(List<Thread> threads)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
        File.WriteAllText(FilePath, JsonSerializer.Serialize(new FileShape(threads)));
    }

    private static string Truncate(string text)
    {
        var trimmed = text.Trim();
        return trimmed.Length <= 80 ? trimmed : trimmed[..80] + "…";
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
