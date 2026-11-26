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
    public static readonly IBrush Muted = Brush("#9AA0A8");

    /// <summary>更暗的次要文字，用于「未发生/未知」这类弱事实。</summary>
    public static readonly IBrush MutedDim = Brush("#7A8089");

    /// <summary>柔和次要文字，用于状态徽标等小字。</summary>
    public static readonly IBrush MutedSoft = Brush("#8A9099");

    /// <summary>成功/已完成。</summary>
    public static readonly IBrush Success = Brush("#5FB67A");

    /// <summary>成功的高对比前景（差异新增行）。</summary>
    public static readonly IBrush SuccessBright = Brush("#8FD6A3");

    /// <summary>失败/取消（高对比）。</summary>
    public static readonly IBrush Danger = Brush("#E08A8A");

    /// <summary>失败的柔和版本（日志行、次要提示）。</summary>
    public static readonly IBrush DangerSoft = Brush("#E8A0A0");

    /// <summary>暖色失败（工具行状态），与 Danger 区分：工具失败不是任务失败。</summary>
    public static readonly IBrush DangerWarm = Brush("#E08A7A");

    /// <summary>等待/需要注意。</summary>
    public static readonly IBrush Warning = Brush("#C9A85E");

    /// <summary>进行中/信息类强调。</summary>
    public static readonly IBrush Info = Brush("#7C8CFF");

    /// <summary>权限模式的「完全访问」：放大了风险，用暖橙而不是普通灰。</summary>
    public static readonly IBrush CautionMode = Brush("#E8A87C");

    // ── 输入区与候选面板的交互态 ──
    public static readonly IBrush CandidateSelectedText = Brush("#EDEEF2");
    public static readonly IBrush CandidateSelectedSurface = Brush("#2A2E36");
    public static readonly IBrush FocusBorder = Brush("#4A5180");
    public static readonly IBrush CardBorderIdle = Brush("#23252C");
    public static readonly IBrush NeutralDim = Brush("#6B7078");

    // ── 差异与提示卡的底色（深色主题取值） ──
    public static readonly IBrush DiffAddedSurface = Brush("#16281C");
    public static readonly IBrush DiffRemovedSurface = Brush("#2A1A1A");
    public static readonly IBrush NoticeFailedSurface = Brush("#2A1B1B");
    public static readonly IBrush NoticeWaitingSurface = Brush("#24211A");
    public static readonly IBrush SearchHitSurface = Brush("#33301F");
    public static readonly IBrush SearchHitSurfaceDim = Brush("#221F16");

    private static IBrush Brush(string hex) => new SolidColorBrush(Color.Parse(hex));
}
