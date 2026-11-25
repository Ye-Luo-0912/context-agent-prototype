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
            // 没有 @ 片段时再看是不是在输入斜杠命令。
            RefreshSlashSuggest(caretIndex);
            return;
        }
        CloseSlashSuggest();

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

    private bool _isSlashSuggestOpen;
    private int _slashSuggestIndex;

    /// <summary>斜杠命令候选是否可见（输入以 / 开头且未出现空白时打开）。</summary>
    public bool IsSlashSuggestOpen
    {
        get => _isSlashSuggestOpen;
        private set => Set(ref _isSlashSuggestOpen, value);
    }

    public int SlashSuggestIndex
    {
        get => _slashSuggestIndex;
        private set => Set(ref _slashSuggestIndex, value);
    }

    public ObservableCollection<SlashCommandRow> SlashCandidates { get; } = [];

    public bool HasSlashCandidates => SlashCandidates.Count > 0;

    /// <summary>候选底部说明：命令只映射到已有动作。</summary>
    public string SlashSuggestHint => "命令只等价于已有按钮；不新增任何授权或任务语义";

    /// <summary>维护斜杠候选；与 @ 候选互斥，避免两个面板同时出现。</summary>
    private void RefreshSlashSuggest(int caretIndex)
    {
        if (!SlashCommands.TryExtractQuery(GoalInput, out var query))
        {
            CloseSlashSuggest();
            return;
        }
        var matches = SlashCommands.Rank(query);
        SlashCandidates.Clear();
        foreach (var command in matches)
        {
            SlashCandidates.Add(new SlashCommandRow(command.Name, command.Description));
        }
        SlashSuggestIndex = 0;
        IsSlashSuggestOpen = SlashCandidates.Count > 0;
        Raise(nameof(HasSlashCandidates));
    }

    public void MoveSlashSuggest(int delta)
    {
        if (SlashCandidates.Count == 0)
        {
            return;
        }
        var next = (_slashSuggestIndex + delta) % SlashCandidates.Count;
        if (next < 0)
        {
            next += SlashCandidates.Count;
        }
        SlashSuggestIndex = next;
    }

    /// <summary>采纳候选：把输入替换成该命令（仍由用户按 Enter 执行）。</summary>
    public int AcceptSlashSuggest()
    {
        if (SlashCandidates.Count == 0)
        {
            return -1;
        }
        var chosen = SlashCandidates[Math.Clamp(_slashSuggestIndex, 0, SlashCandidates.Count - 1)];
        GoalInput = chosen.Name;
        CloseSlashSuggest();
        return GoalInput.Length;
    }

    public void CloseSlashSuggest()
    {
        IsSlashSuggestOpen = false;
        SlashCandidates.Clear();
        Raise(nameof(HasSlashCandidates));
    }

    private string _composerNote = string.Empty;

    /// <summary>
    /// 输入框下方的来源说明。拖入或选择本机文件时写明「本机文件，不是宿主工件」，
    /// 避免让人以为已经上传或宿主已经读到。
    /// </summary>
    public string ComposerNote
    {
        get => _composerNote;
        private set
        {
            if (Set(ref _composerNote, value))
            {
                Raise(nameof(HasComposerNote));
            }
        }
    }

    public bool HasComposerNote => _composerNote.Length > 0;

    /// <summary>
    /// 把本机文件路径插入目标文本。工作区内的写成相对路径，工作区外的写绝对路径并说明。
    /// 只插入路径文本，不上传、不读取内容、也不代表宿主已可见。
    /// </summary>
    public void InsertLocalFilePaths(IReadOnlyList<string> paths)
    {
        if (paths.Count == 0)
        {
            return;
        }
        var inserted = new List<string>();
        var hasOutside = false;
        foreach (var path in paths)
        {
            if (string.IsNullOrWhiteSpace(path))
            {
                continue;
            }
            var relative = path;
            // 工作区未知时不能声称「在工作区内」：按外部路径处理并如实说明。
            if (_workspaceRoot.Length == 0)
            {
                hasOutside = true;
            }
            else
            {
                try
                {
                    var rel = Path.GetRelativePath(_workspaceRoot, path);
                    if (!rel.StartsWith("..", StringComparison.Ordinal) && !Path.IsPathRooted(rel))
                    {
                        relative = FileSuggestion.NormalizeRelative(rel);
                    }
                    else
                    {
                        hasOutside = true;
                    }
                }
                catch (ArgumentException)
                {
                    hasOutside = true;
                }
            }
            inserted.Add("@" + relative);
        }
        if (inserted.Count == 0)
        {
            return;
        }

        var joined = string.Join(' ', inserted);
        GoalInput = GoalInput.Length == 0 || GoalInput.EndsWith(' ') || GoalInput.EndsWith('\n')
            ? GoalInput + joined
            : GoalInput + " " + joined;
        ComposerNote = hasOutside
            ? "已插入本机路径（可能在工作区外或工作区尚未绑定）。这是本机文件引用，不是宿主工件，也尚未上传。"
            : "已插入本机工作区路径。这是文件引用，宿主是否读取取决于工具权限。";
    }

    /// <summary>
    /// 尝试把整段输入当斜杠命令执行。只在「整段就是命令」时生效；
    /// 命令只映射到已有动作，不新增语义。
    /// </summary>
    public bool TryExecuteSlashCommand()
    {
        if (!SlashCommands.TryParse(GoalInput, out var name))
        {
            return false;
        }
        switch (name)
        {
            case "/help":
                AppendLog($"可用命令：{SlashCommands.Describe()}，/status，/inputs，/steer 内容，/interrupt 内容，/pause，/resume 暂停ID，/receipt 输入ID，/withdraw 输入ID");
                break;
            case "/continue":
                if (!ContinueCommand.CanExecute(null))
                {
                    AppendLog("/continue 当前不可用（没有可继续的任务或未连接）。");
                    return true;
                }
                ContinueCommand.Execute(null);
                break;
            case "/stop":
                if (!CancelCommand.CanExecute(null))
                {
                    AppendLog("/stop 当前不可用（没有运行中的回合）。");
                    return true;
                }
                CancelCommand.Execute(null);
                break;
            case "/refresh":
                if (RefreshCommand.CanExecute(null))
                {
                    RefreshCommand.Execute(null);
                }
                break;
            default:
                return false;
        }
        GoalInput = string.Empty;
        CloseFileSuggest();
        return true;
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

/// <summary>一条斜杠命令候选。</summary>
public sealed record SlashCommandRow(string Name, string Description)
{
    public string Display => $"{Name}   {Description}";
}
