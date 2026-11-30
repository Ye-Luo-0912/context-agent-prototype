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
        SyncFileCandidateSelection();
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
        SyncSlashCandidateSelection();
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
        SyncSlashCandidateSelection();
    }

    private void SyncSlashCandidateSelection()
    {
        for (var i = 0; i < SlashCandidates.Count; i++)
        {
            SlashCandidates[i].IsCurrent = i == _slashSuggestIndex;
        }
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

    /// <summary>
    /// 空对话时给「最近改动的文件」入口：数据来自本工作区的变更列表，
    /// 不另造一份"最近"状态。点一下等于把它加进引用卡片。
    /// </summary>
    public IReadOnlyList<RecentFileChip> RecentFiles => Changes
        .Where(change => change.Path.Length > 0)
        .Select(change => change.Path)
        .Distinct(StringComparer.OrdinalIgnoreCase)
        .Take(3)
        .Select(path => new RecentFileChip(path))
        .ToList();

    /// <summary>只在空对话时展示，避免有内容时挤占版面。</summary>
    public bool ShowRecentFiles => !HasTranscript && RecentFiles.Count > 0;

    /// <summary>输入区里的文件引用卡片（拖入/选择文件后出现，可单独移除）。</summary>
    public ObservableCollection<AttachmentChip> Attachments { get; } = [];

    public bool HasAttachments => Attachments.Count > 0;

    /// <summary>
    /// 全部引用的清单（悬停用）。卡片区限高后超出部分要滚动，
    /// 没有这个提示的话，用户不知道还有引用被藏起来了。
    /// </summary>
    public string AttachmentsSummary => Attachments.Count == 0
        ? string.Empty
        : $"共 {Attachments.Count} 个引用：{string.Join("、", Attachments.Select(chip => chip.DisplayName))}";

    /// <summary>卡片区默认最多平铺几张：再多就收敛成「+N」，避免撑高输入区。</summary>
    internal const int MaxVisibleAttachments = 3;

    private bool _isAttachmentsExpanded;

    /// <summary>是否展开全部引用（点「+N」切换）。</summary>
    public bool IsAttachmentsExpanded
    {
        get => _isAttachmentsExpanded;
        private set
        {
            if (Set(ref _isAttachmentsExpanded, value))
            {
                Raise(nameof(VisibleAttachments));
                Raise(nameof(AttachmentOverflowText));
                Raise(nameof(HasAttachmentOverflow));
            }
        }
    }

    /// <summary>平铺出来的卡片（展开时是全部）。</summary>
    public IReadOnlyList<AttachmentChip> VisibleAttachments => _isAttachmentsExpanded
        ? Attachments.ToList()
        : Attachments.Take(MaxVisibleAttachments).ToList();

    /// <summary>被收敛起来的数量；没有收敛时为空串。</summary>
    public string AttachmentOverflowText
    {
        get
        {
            var hidden = Attachments.Count - VisibleAttachments.Count;
            return hidden > 0 ? $"+{hidden}" : string.Empty;
        }
    }

    public bool HasAttachmentOverflow => Attachments.Count > VisibleAttachments.Count;

    /// <summary>点「+N」：展开全部 / 收回。</summary>
    public void ToggleAttachmentsExpanded() => IsAttachmentsExpanded = !IsAttachmentsExpanded;

    private bool _isComposerFocused;

    /// <summary>输入框是否聚焦：整张输入卡片随之高亮，聚焦范围比 1px 输入框更清楚。</summary>
    public bool IsComposerFocused
    {
        get => _isComposerFocused;
        set
        {
            if (Set(ref _isComposerFocused, value))
            {
                Raise(nameof(ComposerBorderBrush));
            }
        }
    }

    public Avalonia.Media.IBrush ComposerBorderBrush => _isComposerFocused
        ? StatusPalette.FocusBorder
        : StatusPalette.CardBorderIdle;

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
            Raise(nameof(IsComposerNoteVisible));
            }
        }
    }

    public bool HasComposerNote => _composerNote.Length > 0;

    /// <summary>
    /// 引用摘要：先用 MarkdownPlainText 去掉标记符号，再按段落截断（240 字）。
    /// 注意：这是**纯文本插入**，不会让宿主收到"回复某条消息"的结构化关系。
    /// </summary>
    internal static string BuildQuoteSummary(string text) => MarkdownPlainText.Summarize(text, 240);

    /// <summary>插入前的草稿，用于「撤销引用」；null 表示没有可撤销的引用。</summary>
    private string? _quoteUndoDraft;

    /// <summary>插入后的草稿：撤销时要求当前草稿仍与它一致，避免覆盖用户后续编辑。</summary>
    private string? _quoteInsertedDraft;

    /// <summary>当前是否可撤销引用（只有刚插入且草稿未被改动时）。</summary>
    public bool CanUndoQuote => _quoteUndoDraft is not null
        && string.Equals(GoalInput, _quoteInsertedDraft, StringComparison.Ordinal);

    /// <summary>把引用块插入草稿最前面（保留已有草稿），并在输入区说明这只是文本。</summary>
    internal bool QuoteIntoDraft(string text)
    {
        var summary = BuildQuoteSummary(text);
        if (summary.Length == 0)
        {
            return false;
        }
        // 逐行加引用前缀；空行写成单独的 ">"，避免出现"空引用行 + 空格"。
        var quotedLines = summary.Split('\n')
            .Select(line => line.Length == 0 ? ">" : "> " + line);
        var quoted = string.Join("\n", quotedLines) + "\n\n";
        _quoteUndoDraft = GoalInput;
        GoalInput = quoted + GoalInput;
        _quoteInsertedDraft = GoalInput;
        ComposerNote = "已把引用文本插入草稿：这是普通文本，不是结构化回复关系。";
        Raise(nameof(CanUndoQuote));
        return true;
    }

    /// <summary>
    /// 撤销引用：只在"插入后没改过草稿"时生效，避免把用户后续编辑一起冲掉。
    /// </summary>
    internal bool UndoQuote()
    {
        if (!CanUndoQuote || _quoteUndoDraft is null)
        {
            return false;
        }
        GoalInput = _quoteUndoDraft;
        _quoteUndoDraft = null;
        _quoteInsertedDraft = null;
        ComposerNote = "已撤销引用，草稿已恢复到插入前。";
        Raise(nameof(CanUndoQuote));
        return true;
    }

    /// <summary>按行引用：工具行取复制文本，消息行取正文。</summary>
    internal bool QuoteRowIntoDraft(object? row) => QuoteIntoDraft(CopyableTextFor(row));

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
        var absoluteByToken = new Dictionary<string, string>(StringComparer.Ordinal);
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
            var token = "@" + relative;
            // 同一路径重复拖入不应出现两张卡片（正文已不含路径，判重看已有卡片）。
            if (Attachments.Any(chip => string.Equals(chip.Reference, token, StringComparison.Ordinal))
                || inserted.Contains(token, StringComparer.Ordinal))
            {
                continue;
            }
            inserted.Add(token);
            absoluteByToken[token] = path;
        }
        if (inserted.Count == 0)
        {
            // 全部已存在：如实说明没有新增，而不是假装添加成功。
            ComposerNote = "这些文件已经在引用列表里，未重复添加。";
            return;
        }

        // 不再把 @路径 塞进正文：改为引用卡片，正文保持干净，提交时统一附加。
        foreach (var token in inserted)
        {
            var absolute = absoluteByToken.TryGetValue(token, out var known) ? known : token.TrimStart('@');
            Attachments.Add(AttachmentChip.From(token.TrimStart('@'), absolute, hasOutside));
        }
        ComposerNote = hasOutside
            ? "已添加本机文件引用（可能在工作区外或工作区尚未绑定）。这是本机引用，不是宿主工件，也尚未上传。"
            : "已添加本机工作区文件引用。宿主是否读取取决于工具权限。";
        Raise(nameof(HasAttachments));
        Raise(nameof(AttachmentsSummary));
        Raise(nameof(VisibleAttachments));
        Raise(nameof(AttachmentOverflowText));
        Raise(nameof(HasAttachmentOverflow));
        Raise(nameof(CanSubmit));
    }

    /// <summary>
    /// 切换工作区后重置草稿引用：卡片里的相对路径指向**原工作区**，
    /// 留着会把旧路径带进新工作区发出去。正文文字本身与工作区无关，保留。
    /// </summary>
    internal void ResetDraftForWorkspaceSwitch()
    {
        if (Attachments.Count == 0)
        {
            return;
        }
        ClearAttachments();
        ComposerNote = "已切换工作区：之前的文件引用已清空（它们属于原工作区）。";
    }

    /// <summary>移除一张引用卡片。</summary>
    public void RemoveAttachment(AttachmentChip chip)
    {
        if (Attachments.Remove(chip))
        {
            Raise(nameof(HasAttachments));
        Raise(nameof(AttachmentsSummary));
        Raise(nameof(VisibleAttachments));
        Raise(nameof(AttachmentOverflowText));
        Raise(nameof(HasAttachmentOverflow));
            Raise(nameof(CanSubmit));
        }
    }

    /// <summary>
    /// 把「文本 + 引用卡片」合成真正提交的目标。
    /// 输入框保持干净，引用在提交时才附加，避免正文里堆一串路径。
    /// </summary>
    internal string ComposeGoalForSubmit()
    {
        var text = GoalInput.Trim();
        if (Attachments.Count == 0)
        {
            return text;
        }
        var refs = string.Join("\n", Attachments.Select(chip => chip.Reference));
        return text.Length == 0
            ? $"引用的本机文件：\n{refs}"
            : $"{text}\n\n引用的本机文件：\n{refs}";
    }

    /// <summary>
    /// 草稿已随一次发送交付出去（提交或插入指令）：正文、引用卡片、来源说明一起清。
    /// 以前只在「提交」路径清，导致插入指令后旧附件还挂在那里。
    /// </summary>
    internal void ConsumeDraft()
    {
        GoalInput = string.Empty;
        ClearAttachments();
        ComposerNote = string.Empty;
    }

    /// <summary>提交成功后清空引用卡片。</summary>
    internal void ClearAttachments()
    {
        if (Attachments.Count == 0)
        {
            return;
        }
        Attachments.Clear();
        Raise(nameof(HasAttachments));
        Raise(nameof(AttachmentsSummary));
        Raise(nameof(VisibleAttachments));
        Raise(nameof(AttachmentOverflowText));
        Raise(nameof(HasAttachmentOverflow));
        Raise(nameof(CanSubmit));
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
        SyncFileCandidateSelection();
    }

    /// <summary>把「当前选中」同步到行模型，键盘移动才有视觉反馈。</summary>
    private void SyncFileCandidateSelection()
    {
        for (var i = 0; i < FileCandidates.Count; i++)
        {
            FileCandidates[i].IsCurrent = i == _fileSuggestIndex;
        }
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
public sealed class FileCandidateViewModel(string relativePath) : ObservableObject
{
    public string RelativePath { get; } = relativePath;

    public string Display => RelativePath;

    private bool _isCurrent;

    /// <summary>键盘选中的那一项：面板里需要有可见的选中态。</summary>
    public bool IsCurrent
    {
        get => _isCurrent;
        set
        {
            if (Set(ref _isCurrent, value))
            {
                Raise(nameof(Brush));
                Raise(nameof(Surface));
            }
        }
    }

    public Avalonia.Media.IBrush Brush => IsCurrent
        ? StatusPalette.CandidateSelectedText
        : StatusPalette.Muted;

    public Avalonia.Media.IBrush Surface => IsCurrent
        ? StatusPalette.CandidateSelectedSurface
        : Avalonia.Media.Brushes.Transparent;
}

/// <summary>一条斜杠命令候选。</summary>
public sealed class SlashCommandRow(string name, string description) : ObservableObject
{
    public string Name { get; } = name;

    public string Description { get; } = description;

    public string Display => $"{Name}   {Description}";

    private bool _isCurrent;

    public bool IsCurrent
    {
        get => _isCurrent;
        set
        {
            if (Set(ref _isCurrent, value))
            {
                Raise(nameof(Brush));
                Raise(nameof(Surface));
            }
        }
    }

    public Avalonia.Media.IBrush Brush => IsCurrent
        ? StatusPalette.CandidateSelectedText
        : StatusPalette.Muted;

    public Avalonia.Media.IBrush Surface => IsCurrent
        ? StatusPalette.CandidateSelectedSurface
        : Avalonia.Media.Brushes.Transparent;
}
