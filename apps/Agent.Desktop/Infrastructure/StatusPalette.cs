using Avalonia.Media;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 状态色的**唯一来源**。
///
/// 背景：这些颜色原先散在 ViewModel 与行模型里，写成
/// <c>new SolidColorBrush(Color.Parse("#5FB67A"))</c> 这样的字面量，共 60 余处。
/// 字面量散落时，换主题（尤其做浅色版）根本无从改起，同一个语义也可能在
/// 不同文件里漂移成稍微不同的颜色。
///
/// 现在所有语义色在这里定义一次，其它地方只引用名字。
/// **这不等于已经有浅色主题**——浅色还需要真正的第二套取值与切换入口；
/// 这里只是把那件事从「不可能」变成「改一个文件」。
/// </summary>
public static class StatusPalette
{
    /// <summary>常规次要文字（与主题的 TextMuted 对齐）。</summary>
    public static IBrush Muted => Pick("#9AA0A8", "#6B7280");

    /// <summary>更暗的次要文字，用于「未发生/未知」这类弱事实。</summary>
    public static IBrush MutedDim => Pick("#7A8089", "#7A828E");

    /// <summary>柔和次要文字，用于状态徽标等小字。</summary>
    public static IBrush MutedSoft => Pick("#8A9099", "#6B7280");

    /// <summary>成功/已完成。</summary>
    public static IBrush Success => Pick("#5FB67A", "#227A45");

    /// <summary>成功的高对比前景（差异新增行）。</summary>
    public static IBrush SuccessBright => Pick("#8FD6A3", "#1E6B3C");

    /// <summary>失败/取消（高对比）。</summary>
    public static IBrush Danger => Pick("#E08A8A", "#B23B3B");

    /// <summary>失败的柔和版本（日志行、次要提示）。</summary>
    public static IBrush DangerSoft => Pick("#E8A0A0", "#A83A3A");

    /// <summary>暖色失败（工具行状态），与 Danger 区分：工具失败不是任务失败。</summary>
    public static IBrush DangerWarm => Pick("#E08A7A", "#A84A34");

    /// <summary>等待/需要注意。</summary>
    public static IBrush Warning => Pick("#C9A85E", "#8A6413");

    /// <summary>进行中/信息类强调。</summary>
    public static IBrush Info => Pick("#7C8CFF", "#3F4FC4");

    /// <summary>权限模式的「完全访问」：放大了风险，用暖橙而不是普通灰。</summary>
    public static IBrush CautionMode => Pick("#E8A87C", "#9A5514");

    // ── 输入区与候选面板的交互态 ──
    public static IBrush CandidateSelectedText => Pick("#EDEEF2", "#14161A");
    public static IBrush CandidateSelectedSurface => Pick("#2A2E36", "#E7E9EE");
    public static IBrush FocusBorder => Pick("#4A5180", "#4B5BD6");
    public static IBrush CardBorderIdle => Pick("#23252C", "#CFD4DD");
    public static IBrush NeutralDim => Pick("#6B7078", "#7A828E");

    // ── 差异与提示卡的底色（深色主题取值） ──
    public static IBrush DiffAddedSurface => Pick("#16281C", "#E8F6EC");
    public static IBrush DiffRemovedSurface => Pick("#2A1A1A", "#FBEAEA");
    public static IBrush NoticeFailedSurface => Pick("#2A1B1B", "#FBEAEA");
    public static IBrush NoticeWaitingSurface => Pick("#24211A", "#FAF3E2");
    public static IBrush SearchHitSurface => Pick("#33301F", "#FBF0C9");
    public static IBrush SearchHitSurfaceDim => Pick("#221F16", "#F6EDD4");

    private static IBrush Brush(string hex) => new SolidColorBrush(Color.Parse(hex));

    private static IBrush Pick(string dark, string light) =>
        Brush(AppTheme.IsLight ? light : dark);
}
