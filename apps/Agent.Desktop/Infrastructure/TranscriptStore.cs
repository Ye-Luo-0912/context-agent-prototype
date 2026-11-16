using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Text.Json.Serialization;
using FocusAgent.Desktop.ViewModels;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 客户端侧对话缓存：按 task id 保存本机观察到的消息与工具步骤，重开窗口后
/// 回放。它不是权威来源——回合、任务与完成状态仍以 Runtime 快照和 Core 为准；
/// 这里只保存渲染投影，且只在本地用户目录，不进工作区、不上传。
/// </summary>
public static class TranscriptStore
{
    private static readonly JsonSerializerOptions Options = new()
    {
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };

    private const int MaxRowsPerTask = 400;

    private static string Root =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "transcripts");

    private sealed record RowDto(
        string Kind,
        string Time,
        string? Text,
        string? Name,
        string? Detail,
        string? State,
        bool Failed,
        string? At = null,
        string? Target = null,
        string? Body = null,
        string? Duration = null,
        string? LineStat = null,
        string? Diff = null,
        string? EditStat = null);

    /// <summary>该 key 是否有非空回放缓存。</summary>
    public static bool Has(string key)
    {
        try
        {
            var path = PathFor(key);
            return File.Exists(path) && new FileInfo(path).Length > 8;
        }
        catch (Exception)
        {
            return false;
        }
    }

    public static List<TranscriptRow> Load(string taskId)
    {
        var rows = new List<TranscriptRow>();
        var path = PathFor(taskId);
        if (!File.Exists(path))
        {
            return rows;
        }
        try
        {
            var json = File.ReadAllText(path);
            var items = JsonSerializer.Deserialize<List<RowDto>>(json, Options) ?? new List<RowDto>();
            foreach (var item in items)
            {
                var at = ParseAt(item.At, item.Time);
                switch (item.Kind)
                {
                    case "day" when item.Text is not null:
                        rows.Add(new DayDividerRow { Label = item.Text, TimeLabel = item.Time, At = at });
                        break;
                    case "turn" when item.Text is not null:
                        rows.Add(new TurnSummaryRow
                        {
                            DurationText = item.Text,
                            OutcomeText = item.Detail ?? "本轮结束",
                            IsFailed = item.Failed,
                            IsCancelled = item.Detail == "本轮取消",
                            TimeLabel = item.Time,
                            At = at,
                        });
                        break;
                    case "user" when item.Text is not null:
                        rows.Add(new UserMessageRow { Text = item.Text, TimeLabel = item.Time, At = at });
                        break;
                    case "assistant" when item.Text is not null:
                        rows.Add(new AssistantMessageRow
                        {
                            Text = item.Text, IsStreaming = false, TimeLabel = item.Time, At = at,
                        });
                        break;
                    case "tool" when item.Name is not null:
                        rows.Add(new ToolCallRow
                        {
                            Name = item.Name,
                            // 目标（路径/命令）要一起回放，否则历史里只剩「已读取」而看不出读取了什么。
                            Target = item.Target ?? string.Empty,
                            Detail = item.Detail ?? string.Empty,
                            // 正文/耗时/行数差也要回放，否则重新打开会话只剩状态标签。
                            ModelContent = item.Body ?? string.Empty,
                            DurationText = item.Duration ?? string.Empty,
                            LineStat = item.LineStat ?? string.Empty,
                            EditStat = item.EditStat ?? string.Empty,
                            // 回放里不可能有仍在运行的工具：把当时的「运行中」标成
                            // 「已中断」，避免重新打开历史对话时看到假的进度条。
                            State = item.State switch
                            {
                                null => "完成",
                                "运行中" => "已中断",
                                var state => state,
                            },
                            IsFailed = item.Failed,
                            TimeLabel = item.Time,
                            At = at,
                        });
                        if (item.Diff is { Length: > 0 } diffText)
                        {
                            ((ToolCallRow)rows[^1]).RestoreDiff(diffText);
                        }
                        break;
                    case "notice" when item.Text is not null:
                        rows.Add(new NoticeRow { Text = item.Text, TimeLabel = item.Time, At = at });
                        break;
                }
            }
        }
        catch (Exception)
        {
            // 缓存损坏只损失本地回放：不阻塞连接，也不伪造历史。
            return new List<TranscriptRow>();
        }
        return Regroup(Dedupe(rows));
    }

    /// <summary>
    /// 回放重建工具分组：与实时路径用同一个分类函数，保证历史对话和当前对话
    /// 的分组形态一致。分组的默认展开状态与实时一致（展开）。
    /// </summary>
    private static List<TranscriptRow> Regroup(List<TranscriptRow> rows)
    {
        var result = new List<TranscriptRow>(rows.Count);
        ToolGroupRow? current = null;
        foreach (var row in rows)
        {
            if (row is ToolCallRow tool)
            {
                var kind = ToolGroupRow.Classify(tool.Name, tool.Target);
                if (current is null || current.Kind != kind)
                {
                    current = new ToolGroupRow { Kind = kind };
                    result.Add(current);
                }
                current.Children.Add(tool);
                current.Refresh();
                continue;
            }
            current = null;
            result.Add(row);
        }
        return result;
    }

    /// <summary>历史缺陷留下的相邻重复用户行（幂等重提）在回放时折叠一次。</summary>
    private static List<TranscriptRow> Dedupe(List<TranscriptRow> rows)
    {
        var result = new List<TranscriptRow>(rows.Count);
        foreach (var row in rows)
        {
            if (row is UserMessageRow current
                && result.Count > 0
                && result[^1] is UserMessageRow previous
                && string.Equals(previous.Text, current.Text, StringComparison.Ordinal))
            {
                continue;
            }
            result.Add(row);
        }
        return result;
    }

    public static void Save(string taskId, IReadOnlyList<TranscriptRow> rows)
    {
        try
        {
            Directory.CreateDirectory(Root);
            var keep = rows.Count > MaxRowsPerTask ? rows.Skip(rows.Count - MaxRowsPerTask) : rows;
            var items = keep.SelectMany(ToDto).ToList();
            var path = PathFor(taskId);
            var temp = path + ".tmp";
            File.WriteAllText(temp, JsonSerializer.Serialize(items, Options));
            File.Move(temp, path, overwrite: true);
        }
        catch (Exception)
        {
            // 缓存是可再生的渲染数据；写失败不改变任何权威事实。
        }
    }

    /// <summary>该任务在本机最后一次写入回放的时间；没有回放返回 null。</summary>
    public static DateTime? GetLastActivity(string taskId)
    {
        try
        {
            var path = PathFor(taskId);
            return File.Exists(path) ? File.GetLastWriteTime(path) : null;
        }
        catch (Exception)
        {
            return null;
        }
    }

    /// <summary>清空单个任务的本机回放；不影响服务端任务与 Core 事实。</summary>
    public static void Clear(string taskId)
    {
        try
        {
            var path = PathFor(taskId);
            if (File.Exists(path))
            {
                File.Delete(path);
            }
        }
        catch (Exception)
        {
        }
    }

    /// <summary>清空本机全部回放缓存；不影响服务端任务与 Core 事实。</summary>
    public static void ClearAll()
    {
        try
        {
            if (!Directory.Exists(Root))
            {
                return;
            }
            foreach (var file in Directory.GetFiles(Root, "*.json"))
            {
                File.Delete(file);
            }
        }
        catch (Exception)
        {
        }
    }

    /// <summary>
    /// 一行 → 若干 DTO。工具组会展开成逐条工具行：分组是呈现，缓存里存的是
    /// 每一次真实调用，回放时再按同一规则重建分组。
    /// 无法识别的行返回空，绝不写一条空通知冒充内容。
    /// </summary>
    /// <summary>回放缓存里单条正文的上限：够看清，又不至于把文件撑成几 MB。</summary>
    private const int MaxStoredBodyChars = 8192;

    private static string? Bound(string text) =>
        text.Length == 0 ? null : text.Length > MaxStoredBodyChars ? text[..MaxStoredBodyChars] : text;

    private static IEnumerable<RowDto> ToDto(TranscriptRow row)
    {
        switch (row)
        {
            case DayDividerRow day:
                yield return new RowDto("day", day.TimeLabel, day.Label, null, null, null, false, Iso(day.At));
                break;
            case TurnSummaryRow turn:
                yield return new RowDto(
                    "turn", turn.TimeLabel, turn.DurationText, null, turn.OutcomeText, null, turn.IsFailed, Iso(turn.At));
                break;
            case UserMessageRow user:
                yield return new RowDto("user", user.TimeLabel, user.Text, null, null, null, false, Iso(user.At));
                break;
            case AssistantMessageRow assistant:
                yield return new RowDto("assistant", assistant.TimeLabel, assistant.Text, null, null, null, false, Iso(assistant.At));
                break;
            case ToolGroupRow group:
                foreach (var child in group.Children)
                {
                    yield return new RowDto("tool", child.TimeLabel, null, child.Name, child.Detail, child.State, child.IsFailed, Iso(child.At), child.Target, Bound(child.ModelContent), child.DurationText, child.LineStat, child.DiffAsText(), child.EditStat);
                }
                break;
            case ToolCallRow tool:
                yield return new RowDto("tool", tool.TimeLabel, null, tool.Name, tool.Detail, tool.State, tool.IsFailed, Iso(tool.At), tool.Target, Bound(tool.ModelContent), tool.DurationText, tool.LineStat, tool.DiffAsText(), tool.EditStat);
                break;
            case NoticeRow notice:
                yield return new RowDto("notice", notice.TimeLabel, notice.Text, null, null, null, false, Iso(notice.At));
                break;
        }
    }

    private static string Iso(DateTime at) => at.ToString("O");

    /// <summary>
    /// 解析持久化时间。旧缓存没有 At：用「今天 + Time」兜底，宁可日期不准也
    /// 不伪造一个跨天分隔。
    /// </summary>
    private static DateTime ParseAt(string? iso, string time)
    {
        if (iso is not null && DateTime.TryParse(iso, out var parsed))
        {
            return parsed;
        }
        return TimeSpan.TryParse(time, out var clock) ? DateTime.Today.Add(clock) : DateTime.Today;
    }

    private static string PathFor(string taskId)
    {
        // task id 是服务端 UUID；这里再做一次保守过滤，避免路径穿越。
        var safe = new string(taskId.Where(c => char.IsAsciiLetterOrDigit(c) || c == '-').ToArray());
        if (safe.Length == 0)
        {
            safe = "unknown";
        }
        return Path.Combine(Root, safe + ".json");
    }
}
