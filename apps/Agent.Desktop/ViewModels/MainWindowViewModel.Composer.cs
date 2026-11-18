using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using FocusAgent.Desktop.Infrastructure;

namespace FocusAgent.Desktop.ViewModels;

/// <summary>
/// 输入框的 <c>@</c> 文件候选。只读本机工作区、只把相对路径插进输入框；
/// 不读取文件内容，也不代表宿主已经看到这个文件。
/// </summary>
public sealed partial class MainWindowViewModel
{
    private const int MaxFileCandidates = 8;

    private static readonly string[] SkippedDirectories =
        ["obj", "bin", ".git", "node_modules", "target", ".vs", ".idea", ".focus-agent", ".agent-work"];

    private List<string>? _workspaceFileIndex;
    private bool _isFileSuggestOpen;
    private string _fileSuggestQuery = string.Empty;
    private int _fileSuggestIndex;
    private int _fileSuggestAt = -1;

    /// <summary>候选面板是否可见。</summary>
    public bool IsFileSuggestOpen
    {
        get => _isFileSuggestOpen;
        private set => Set(ref _isFileSuggestOpen, value);
    }

    /// <summary>当前输入的 @ 片段（不含 @）。</summary>
    public string FileSuggestQuery
    {
        get => _fileSuggestQuery;
        private set => Set(ref _fileSuggestQuery, value);
    }

    public ObservableCollection<FileCandidateViewModel> FileCandidates { get; } = [];

    public bool HasFileCandidates => FileCandidates.Count > 0;

    public int FileSuggestIndex
    {
        get => _fileSuggestIndex;
        private set => Set(ref _fileSuggestIndex, value);
    }

    /// <summary>候选被选中时的提示，说明它只是本机路径。</summary>
    public string FileSuggestHint =>
        FileCandidates.Count == 0
            ? "没有匹配的工作区文件"
            : "本机工作区路径；插入后仍需宿主按工具权限读取";

    /// <summary>
    /// 输入框内容变化时调用：维护 <c>@</c> 候选的开关与内容。
    /// 不做任何宿主调用。
    /// </summary>
    public void OnComposerTextChanged(int caretIndex)
    {
        if (!FileSuggestion.TryExtractQuery(GoalInput, caretIndex, out var atIndex, out var query))
        {
            CloseFileSuggest();
            return;
        }

        // 太长的片段不可能是文件名，直接关掉，避免每次输入都扫目录。
        if (query.Length > 60)
        {
            CloseFileSuggest();
            return;
        }

        _fileSuggestAt = atIndex;
        FileSuggestQuery = query;
        var matches = FileSuggestion.Rank(LoadWorkspaceFiles(), query, MaxFileCandidates);
        FileCandidates.Clear();
        foreach (var relative in matches)
        {
            FileCandidates.Add(new FileCandidateViewModel(FileSuggestion.NormalizeRelative(relative)));
        }
        FileSuggestIndex = 0;
        IsFileSuggestOpen = FileCandidates.Count > 0;
        Raise(nameof(HasFileCandidates));
        Raise(nameof(FileSuggestHint));
    }

    /// <summary>上下移动候选；越界会回绕，和常见补全一致。</summary>
    public void MoveFileSuggest(int delta)
    {
        if (FileCandidates.Count == 0)
        {
            return;
        }
        var next = (_fileSuggestIndex + delta) % FileCandidates.Count;
        if (next < 0)
        {
            next += FileCandidates.Count;
        }
        FileSuggestIndex = next;
    }

    /// <summary>
    /// 采纳当前候选：把 <c>@片段</c> 换成 <c>@相对路径</c>。
    /// 返回新的光标位置，供界面设置。
    /// </summary>
    public int AcceptFileSuggest()
    {
        if (FileCandidates.Count == 0 || _fileSuggestAt < 0)
        {
            return -1;
        }
        var chosen = FileCandidates[Math.Clamp(_fileSuggestIndex, 0, FileCandidates.Count - 1)];
        var (text, caret) = FileSuggestion.Apply(GoalInput, _fileSuggestAt, FileSuggestQuery, chosen.RelativePath);
        GoalInput = text;
        CloseFileSuggest();
        return caret;
    }

    public void CloseFileSuggest()
    {
        _fileSuggestAt = -1;
        IsFileSuggestOpen = false;
        FileCandidates.Clear();
        Raise(nameof(HasFileCandidates));
        Raise(nameof(FileSuggestHint));
    }

    /// <summary>
    /// 工作区文件索引：只建一次，跳过构建产物与依赖目录，总量有上限。
    /// 失败就当没有文件，不抛给界面。
    /// </summary>
    private List<string> LoadWorkspaceFiles()
    {
        if (_workspaceFileIndex is { } cached)
        {
            return cached;
        }
        var files = new List<string>();
        if (_workspaceRoot.Length == 0)
        {
            _workspaceFileIndex = files;
            return files;
        }
        try
        {
            var stack = new Stack<string>();
            stack.Push(_workspaceRoot);
            while (stack.Count > 0 && files.Count < 5000)
            {
                var directory = stack.Pop();
                foreach (var sub in Directory.EnumerateDirectories(directory))
                {
                    var name = Path.GetFileName(sub);
                    // 隐藏目录与内部产物不进候选：用户要的是自己会写的文件。
                    if (SkippedDirectories.Contains(name, StringComparer.OrdinalIgnoreCase)
                        || name.StartsWith('.'))
                    {
                        continue;
                    }
                    stack.Push(sub);
                }
                foreach (var file in Directory.EnumerateFiles(directory))
                {
                    files.Add(Path.GetRelativePath(_workspaceRoot, file));
                    if (files.Count >= 5000)
                    {
                        break;
                    }
                }
            }
            files.Sort(StringComparer.OrdinalIgnoreCase);
        }
        catch (Exception failure)
        {
            AppendLog($"扫描工作区文件失败：{failure.Message}");
        }
        _workspaceFileIndex = files;
        return files;
    }
}

/// <summary>一条文件候选。</summary>
public sealed record FileCandidateViewModel(string RelativePath)
{
    public string Display => RelativePath;
}
