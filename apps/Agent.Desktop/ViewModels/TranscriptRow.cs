using System;
using FocusAgent.Desktop.Infrastructure;

namespace FocusAgent.Desktop.ViewModels;

/// <summary>
/// 对话流的一行。这里只是渲染投影：回合、任务与完成状态仍以 Runtime 快照和
/// 事件为准，视图层不据此推断受理、应用或完成。
/// </summary>
public abstract class TranscriptRow : ObservableObject
{
    private bool _isSearchHit;
    private bool _isCurrentSearchHit;

    public string TimeLabel { get; init; } = DateTime.Now.ToString("HH:mm");

    /// <summary>
    /// 这一行的本机观察时间。日期分隔与回合用时都从这里算，不引入服务端
    /// 没有的时间事实；回放时用持久化下来的值。
    /// </summary>
    public DateTime At { get; init; } = DateTime.Now;

    /// <summary>用于会话内搜索的纯文本投影；不含渲染标记。</summary>
    public abstract string SearchText { get; }

    /// <summary>该行命中当前搜索词。</summary>
    public bool IsSearchHit
    {
        get => _isSearchHit;
        set
        {
            if (Set(ref _isSearchHit, value))
            {
                RaiseHighlight();
            }
        }
    }

    /// <summary>该行是当前跳转的命中。</summary>
    public bool IsCurrentSearchHit
    {
        get => _isCurrentSearchHit;
        set
        {
            if (Set(ref _isCurrentSearchHit, value))
            {
                RaiseHighlight();
            }
        }
    }

    public Avalonia.Media.IBrush SearchBackground => _isCurrentSearchHit
        ? StatusPalette.SearchHitSurface
        : _isSearchHit
            ? StatusPalette.SearchHitSurfaceDim
            : Avalonia.Media.Brushes.Transparent;

    public Avalonia.Media.IBrush SearchBorderBrush => _isCurrentSearchHit
        ? StatusPalette.Warning
        : Avalonia.Media.Brushes.Transparent;

    public Avalonia.Thickness SearchBorderThickness => _isCurrentSearchHit
        ? new Avalonia.Thickness(2, 0, 0, 0)
        : new Avalonia.Thickness(0);

    /// <summary>
    /// 主题切换后刷新 C# 算出来的笔刷（StatusPalette 依赖当前主题）。
    /// 派生类各自 override，把本类的笔刷也带上。
    /// </summary>
    internal virtual void RefreshThemeBrushes()
    {
        Raise(nameof(SearchBackground));
        Raise(nameof(SearchBorderBrush));
    }

    private void RaiseHighlight()
    {
        Raise(nameof(SearchBackground));
        Raise(nameof(SearchBorderBrush));
        Raise(nameof(SearchBorderThickness));
    }
}

/// <summary>操作员提交的目标（受理后出现，不乐观渲染被拒绝的提交）。</summary>
public sealed class UserMessageRow : TranscriptRow
{
    private string _deliveryText = string.Empty;

    public required string Text { get; init; }

    /// <summary>
    /// 这条输入在宿主侧走到哪一步：已入账 / 已被模型本轮读取。
    /// 只由 user_message_accepted 的 lifecycle 驱动，不在提交时乐观显示。
    /// </summary>
    public string DeliveryText
    {
        get => _deliveryText;
        set
        {
                if (Set(ref _deliveryText, value))
                {
                    Raise(nameof(HasDeliveryText));
                    Raise(nameof(DeliveryGlyph));
                    Raise(nameof(DeliveryBrush));
                }
            }
        }

        public bool HasDeliveryText => _deliveryText.Length > 0;

        /// <summary>入账事实用勾号；只有宿主确认的「已应用/已入账」才打勾。</summary>
        public string DeliveryGlyph => _deliveryText is "已应用" or "已入账" ? "✓" : string.Empty;

        /// <summary>勾号与文字的颜色：已应用/已入账=成功色，其余=次要色。</summary>
        public Avalonia.Media.IBrush DeliveryBrush => _deliveryText is "已应用" or "已入账"
            ? StatusPalette.SuccessBright
            : StatusPalette.Muted;

    public override string SearchText => Text;
}

/// <summary>模型输出的一段正文；流式期间 Text 持续增长。</summary>
public sealed class AssistantMessageRow : TranscriptRow
{
    private string _text = string.Empty;
    private bool _isStreaming = true;
    private bool _isInterrupted;

    public string Text
    {
        get => _text;
        set
        {
            if (Set(ref _text, value))
            {
                Raise(nameof(HasText));
            }
        }
    }

    public bool IsStreaming
    {
        get => _isStreaming;
        set => Set(ref _isStreaming, value);
    }

    public bool HasText => _text.Length > 0;

    /// <summary>
    /// 复制/引用用文本：**去掉 Markdown 标记**（复制按钮与 Ctrl+C 都走这里）。
    /// 与"显示"分离：界面上仍是渲染后的 Markdown，剪贴板里是可读纯文本。
    /// </summary>
    public string CopyText => MarkdownPlainText.Convert(_text);

    /// <summary>
    /// 这一段是被用户取消打断的。只标注「被打断」，不推断任务状态，
    /// 也不代表内容无效。
    /// </summary>
    public bool IsInterrupted
    {
        get => _isInterrupted;
        set => Set(ref _isInterrupted, value);
    }

    public override string SearchText => _text;

    public void Append(string delta) => Text = _text + delta;
}

/// <summary>一次工具调用：进行中 / 成功 / 失败，只跟随类型化事件更新。</summary>
public sealed class ToolCallRow : TranscriptRow
{
    internal override void RefreshThemeBrushes()
    {
        base.RefreshThemeBrushes();
        Raise(nameof(StateBrush));
        Raise(nameof(LineStatBrush));
    }

    private string _detail = string.Empty;
    private string _state = "运行中";
    private bool _failed;
    private bool _isExpanded;

    public required string Name { get; init; }

    /// <summary>调用目标（路径/命令/模式），来自类型化参数，可能为空。</summary>
    public string Target { get; init; } = string.Empty;

    // ── 本机图片预览 ────────────────────────────────────────────────
    // 预览字节来自本机文件，不是宿主返回的工件；界面上必须标注来源，
    // 不能让它看起来像是宿主给出的证据。

    private bool _previewExpanded;
    private Avalonia.Media.IImage? _previewBitmap;
    private string _previewNote = string.Empty;

    /// <summary>
    /// 是否可按图片预览。除目标本身外还看完整命令行：模型常用 shell 读图，
    /// 而展示用的目标会被截断，扩展名可能刚好被切掉。
    /// </summary>
    public bool CanPreviewImage =>
        ToolGroupRow.ContainsImagePath(Target)
        || (!string.IsNullOrEmpty(CommandLine) && ToolGroupRow.ContainsImagePath(CommandLine));

    /// <summary>用于解析本机路径的原文：目标优先，其次是完整命令行。</summary>
    public string PreviewSource => ToolGroupRow.ContainsImagePath(Target) ? Target : CommandLine;

    /// <summary>没有本机预览时给一句说明，避免空白。</summary>
    public string PreviewHint => CanPreviewImage
        ? "点击加载本机预览（不经过宿主）"
        : string.Empty;

    public bool IsPreviewExpanded
    {
        get => _previewExpanded;
        set
        {
            if (Set(ref _previewExpanded, value))
            {
                Raise(nameof(PreviewToggleText));
                Raise(nameof(ShowPreviewImage));
                Raise(nameof(ShowPreviewNote));
                Raise(nameof(ShowInlineThumbnail));
            }
        }
    }

    /// <summary>展开/收起按钮文案：加载前是「预览」，之后是收起。</summary>
    public string PreviewToggleText => !CanPreviewImage
        ? string.Empty
        : IsPreviewExpanded ? "收起预览" : "预览图片";

    /// <summary>已解码的缩略图；为空表示尚未加载或加载失败。</summary>
    public Avalonia.Media.IImage? PreviewBitmap
    {
        get => _previewBitmap;
        set
        {
            if (Set(ref _previewBitmap, value))
            {
                Raise(nameof(HasPreviewBitmap));
                Raise(nameof(ShowPreviewImage));
                Raise(nameof(ShowInlineThumbnail));
            }
        }
    }

    public bool HasPreviewBitmap => _previewBitmap is not null;

    /// <summary>图片只在展开时显示：收起后应当真的看不到，而不只是按钮变字。</summary>
    public bool ShowPreviewImage => _previewBitmap is not null;

    /// <summary>说明文字只在行内预览处显示一次。</summary>
    public bool ShowPreviewNote => _previewNote.Length > 0;

    private string _previewCaption = string.Empty;

    /// <summary>主流 agent UI 的写法：图下面一行元信息（文件名 · 像素 · 体积）。</summary>
    public string PreviewCaption
    {
        get => _previewCaption;
        set
        {
            if (Set(ref _previewCaption, value))
            {
                Raise(nameof(HasPreviewCaption));
            }
        }
    }

    public bool HasPreviewCaption => _previewCaption.Length > 0;

    /// <summary>收起时在行内给一张微缩图：不展开也能看到是哪种图。</summary>
    public bool ShowInlineThumbnail => _previewBitmap is not null;

    /// <summary>加载结果说明：来源、失败原因或不可预览的理由。</summary>
    public string PreviewNote
    {
        get => _previewNote;
        set
        {
            if (Set(ref _previewNote, value))
            {
                Raise(nameof(HasPreviewNote));
                Raise(nameof(ShowPreviewNote));
            }
        }
    }

    public bool HasPreviewNote => _previewNote.Length > 0;

    /// <summary>行首动作文案：描述「做了一次什么」，不推断结果。</summary>
    public string ActionText => ToolGroupRow.Classify(Name, Target) switch
    {
        ToolGroupKind.Command => "已运行",
        ToolGroupKind.Read => "已读取",
        ToolGroupKind.Image => "已查看图片",
        ToolGroupKind.Write => "已编辑",
        _ => "已调用",
    };

    /// <summary>展开箭头：展开朝上、收起朝下。</summary>
    public string Glyph => IsExpanded ? "⌃" : "⌄";

    /// <summary>行首类别图标：让「命令 / 读取 / 编辑 / 图片」一眼可分。</summary>
    public string KindGlyph => ToolGroupRow.Classify(Name, Target) switch
    {
        ToolGroupKind.Command => "▸",
        ToolGroupKind.Read => "▤",
        ToolGroupKind.Image => "▣",
        ToolGroupKind.Write => "✎",
        _ => "◇",
    };

    /// <summary>展开卡片的标题：说明这段内容是什么，而不是工具内部名。</summary>
    public string DetailTitle => ToolGroupRow.Classify(Name, Target) switch
    {
        ToolGroupKind.Command => "Shell",
        ToolGroupKind.Read => "读取结果",
        ToolGroupKind.Image => "图片",
        ToolGroupKind.Write => "编辑结果",
        _ => "工具结果",
    };

    /// <summary>
    /// 命令类调用展开后的命令行。只有命令类才有，别的时候为空，
    /// 避免把路径硬说成命令。
    /// </summary>
    public string CommandLine =>
        ToolGroupRow.Classify(Name, Target) == ToolGroupKind.Command && Target.Length > 0
            ? "$ " + Target
            : string.Empty;

    public bool HasCommandLine => CommandLine.Length > 0;

    /// <summary>复制按钮的内容：命令类带命令，其余只有结果正文。</summary>
    public string CopyText => HasCommandLine
        ? CommandLine + "\n" + (ModelContent.Length > 0 ? ModelContent : Detail)
        : ModelContent.Length > 0 ? ModelContent : Detail.Length > 0 ? Detail : Target;

    public string Detail
    {
        get => _detail;
        set
        {
            if (Set(ref _detail, value))
            {
                // 摘要来自 Detail，Detail 变了摘要与「是否显示摘要」都要重算。
                Raise(nameof(Summary));
                Raise(nameof(HasDetail));
                Raise(nameof(ShowSummary));
                Raise(nameof(CopyText));
                Raise(nameof(Glyph));
            }
        }
    }

    public string State
    {
        get => _state;
        set
        {
            if (Set(ref _state, value))
            {
                Raise(nameof(IsRunning));
                Raise(nameof(ShowStateInRow));
            }
        }
    }

    /// <summary>仅用于「运行中」指示；不是完成或授权信号。</summary>
    public bool IsRunning => _state == "运行中";

    /// <summary>
    /// 行尾状态是否要显示：读取类工具的动作词本身就是「已读取」，
    /// 行首行尾各来一次是纯噪音（截图里就是 `已读取 notes.md … 已读取`）。
    /// </summary>
    public bool ShowStateInRow => _state.Length > 0
        && !string.Equals(_state, ActionText, StringComparison.Ordinal);

    /// <summary>收起时显示的一行摘要：取 host 返回摘要的首行，截断；没有就留空。</summary>
    public string Summary
    {
        get
        {
            if (string.IsNullOrWhiteSpace(_detail))
            {
                return string.Empty;
            }
            var line = _detail.Split('\n', StringSplitOptions.RemoveEmptyEntries).FirstOrDefault()?.Trim()
                ?? string.Empty;
            return line.Length <= 90 ? line : line[..90] + "…";
        }
    }

    /// <summary>展开时不再重复摘要行。</summary>
    public bool ShowSummary => HasDetail && !IsExpanded;

    /// <summary>
    /// 失败的调用在折叠态就给出原因摘要：以前要展开卡片才看得到为什么失败，
    /// 而折叠态只有一个「失败」二字。展开后交给正文，行内不再重复。
    /// </summary>
    public bool ShowFailedSummary => IsFailed && !IsExpanded && Summary.Length > 0;

    /// <summary>
    /// 折叠态提示「这次调用还有完整输出工件可读」。
    /// 读过之后由 OutputStatus 说明结果，避免两个提示同时出现。
    /// </summary>
    public bool ShowArtifactBadge => HasArtifact && !HasOutputStatus && !IsExpanded;

    /// <summary>折叠态显示「结果有多少行」：只统计我们手上真正有的正文，不推测宿主侧总量。</summary>
    public string BodyLineText
    {
        get
        {
            var body = ModelContent.Length > 0 ? ModelContent : Detail;
            if (body.Length == 0)
            {
                return string.Empty;
            }
            var lines = body.Count(character => character == '\n') + 1;
            return lines >= 3 ? $"{lines} 行" : string.Empty;
        }
    }

    public bool ShowBodyLineText => !IsExpanded && BodyLineText.Length > 0;

    /// <summary>仅供探针/自检：写入工件引用，用于核对折叠态提示。</summary>
    internal void SetArtifactRefForProbe(string artifactRef) => ArtifactRef = artifactRef;

    /// <summary>自检用：一次性写入正文与成败，避免断言依赖私有字段。</summary>
    internal void FailForSelfCheck(string detail, bool failed)
    {
        Detail = detail;
        IsFailed = failed;
    }

    public override string SearchText => $"{Name} {Target} {Detail}";

    /// <summary>状态文字颜色：失败用暖红，其余保持中性；不改变任何运行时语义。</summary>
    public Avalonia.Media.IBrush StateBrush => IsFailed
        ? StatusPalette.DangerWarm
        : StatusPalette.NeutralDim;

    public bool IsFailed
    {
        get => _failed;
        set
        {
            if (Set(ref _failed, value))
            {
                Raise(nameof(ShowFailedSummary));
                // 失败与否决定要不要显示 +N/-M，必须一起通知。
                Raise(nameof(ShowLineStat));
            }
        }
    }

    private string _modelContent = string.Empty;
    private string _artifactRef = string.Empty;
    private string _editStat = string.Empty;

    /// <summary>
    /// 模型当时看到的正文（fs.read 的带行号内容、fs.list 的列表、shell 的有界输出、
    /// 编辑的补丁回显）。这是「读取/编辑的上下文」，不是本机重新读文件得来的。
    /// </summary>
    public string ModelContent
    {
        get => _modelContent;
        set
        {
            if (Set(ref _modelContent, value))
            {
                Raise(nameof(BodyLineText));
                Raise(nameof(ShowBodyLineText));
            }
            {
                Raise(nameof(HasModelContent));
                Raise(nameof(CopyText));
                // 正文是后填的：派生可见性必须一起通知，否则卡片会一直空着。
                Raise(nameof(ShowModelContent));
            }
        }
    }

    public bool HasModelContent => _modelContent.Length > 0;

    /// <summary>完整输出的工件引用（目前 shell 会带）；空表示宿主没给。</summary>
    public string ArtifactRef
    {
        get => _artifactRef;
        set
        {
            if (Set(ref _artifactRef, value))
            {
                Raise(nameof(HasArtifact));
            }
        }
    }

    public bool HasArtifact => _artifactRef.Length > 0;

    private string _outputStatus = string.Empty;

    /// <summary>
    /// 完整输出的读取结果。以前只弹一个 toast，关掉就没了；
    /// 现在留在卡片里，用户能确认「这是完整输出」还是「只取到窗口内的一段」。
    /// </summary>
    public string OutputStatus
    {
        get => _outputStatus;
        set
        {
            if (Set(ref _outputStatus, value))
            {
                Raise(nameof(HasOutputStatus));
            }
        }
    }

    public bool HasOutputStatus => _outputStatus.Length > 0;

    /// <summary>
    /// 编辑的增量摘要，来自 host 的 metadata（字节/hunk 数）。不换算成行数：
    /// 契约给的是字节，写成行数就是编造。
    /// </summary>
    public string EditStat
    {
        get => _editStat;
        set
        {
            if (Set(ref _editStat, value))
            {
                Raise(nameof(HasEditStat));
                Raise(nameof(ShowEditStatInRow));
            }
        }
    }

    public bool HasEditStat => _editStat.Length > 0;

    /// <summary>折叠行里：没有行级 diff 时才用字节/范围说明，避免两处重复。</summary>
    public bool ShowEditStatInRow => HasEditStat && !HasLineStat;

    private string _durationText = string.Empty;
    private string _lineStat = string.Empty;
    private int _lineAdded;
    private int _lineRemoved;

    /// <summary>宿主事件时间戳（毫秒）；0 表示没拿到。</summary>
    public ulong StartedAtMs { get; set; }

    /// <summary>本机收到 tool_started 的时刻，用于运行中的实时计时。</summary>
    public DateTime StartedLocalUtc { get; set; }

    /// <summary>这条调用的耗时（宿主事件时间戳差值；缺失则不显示）。</summary>
    public string DurationText
    {
        get => _durationText;
        set => Set(ref _durationText, value);
    }

    /// <summary>行级增量，来自模型提交的补丁参数（不是 UI 猜的）。</summary>
    public string LineStat
    {
        get => _lineStat;
        set
        {
            if (Set(ref _lineStat, value))
            {
                Raise(nameof(HasLineStat));
                Raise(nameof(ShowEditStatInRow));
            }
        }
    }

    public bool HasLineStat => _lineStat.Length > 0;

    /// <summary>
    /// 失败的调用不显示 +N/-M：那是它「试图」提交的补丁行数，不是发生的变更，
    /// 放在「失败」旁边容易被读成已生效。
    /// </summary>
    public bool ShowLineStat => HasLineStat && !IsFailed;

    private readonly List<DiffLine> _diffLines = [];

    /// <summary>
    /// 补丁的逐行视图。来自模型提交的 hunk（old/new），不是 UI 比对文件算出来的，
    /// 所以它展示的是「这次提交想改什么」。
    /// </summary>
    public IReadOnlyList<DiffLine> DiffLines => _diffLines;

    public bool HasDiff => _diffLines.Count > 0;

    /// <summary>有逐行视图时就不要再叠一份 host 的文本回显。</summary>
    public bool ShowModelContent => HasModelContent && !HasDiff;

    /// <summary>
    /// 补丁视图的紧凑文本形式（每行前缀 +/-/空格），用于落盘回放。
    /// 上限 200 行，与展示上限一致。
    /// </summary>
    public string DiffAsText()
    {
        if (_diffLines.Count == 0)
        {
            return string.Empty;
        }
        return string.Join('\n', _diffLines.Select(line => line.Marker + line.Text));
    }

    /// <summary>把落盘的紧凑文本还原成逐行视图。</summary>
    public void RestoreDiff(string text)
    {
        if (_diffLines.Count > 0 || string.IsNullOrEmpty(text))
        {
            return;
        }
        foreach (var raw in text.Split('\n'))
        {
            if (raw.Length == 0)
            {
                continue;
            }
            var kind = raw[0] switch
            {
                '+' => DiffLineKind.Added,
                '-' => DiffLineKind.Removed,
                _ => DiffLineKind.Context,
            };
            _diffLines.Add(new DiffLine
            {
                Text = raw.Length > 1 ? raw[1..] : string.Empty,
                Kind = kind,
            });
        }
        NotifyDiffFilled();
    }

    /// <summary>补丁视图填充后调用：行是后填的，绑定必须被显式通知一次。</summary>
    public void NotifyDiffFilled()
    {
        Raise(nameof(HasDiff));
        Raise(nameof(ShowModelContent));
    }

    /// <summary>补丁参数里的增行数，用于给 +N 上色。</summary>
    public int LineAdded
    {
        get => _lineAdded;
        set
        {
            if (Set(ref _lineAdded, value))
            {
                Raise(nameof(LineStatBrush));
            }
        }
    }

    public int LineRemoved
    {
        get => _lineRemoved;
        set
        {
            if (Set(ref _lineRemoved, value))
            {
                Raise(nameof(LineStatBrush));
            }
        }
    }

    /// <summary>纯删除用暖红，其余用绿；只是配色，不改变任何事实。</summary>
    public Avalonia.Media.IBrush LineStatBrush => _lineAdded == 0 && _lineRemoved > 0
        ? StatusPalette.Danger
        : StatusPalette.Success;

    /// <summary>展开时才显示 host 回的摘要；默认收起，避免刷屏。</summary>
    public bool IsExpanded
    {
        get => _isExpanded;
        set
        {
            if (Set(ref _isExpanded, value))
            {
                // 展开时摘要行必须消失，否则同一行会重复显示。
                Raise(nameof(ShowSummary));
                Raise(nameof(ShowFailedSummary));
                // 图片预览跟着展开状态走：收起看微缩图，展开看大图。
                Raise(nameof(ShowPreviewImage));
                Raise(nameof(ShowPreviewNote));
                Raise(nameof(ShowInlineThumbnail));
                Raise(nameof(PreviewToggleText));
                // 工件徽标也依赖展开态（收起时提示"有工件可看"）：漏了它会停在旧值。
                Raise(nameof(ShowArtifactBadge));
            }
        }
    }

    public bool HasDetail => _detail.Length > 0;
}

/// <summary>对话流里的日期分隔（按本机观察日期切段）。</summary>
public sealed class DayDividerRow : TranscriptRow
{
    public required string Label { get; init; }

    public override string SearchText => string.Empty;
}

/// <summary>
/// 一个回合结束时的用时胶囊。用时只由「本机记录的用户提交时间」到「回合结束
/// 事件时间」相减得到；没有起点就不显示数字，绝不拿当前时间倒推。
/// </summary>
public sealed class TurnSummaryRow : TranscriptRow
{
    internal override void RefreshThemeBrushes()
    {
        base.RefreshThemeBrushes();
        Raise(nameof(OutcomeBrush));
    }

    public required string DurationText { get; init; }

    /// <summary>本轮结束 / 本轮取消 / 本轮失败——描述回合，不声称任务完成。</summary>
    public required string OutcomeText { get; init; }

    public bool IsFailed { get; init; }

    /// <summary>没有可信起始时间时不给数字，胶囊整块隐藏。</summary>
    public bool HasDuration => DurationText.Length > 0;

    public bool IsCancelled { get; init; }

    public override string SearchText => string.Empty;

    public Avalonia.Media.IBrush OutcomeBrush => IsFailed
        ? StatusPalette.Danger
        : IsCancelled
            ? StatusPalette.Warning
            : StatusPalette.MutedDim;
}

/// <summary>工具调用分组：把连续的同类调用收成一行摘要，组内逐条仍可展开。</summary>
public enum ToolGroupKind
{
    Command,
    Read,
    Image,
    Write,
    Other,
}

/// <summary>
/// 一组连续同类工具调用。
///
/// 分组只是呈现：组的标题与失败计数都由子行真实状态算出，不推断工具效果，
/// 也不隐藏任何一条调用——默认展开，可整组收起。
/// </summary>
public sealed class ToolGroupRow : TranscriptRow
{
    private bool _isExpanded = true;

    public required ToolGroupKind Kind { get; init; }

    private readonly System.Collections.ObjectModel.ObservableCollection<ToolCallRow> _children = [];

    public System.Collections.ObjectModel.ObservableCollection<ToolCallRow> Children => _children;

    public ToolGroupRow()
    {
        // 子行的状态一变（开始/结束/失败），分组标题与计数必须跟着变：
        // 标题里有「正在…／…了」，靠手动 Refresh 很容易漏。
        _children.CollectionChanged += (_, args) =>
        {
            if (args.NewItems is not null)
            {
                foreach (ToolCallRow child in args.NewItems)
                {
                    child.PropertyChanged += OnChildChanged;
                }
            }
            if (args.OldItems is not null)
            {
                foreach (ToolCallRow child in args.OldItems)
                {
                    child.PropertyChanged -= OnChildChanged;
                }
            }
            Refresh();
        };
    }

    private void OnChildChanged(object? sender, System.ComponentModel.PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(ToolCallRow.State) or nameof(ToolCallRow.IsFailed))
        {
            Refresh();
        }
    }

    public bool IsExpanded
    {
        get => _isExpanded;
        set
        {
            if (Set(ref _isExpanded, value))
            {
                Raise(nameof(Glyph));
            }
        }
    }

    public string Glyph => _isExpanded ? "▾" : "▸";

    public int Count => Children.Count;

    /// <summary>分组头图标：与子行的类别图标同一套字形。</summary>
    public string KindGlyph => Kind switch
    {
        ToolGroupKind.Command => "▸",
        ToolGroupKind.Read => "▤",
        ToolGroupKind.Image => "▣",
        ToolGroupKind.Write => "✎",
        _ => "◇",
    };

    /// <summary>组内是否还有在跑的调用；只影响标题措辞，不推断结果。</summary>
    public bool HasRunning => Children.Any(child => child.IsRunning);

    /// <summary>
    /// 分组标题。运行中用「正在…」而不是「运行了…」：后者会被读成已完成。
    /// </summary>
    public string Title
    {
        get
        {
            if (Children.Count > 0 && Children.All(child => child.Name == "verify.run"))
            {
                return $"验证动作 {Count} 项";
            }
            var running = HasRunning;
            return Kind switch
            {
                ToolGroupKind.Command => $"{(running ? "正在运行" : "运行了")} {Count} 个命令",
                ToolGroupKind.Read => $"{(running ? "正在读取" : "读取了")} {Count} 个文件或目录",
                ToolGroupKind.Image => $"{(running ? "正在查看" : "查看了")} {Count} 张图片",
                ToolGroupKind.Write => $"{(running ? "正在编辑" : "修改了")} {Count} 个文件",
                _ => $"{(running ? "正在调用" : "调用了")} {Count} 个工具",
            };
        }
    }

    /// <summary>
    /// 分组头里的目标清单：主流 agent 会直接写「读取了 notes.md」，
    /// 只有计数不说是哪几个，用户还得展开才知道。
    /// 最多列两项，其余用「等 N 项」收尾，完整列表走悬停。
    /// </summary>
    public string TargetsLine
    {
        get
        {
            var targets = Children
                .Select(child => child.Target)
                .Where(target => target.Length > 0)
                .Distinct(StringComparer.Ordinal)
                .ToList();
            if (targets.Count == 0)
            {
                return string.Empty;
            }
            var shown = string.Join("、", targets.Take(2).Select(Shorten));
            return targets.Count <= 2 ? shown : $"{shown} 等 {targets.Count} 项";
        }
    }

    public bool HasTargetsLine => TargetsLine.Length > 0;

    /// <summary>悬停看完整清单（保留原相对路径，不截断）。</summary>
    public string TargetsToolTip
    {
        get
        {
            var targets = Children
                .Select(child => child.Target)
                .Where(target => target.Length > 0)
                .Distinct(StringComparer.Ordinal)
                .ToList();
            return targets.Count == 0 ? string.Empty : string.Join("\n", targets);
        }
    }

    private static string Shorten(string target)
    {
        var baseName = target.Replace('\\', '/');
        var slash = baseName.LastIndexOf('/');
        var name = slash >= 0 ? baseName[(slash + 1)..] : baseName;
        if (name.Length == 0)
        {
            name = baseName;
        }
        return name.Length <= 20 ? name : name[..20] + "…";
    }

    public int FailedCount => Children.Count(child => child.IsFailed);

    public bool HasFailures => FailedCount > 0;

    public string FailureText => HasFailures ? $"{FailedCount} 失败" : string.Empty;

    public override string SearchText => string.Join(" ", Children.Select(child => child.SearchText));

    /// <summary>
    /// 按工具名前缀归类，只用于分组呈现。未知工具归入「其他」，不猜测语义。
    /// 回放重建分组时也用它，保证与实时路径一致。
    /// </summary>
    private static readonly string[] ImageExtensions =
        [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".svg", ".ico"];

    /// <summary>目标看起来是图片文件（只按扩展名判断，不读文件内容）。</summary>
    /// <summary>
    /// 文本里是否出现图片路径。不能只看最后一个点：命令行常以 `.Length`
    /// 之类结尾，路径在中间（真实案例：`ReadAllBytes('chart.png'); $b.Length`）。
    /// </summary>
    public static bool ContainsImagePath(string text) =>
        text.Length > 0
        && System.Text.RegularExpressions.Regex.IsMatch(
            text,
            @"[^\s'""`()\[\];,]+\.(?:png|jpe?g|gif|webp|bmp)",
            System.Text.RegularExpressions.RegexOptions.IgnoreCase);

    public static bool LooksLikeImage(string target)
    {
        if (target.Length == 0)
        {
            return false;
        }
        var path = target.Trim().Trim('"', '\'');
        var dot = path.LastIndexOf('.');
        if (dot < 0 || dot == path.Length - 1)
        {
            return false;
        }
        var extension = path[dot..].ToLowerInvariant();
        // 目标里可能带 "read lines 1-2 of x.png" 这类修饰，按后缀匹配即可。
        return ImageExtensions.Any(image => extension.Contains(image));
    }

    public static ToolGroupKind Classify(string name, string target)
    {
        if (name.ToLowerInvariant().Contains("image") || LooksLikeImage(target))
        {
            return ToolGroupKind.Image;
        }
        var lower = name.ToLowerInvariant();
        if (lower.Contains("shell") || lower.Contains("exec") || lower.Contains("command"))
        {
            return ToolGroupKind.Command;
        }
        if (lower.Contains("write") || lower.Contains("patch") || lower.Contains("edit")
            || lower.Contains("delete") || lower.Contains("remove"))
        {
            return ToolGroupKind.Write;
        }
        if (lower.Contains("read") || lower.Contains("list") || lower.Contains("glob")
            || lower.Contains("grep"))
        {
            return ToolGroupKind.Read;
        }
        return ToolGroupKind.Other;
    }

    /// <summary>子行状态变化后刷新组标题（计数/失败数/搜索文本）。</summary>
    public void Refresh()
    {
        Raise(nameof(Count));
        Raise(nameof(HasRunning));
        Raise(nameof(Title));
        Raise(nameof(FailedCount));
        Raise(nameof(HasFailures));
        Raise(nameof(FailureText));
        Raise(nameof(TargetsLine));
        Raise(nameof(HasTargetsLine));
        Raise(nameof(TargetsToolTip));
        Raise(nameof(SearchText));
    }
}

/// <summary>系统/连接层的提示，居中低对比度显示。</summary>
/// <summary>对话流里的系统提示。Kind 只影响呈现，不改变任何运行时判断。</summary>
public enum NoticeKind
{
    /// <summary>一般提示（本地缓存、自动应答说明等）。</summary>
    Info,

    /// <summary>本轮被取消：不是完成，也不是失败。</summary>
    Cancelled,

    /// <summary>本轮失败：明确不视为完成。</summary>
    Failed,

    /// <summary>本轮结束但没有任何正文：不臆断成功。</summary>
    NoText,

    /// <summary>同一轮仍在推进（自主复核 / 显式继续）：不是新的回合。</summary>
    Progress,

    /// <summary>本轮停下，等用户下一步：不是完成，也不是失败。</summary>
    Waiting,
}

public sealed class NoticeRow : TranscriptRow
{
    internal override void RefreshThemeBrushes()
    {
        base.RefreshThemeBrushes();
        Raise(nameof(TextBrush));
        Raise(nameof(PanelBrush));
    }

    private string _text = string.Empty;

    /// <summary>
    /// 提示正文。可变是必要的：同一条输入会经历 queued → applied → consumed，
    /// 原地更新比追加四条提示更接近真实过程。
    /// </summary>
    public string Text
    {
        get => _text;
        set
        {
            if (Set(ref _text, value))
            {
                Raise(nameof(SearchText));
            }
        }
    }

    public NoticeKind Kind { get; init; } = NoticeKind.Info;

    public override string SearchText => Text;

    /// <summary>文字色：失败用红、取消用琥珀、其余用弱化色。</summary>
    public Avalonia.Media.IBrush TextBrush => Kind switch
    {
        NoticeKind.Failed => StatusPalette.Danger,
        NoticeKind.Cancelled => StatusPalette.Warning,
        NoticeKind.Progress => StatusPalette.Info,
        NoticeKind.Waiting => StatusPalette.Warning,
        _ => StatusPalette.MutedSoft,
    };

    /// <summary>底衬：让结束态在一屏正文里有存在感，但不吵。</summary>
    public Avalonia.Media.IBrush PanelBrush => Kind switch
    {
        NoticeKind.Failed => StatusPalette.NoticeFailedSurface,
        NoticeKind.Cancelled => StatusPalette.NoticeWaitingSurface,
        NoticeKind.Waiting => StatusPalette.NoticeWaitingSurface,
        _ => Avalonia.Media.Brushes.Transparent,
    };

    public bool HasPanel => Kind is NoticeKind.Failed or NoticeKind.Cancelled or NoticeKind.Waiting;
}

/// <summary>补丁视图的一行。Kind 只决定配色，不代表任何运行时含义。</summary>
public sealed class DiffLine
{
    public required string Text { get; init; }

    public required DiffLineKind Kind { get; init; }

    /// <summary>行首标记：'-' 删除、'+' 新增、' ' 上下文。</summary>
    public string Marker => Kind switch
    {
        DiffLineKind.Added => "+",
        DiffLineKind.Removed => "-",
        _ => " ",
    };

    public Avalonia.Media.IBrush Foreground => Kind switch
    {
        DiffLineKind.Added => StatusPalette.SuccessBright,
        DiffLineKind.Removed => StatusPalette.DangerSoft,
        _ => StatusPalette.Muted,
    };

    public Avalonia.Media.IBrush Background => Kind switch
    {
        DiffLineKind.Added => StatusPalette.DiffAddedSurface,
        DiffLineKind.Removed => StatusPalette.DiffRemovedSurface,
        _ => Avalonia.Media.Brushes.Transparent,
    };
}

public enum DiffLineKind
{
    Context,
    Added,
    Removed,
}

/// <summary>
/// 本轮改动汇总。数据来自 work.changes（宿主变更日志），按 path 聚合字节增减；
/// 它是一张「本轮发生过什么写入」的卡，不是完成判定。
/// </summary>
public sealed class ChangesSummaryRow : TranscriptRow
{
    public required string Title { get; init; }

    public required IReadOnlyList<ChangeItem> Items { get; init; }

    public override string SearchText =>
        Title + " " + string.Join(' ', Items.Select(item => item.Path));
}

/// <summary>一条文件改动：只报字节增减，不声称行数。</summary>
public sealed class ChangeItem
{
    public required string Path { get; init; }

    public required long DeltaBytes { get; init; }

    public int Changes { get; init; }

    public string DeltaText => DeltaBytes == 0
        ? "±0B"
        : $"{(DeltaBytes > 0 ? "+" : "")}{DeltaBytes}B";

    public string CountText => Changes > 1 ? $"· {Changes} 次写入" : string.Empty;

    /// <summary>净增绿、净减红、持平中性：只是配色。</summary>
    public Avalonia.Media.IBrush DeltaBrush => DeltaBytes switch
    {
        > 0 => StatusPalette.SuccessBright,
        < 0 => StatusPalette.DangerSoft,
        _ => StatusPalette.Muted,
    };
}
