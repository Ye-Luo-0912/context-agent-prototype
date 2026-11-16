using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 本机权限审计：记录每一次审批应答（手动或按策略自动），用于事后核对
/// 「当时允许了什么」。它只是本机记录，不是授权来源，也不改变宿主判定。
///
/// 只记录：时间、工具名、风险、目标、决定、来源模式、请求 id。
/// 不记录对话正文。超过上限时丢弃最旧的一半。
/// </summary>
public static class ApprovalAuditStore
{
    public sealed record Entry(
        DateTime TimeUtc,
        string RequestId,
        string CallName,
        string Risk,
        string Target,
        string Decision,
        string Mode);

    private const int MaxEntries = 200;

    private static string FilePath =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "approvals.json");

    public static IReadOnlyList<Entry> Load()
    {
        try
        {
            if (!File.Exists(FilePath))
            {
                return [];
            }
            var entries = JsonSerializer.Deserialize<List<Entry>>(File.ReadAllText(FilePath)) ?? [];
            return entries.OrderByDescending(entry => entry.TimeUtc).ToList();
        }
        catch (Exception)
        {
            return [];
        }
    }

    public static void Append(Entry entry)
    {
        try
        {
            var entries = Load().ToList();
            entries.Insert(0, entry);
            if (entries.Count > MaxEntries)
            {
                entries = entries.Take(MaxEntries).ToList();
            }
            Write(entries);
        }
        catch (Exception)
        {
        }
    }

    public static void Clear()
    {
        try
        {
            Write([]);
        }
        catch (Exception)
        {
        }
    }

    private static void Write(List<Entry> entries)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
        File.WriteAllText(FilePath, JsonSerializer.Serialize(entries));
    }
}
