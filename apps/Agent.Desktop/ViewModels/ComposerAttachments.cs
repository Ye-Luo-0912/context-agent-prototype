using System;
using System.IO;

namespace FocusAgent.Desktop.ViewModels;

/// <summary>
/// 输入区里的一张文件引用卡片。
/// 只表示「本机文件被引用」，不代表宿主已读取，也不代表已上传。
/// </summary>
public sealed class AttachmentChip
{
    private AttachmentChip(string reference, bool isImage, string glyph, string sizeText)
    {
        Reference = reference;
        IsImage = isImage;
        Glyph = glyph;
        SizeText = sizeText;
        DisplayName = Path.GetFileName(reference);
        Folder = Path.GetDirectoryName(reference)?.Replace('\\', '/') ?? string.Empty;
    }

    /// <summary>提交时写进目标的引用文本（含前导 @）。</summary>
    public string Reference { get; }

    public string DisplayName { get; }

    public string Folder { get; }

    public bool IsImage { get; }

    /// <summary>按扩展名给的图标字形；没有缩略图时不假装有。</summary>
    public string Glyph { get; }

    public string SizeText { get; }

    public string ToolTip => $"{Reference}\n本机文件引用，不是宿主工件；是否读取由宿主工具权限决定。";

    public static AttachmentChip From(string relativePath, bool outsideWorkspace)
    {
        var extension = Path.GetExtension(relativePath).ToLowerInvariant();
        var isImage = extension is ".png" or ".jpg" or ".jpeg" or ".gif" or ".webp" or ".bmp";
        var glyph = extension switch
        {
            ".png" or ".jpg" or ".jpeg" or ".gif" or ".webp" or ".bmp" => "▤",
            ".md" or ".txt" or ".log" => "▦",
            ".cs" or ".rs" or ".ts" or ".js" or ".py" => "▧",
            ".json" or ".jsonl" or ".yaml" or ".yml" or ".toml" => "▨",
            _ => "▪",
        };
        return new AttachmentChip("@" + relativePath, isImage, glyph, outsideWorkspace ? "工作区外" : string.Empty);
    }
}